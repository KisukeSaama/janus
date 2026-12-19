//! The shared response store (`ResponseCache.java`): bounded by entries and bytes, least recently
//! used first out, one entry per representation of a resource that varies.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::http::HeaderMap;
use bytes::Bytes;
use lru::LruCache;
use uuid::Uuid;

use crate::cache_policy::{self, SEPARATOR};
use crate::model::Identity;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CacheStatus {
    Hit,
    Miss,
    Revalidated,
    Stale,
    Coalesced,
    Bypass,
}

impl CacheStatus {
    pub const ALL: [CacheStatus; 6] =
        [Self::Hit, Self::Miss, Self::Revalidated, Self::Stale, Self::Coalesced, Self::Bypass];

    pub fn name(self) -> &'static str {
        match self {
            Self::Hit => "HIT",
            Self::Miss => "MISS",
            Self::Revalidated => "REVALIDATED",
            Self::Stale => "STALE",
            Self::Coalesced => "COALESCED",
            Self::Bypass => "BYPASS",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub stored_at_millis: i64,
    pub fresh_until_millis: i64,
    pub stale_until_millis: i64,
    /// The request header values this representation was chosen by, in `Vary` order.
    pub vary: Vec<(String, String)>,
}

impl Entry {
    pub fn fresh(&self, now: i64) -> bool {
        now < self.fresh_until_millis
    }

    pub fn servable_stale(&self, now: i64) -> bool {
        now < self.stale_until_millis
    }

    pub fn revalidatable(&self) -> bool {
        self.etag.is_some() || self.last_modified.is_some()
    }

    pub fn age_seconds(&self, now: i64) -> i64 {
        ((now - self.stored_at_millis) / 1000).max(0)
    }

    pub fn lifetime_seconds(&self) -> i64 {
        ((self.fresh_until_millis - self.stored_at_millis) / 1000).max(0)
    }

    fn weight(&self) -> u64 {
        self.body.len() as u64 + 1024
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stats {
    pub enabled: bool,
    pub entries: usize,
    pub bytes: u64,
    pub max_entries: u32,
    pub max_bytes: u64,
    pub stores: u64,
    pub evictions: u64,
    pub oversized: u64,
    pub variants: usize,
    /// In `CacheStatus` order.
    pub outcomes: Vec<(&'static str, u64)>,
}

struct Inner {
    entries: LruCache<String, Entry>,
    variants: HashMap<String, Vec<String>>,
    bytes: u64,
}

pub struct ResponseCache {
    enabled: bool,
    max_entries: u32,
    max_entry_bytes: u64,
    max_total_bytes: u64,
    inner: Mutex<Inner>,
    outcomes: [AtomicU64; 6],
    stores: AtomicU64,
    evictions: AtomicU64,
    oversized: AtomicU64,
}

pub fn vary_value(headers: &HeaderMap, name: &str) -> String {
    crate::headers::joined(headers, name)
}

fn variant_key(key: &str, vary: &[(String, String)]) -> String {
    if vary.is_empty() {
        return key.to_string();
    }
    let joined = vary.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("|");
    format!("{key}{SEPARATOR}{}", cache_policy::digest(joined.as_bytes()))
}

impl ResponseCache {
    pub fn new(enabled: bool, max_entries: u32, max_entry_bytes: u64, max_total_bytes: u64) -> Self {
        Self {
            enabled,
            max_entries,
            max_entry_bytes,
            max_total_bytes,
            inner: Mutex::new(Inner { entries: LruCache::unbounded(), variants: HashMap::new(), bytes: 0 }),
            outcomes: Default::default(),
            stores: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
            oversized: AtomicU64::new(0),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled && self.max_entries > 0
    }

    pub fn lookup(&self, key: &str, request: &HeaderMap) -> Option<Entry> {
        let entry = {
            let mut inner = self.inner.lock().unwrap();
            let variant = match inner.variants.get(key) {
                Some(names) if !names.is_empty() => {
                    let values: Vec<(String, String)> =
                        names.iter().map(|n| (n.clone(), vary_value(request, n))).collect();
                    variant_key(key, &values)
                }
                _ => key.to_string(),
            };
            inner.entries.get(&variant).cloned()
        }?;
        if entry.vary.iter().any(|(name, expected)| *expected != vary_value(request, name)) {
            return None;
        }
        Some(entry)
    }

    pub fn store(&self, key: &str, entry: Entry) {
        if !self.is_enabled() {
            return;
        }
        if entry.body.len() as u64 > self.max_entry_bytes {
            self.oversized.fetch_add(1, Ordering::Relaxed);
            return;
        }
        {
            let mut inner = self.inner.lock().unwrap();
            if entry.vary.is_empty() {
                inner.variants.remove(key);
            } else {
                inner.variants.insert(key.to_string(), entry.vary.iter().map(|(n, _)| n.clone()).collect());
            }
            let weight = entry.weight();
            let replaced = inner.entries.put(variant_key(key, &entry.vary), entry);
            inner.bytes = inner.bytes + weight - replaced.map_or(0, |r| r.weight());
            while inner.entries.len() > self.max_entries as usize || inner.bytes > self.max_total_bytes {
                let Some((_, victim)) = inner.entries.pop_lru() else { break };
                inner.bytes -= victim.weight();
                self.evictions.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.stores.fetch_add(1, Ordering::Relaxed);
    }

    /// Replaces an entry still present (after a revalidation), without promoting it.
    pub fn refresh(&self, key: &str, refreshed: Entry) {
        let mut inner = self.inner.lock().unwrap();
        let variant = variant_key(key, &refreshed.vary);
        if inner.entries.contains(&variant) {
            let weight = refreshed.weight();
            let replaced = inner.entries.put(variant, refreshed);
            inner.bytes = inner.bytes + weight - replaced.map_or(0, |r| r.weight());
        }
    }

    pub fn invalidate_resource(&self, provider_id: Uuid, credential_id: Uuid, decoded_path: &str) -> usize {
        let prefixes: Vec<String> = [Identity::App, Identity::Account]
            .iter()
            .map(|i| cache_policy::resource_prefix(provider_id, credential_id, *i))
            .collect();
        self.remove_if(|key| prefixes.iter().any(|p| cache_policy::covers(key, p, decoded_path)))
    }

    pub fn invalidate_provider(&self, provider_id: Uuid) -> usize {
        let prefix = cache_policy::provider_prefix(provider_id);
        self.remove_if(|key| key.starts_with(&prefix))
    }

    pub fn invalidate_credential(&self, credential_id: Uuid) -> usize {
        let token = cache_policy::credential_token(credential_id);
        self.remove_if(|key| key.contains(&token))
    }

    pub fn clear(&self) -> usize {
        self.remove_if(|_| true)
    }

    pub fn record(&self, status: CacheStatus) {
        self.outcomes[status.index()].fetch_add(1, Ordering::Relaxed);
    }

    pub fn stats(&self) -> Stats {
        let outcomes =
            CacheStatus::ALL.iter().map(|s| (s.name(), self.outcomes[s.index()].load(Ordering::Relaxed))).collect();
        let inner = self.inner.lock().unwrap();
        Stats {
            enabled: self.is_enabled(),
            entries: inner.entries.len(),
            bytes: inner.bytes,
            max_entries: self.max_entries,
            max_bytes: self.max_total_bytes,
            stores: self.stores.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
            oversized: self.oversized.load(Ordering::Relaxed),
            variants: inner.variants.len(),
            outcomes,
        }
    }

    fn remove_if(&self, matches: impl Fn(&str) -> bool) -> usize {
        let mut inner = self.inner.lock().unwrap();
        let doomed: Vec<String> = inner.entries.iter().filter(|(k, _)| matches(k)).map(|(k, _)| k.clone()).collect();
        for key in &doomed {
            if let Some(entry) = inner.entries.pop(key) {
                inner.bytes -= entry.weight();
            }
        }
        inner.variants.retain(|k, _| !matches(k));
        doomed.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::GatewayPath;
    use axum::http::{HeaderValue, header};

    fn now() -> i64 {
        chrono::Utc::now().timestamp_millis()
    }

    fn entry(fresh_for: i64, body: &[u8], vary: &[(&str, &str)]) -> Entry {
        let now = now();
        Entry {
            status: 200,
            headers: HeaderMap::new(),
            body: Bytes::copy_from_slice(body),
            etag: None,
            last_modified: None,
            stored_at_millis: now,
            fresh_until_millis: now + fresh_for,
            stale_until_millis: now + fresh_for + 60_000,
            vary: vary.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
        }
    }

    struct Fixture {
        provider: Uuid,
        credential: Uuid,
    }

    impl Fixture {
        fn key(&self, path: &str) -> String {
            self.key_for(self.credential, path)
        }
        fn key_for(&self, credential: Uuid, path: &str) -> String {
            let route = GatewayPath::parse(&format!("/gateway/billing{path}"), "billing", None).unwrap();
            cache_policy::key(self.provider, credential, Identity::App, "GET", &route, &HeaderMap::new(), None)
        }
    }

    fn fixture() -> Fixture {
        Fixture { provider: Uuid::new_v4(), credential: Uuid::new_v4() }
    }

    fn lang(l: &'static str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static(l));
        h
    }

    #[test]
    fn stores_and_returns_what_was_stored_fresh_or_not() {
        let f = fixture();
        let cache = ResponseCache::new(true, 10, 1024, 8192);
        cache.store(&f.key("/v1/orders"), entry(60_000, b"hello", &[]));
        let found = cache.lookup(&f.key("/v1/orders"), &HeaderMap::new()).unwrap();
        assert_eq!(&found.body[..], b"hello");
        assert!(found.fresh(now()));
        cache.store(&f.key("/v1/old"), entry(-1000, b"old", &[]));
        let old = cache.lookup(&f.key("/v1/old"), &HeaderMap::new()).unwrap();
        assert!(!old.fresh(now()) && old.servable_stale(now()));
    }

    #[test]
    fn keeps_one_entry_per_representation() {
        let f = fixture();
        let cache = ResponseCache::new(true, 10, 1024, 8192);
        let k = f.key("/v1/orders");
        cache.store(&k, entry(60_000, b"en", &[("accept-language", "en")]));
        assert!(cache.lookup(&k, &lang("en")).is_some());
        assert!(cache.lookup(&k, &lang("fr")).is_none());
        assert!(cache.lookup(&k, &HeaderMap::new()).is_none());
        cache.store(&k, entry(60_000, b"fr", &[("accept-language", "fr")]));
        assert_eq!(&cache.lookup(&k, &lang("en")).unwrap().body[..], b"en");
        assert_eq!(&cache.lookup(&k, &lang("fr")).unwrap().body[..], b"fr");
        assert_eq!((cache.stats().entries, cache.stats().variants), (2, 1));
        assert_eq!(cache.invalidate_resource(f.provider, f.credential, "/v1/orders"), 2);
        assert!(cache.lookup(&k, &lang("en")).is_none());
        assert_eq!((cache.stats().entries, cache.stats().variants), (0, 0));
    }

    #[test]
    fn stays_within_its_bounds() {
        let f = fixture();
        let small = ResponseCache::new(true, 10, 8, 8192);
        small.store(&f.key("/v1/orders"), entry(60_000, &[0; 64], &[]));
        assert!(small.lookup(&f.key("/v1/orders"), &HeaderMap::new()).is_none());
        assert_eq!(small.stats().oversized, 1);

        let two = ResponseCache::new(true, 2, 1024, 8192);
        two.store(&f.key("/a"), entry(60_000, b"a", &[]));
        two.store(&f.key("/b"), entry(60_000, b"b", &[]));
        two.lookup(&f.key("/a"), &HeaderMap::new());
        two.store(&f.key("/c"), entry(60_000, b"c", &[]));
        assert!(two.lookup(&f.key("/a"), &HeaderMap::new()).is_some());
        assert!(two.lookup(&f.key("/b"), &HeaderMap::new()).is_none());
        assert!(two.lookup(&f.key("/c"), &HeaderMap::new()).is_some());
        assert_eq!(two.stats().entries, 2);

        let bytes = ResponseCache::new(true, 100, 4096, 3072);
        bytes.store(&f.key("/a"), entry(60_000, &[0; 1024], &[]));
        bytes.store(&f.key("/b"), entry(60_000, &[0; 1024], &[]));
        assert!(bytes.stats().entries <= 2 && bytes.stats().bytes <= 3072);
    }

    #[test]
    fn invalidates_by_resource_credential_and_provider() {
        let f = fixture();
        let cache = ResponseCache::new(true, 10, 1024, 8192);
        cache.store(&f.key("/v1/orders"), entry(60_000, b"list", &[]));
        cache.store(&f.key("/v1/orders/42"), entry(60_000, b"one", &[]));
        cache.store(&f.key("/v1/invoices"), entry(60_000, b"other", &[]));
        assert_eq!(cache.invalidate_resource(f.provider, f.credential, "/v1/orders"), 2);
        assert!(cache.lookup(&f.key("/v1/orders/42"), &HeaderMap::new()).is_none());
        assert!(cache.lookup(&f.key("/v1/invoices"), &HeaderMap::new()).is_some());

        let theirs = f.key_for(Uuid::new_v4(), "/v1/orders");
        cache.store(&f.key("/v1/orders"), entry(60_000, b"mine", &[]));
        cache.store(&theirs, entry(60_000, b"theirs", &[]));
        assert_eq!(cache.invalidate_credential(f.credential), 2);
        assert!(cache.lookup(&theirs, &HeaderMap::new()).is_some());

        assert_eq!(cache.invalidate_provider(f.provider), 1);
        assert_eq!((cache.stats().entries, cache.stats().bytes), (0, 0));
    }

    #[test]
    fn a_disabled_cache_stores_nothing_and_outcomes_are_counted() {
        let f = fixture();
        let disabled = ResponseCache::new(false, 10, 1024, 8192);
        assert!(!disabled.is_enabled());
        disabled.store(&f.key("/v1/orders"), entry(60_000, b"a", &[]));
        assert!(disabled.lookup(&f.key("/v1/orders"), &HeaderMap::new()).is_none());
        let cache = ResponseCache::new(true, 10, 1024, 8192);
        cache.record(CacheStatus::Hit);
        cache.record(CacheStatus::Hit);
        cache.record(CacheStatus::Miss);
        let outcomes: HashMap<_, _> = cache.stats().outcomes.into_iter().collect();
        assert_eq!((outcomes["HIT"], outcomes["MISS"], outcomes["STALE"]), (2, 1, 0));
    }
}
