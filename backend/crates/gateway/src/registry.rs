//! The gateway's own reads of the catalogue (`ProviderRepository.findBySlugAndEnabledTrue`,
//! `GrantRepository.findActive`), and the short-lived memory of them that keeps the database off
//! the request path (`AuthorizationCache.java`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use futures::future::BoxFuture;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::failure::Failure;
use crate::model::{AuthType, Credential, Grant, GrantScope, Provider, TokenClientAuth, signature_settings};

/// Name and slug of each destination asked about.
pub type Names = HashMap<Uuid, (String, String)>;

pub trait Registry: Send + Sync + 'static {
    /// The enabled destination with this slug.
    fn provider<'a>(&'a self, slug: &'a str) -> BoxFuture<'a, Result<Option<Provider>, Failure>>;
    /// The enabled grant joining this application to this destination, with its credential.
    fn grant(&self, application_id: Uuid, provider_id: Uuid) -> BoxFuture<'_, Result<Option<Grant>, Failure>>;
    /// Names and slugs of destinations, for the traffic report.
    fn names(&self, ids: Vec<Uuid>) -> BoxFuture<'_, Result<Names, Failure>>;
}

pub struct PgRegistry(pub PgPool);

const PROVIDER: &str = "SELECT id, name, slug, base_url, enabled, allow_private_destination, cache_enabled, \
    cache_ttl_seconds, normalize_json, json_array_paths, graphql_path, graphql_max_depth, graphql_max_aliases, \
    rate_limit_per_minute, rate_limit_burst FROM providers WHERE slug = $1 AND enabled = TRUE";

const GRANT: &str = "SELECT g.id, g.application_id, g.provider_id, g.rate_limit_per_minute, g.rate_limit_burst, \
    g.path_prefix, g.allowed_methods, g.allow_account_identity, g.graphql_operations, g.graphql_root_fields, \
    c.id AS credential_id, c.owner_id, c.provider_id AS credential_provider_id, c.auth_type, c.header_name, \
    c.query_parameter, c.token_url, c.token_scopes, c.token_client_auth, c.client_id_header, \
    c.connection_authorization_url, c.connection_token_url, c.connection_scopes, c.connection_client_auth, \
    c.connection_provisioned, c.signature_algorithm, c.signature_template, c.signature_encoding, \
    c.signature_header, c.signature_parameter, c.timestamp_header, c.timestamp_parameter, c.authorized_at, \
    c.secret_path, c.enabled AS credential_enabled, c.awaiting_provision \
    FROM grants g JOIN credentials c ON c.id = g.credential_id \
    WHERE g.application_id = $1 AND g.provider_id = $2 AND g.enabled = TRUE \
    ORDER BY g.created_at LIMIT 1";

fn provider_row(row: &sqlx::postgres::PgRow) -> Result<Provider, sqlx::Error> {
    Ok(Provider {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        slug: row.try_get("slug")?,
        base_url: row.try_get("base_url")?,
        enabled: row.try_get("enabled")?,
        allow_private_destination: row.try_get("allow_private_destination")?,
        cache_enabled: row.try_get("cache_enabled")?,
        cache_ttl_seconds: row.try_get("cache_ttl_seconds")?,
        normalize_json: row.try_get("normalize_json")?,
        json_array_paths: row.try_get("json_array_paths")?,
        graphql_path: row.try_get("graphql_path")?,
        graphql_max_depth: row.try_get("graphql_max_depth")?,
        graphql_max_aliases: row.try_get("graphql_max_aliases")?,
        rate_limit_per_minute: row.try_get("rate_limit_per_minute")?,
        rate_limit_burst: row.try_get("rate_limit_burst")?,
    })
}

fn grant_row(row: &sqlx::postgres::PgRow) -> Result<Grant, Failure> {
    let auth_type: String = row.try_get("auth_type")?;
    let auth_type: AuthType = auth_type.parse().map_err(|e: String| Failure::internal(anyhow::anyhow!(e)))?;
    let text = |name: &str| -> Result<Option<String>, Failure> { Ok(row.try_get::<Option<String>, _>(name)?) };
    let credential = Credential {
        id: row.try_get("credential_id")?,
        owner_id: row.try_get("owner_id")?,
        provider_id: row.try_get("credential_provider_id")?,
        auth_type,
        header_name: text("header_name")?,
        query_parameter: text("query_parameter")?,
        token_url: text("token_url")?,
        token_scopes: text("token_scopes")?,
        token_client_auth: TokenClientAuth::parse(text("token_client_auth")?.as_deref()),
        client_id_header: text("client_id_header")?,
        connection_authorization_url: text("connection_authorization_url")?,
        connection_token_url: text("connection_token_url")?,
        connection_scopes: text("connection_scopes")?,
        connection_client_auth: TokenClientAuth::parse(text("connection_client_auth")?.as_deref()),
        connection_provisioned: row.try_get("connection_provisioned")?,
        signature: signature_settings(
            auth_type,
            text("signature_algorithm")?.as_deref(),
            text("signature_template")?.as_deref(),
            text("signature_encoding")?.as_deref(),
            text("signature_header")?,
            text("signature_parameter")?,
            text("timestamp_header")?,
            text("timestamp_parameter")?,
        ),
        authorized_at: row.try_get("authorized_at")?,
        secret_path: row.try_get("secret_path")?,
        enabled: row.try_get("credential_enabled")?,
        awaiting_provision: row.try_get("awaiting_provision")?,
    };
    Ok(Grant {
        id: row.try_get("id")?,
        application_id: row.try_get("application_id")?,
        provider_id: row.try_get("provider_id")?,
        rate_limit_per_minute: row.try_get("rate_limit_per_minute")?,
        rate_limit_burst: row.try_get("rate_limit_burst")?,
        scope: GrantScope::of(
            text("path_prefix")?.as_deref(),
            text("allowed_methods")?.as_deref(),
            row.try_get("allow_account_identity")?,
            text("graphql_operations")?.as_deref(),
            text("graphql_root_fields")?.as_deref(),
        ),
        credential: Arc::new(credential),
    })
}

impl Registry for PgRegistry {
    fn provider<'a>(&'a self, slug: &'a str) -> BoxFuture<'a, Result<Option<Provider>, Failure>> {
        Box::pin(async move {
            let row = sqlx::query(PROVIDER).bind(slug).fetch_optional(&self.0).await?;
            Ok(row.as_ref().map(provider_row).transpose()?)
        })
    }

    fn grant(&self, application_id: Uuid, provider_id: Uuid) -> BoxFuture<'_, Result<Option<Grant>, Failure>> {
        Box::pin(async move {
            let row = sqlx::query(GRANT).bind(application_id).bind(provider_id).fetch_optional(&self.0).await?;
            row.as_ref().map(grant_row).transpose()
        })
    }

    fn names(&self, ids: Vec<Uuid>) -> BoxFuture<'_, Result<Names, Failure>> {
        Box::pin(async move {
            if ids.is_empty() {
                return Ok(HashMap::new());
            }
            let rows = sqlx::query("SELECT id, name, slug FROM providers WHERE id = ANY($1)")
                .bind(&ids)
                .fetch_all(&self.0)
                .await?;
            let mut names = HashMap::new();
            for row in rows {
                names.insert(row.try_get("id")?, (row.try_get("name")?, row.try_get("slug")?));
            }
            Ok(names)
        })
    }
}

/// A registry held in memory, for tests.
#[derive(Default)]
pub struct MemoryRegistry {
    pub providers: Mutex<Vec<Provider>>,
    pub grants: Mutex<Vec<Grant>>,
    pub lookups: AtomicU64,
}

impl Registry for MemoryRegistry {
    fn provider<'a>(&'a self, slug: &'a str) -> BoxFuture<'a, Result<Option<Provider>, Failure>> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        let found = self.providers.lock().unwrap().iter().find(|p| p.slug == slug && p.enabled).cloned();
        Box::pin(async move { Ok(found) })
    }

    fn grant(&self, application_id: Uuid, provider_id: Uuid) -> BoxFuture<'_, Result<Option<Grant>, Failure>> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        let found = self
            .grants
            .lock()
            .unwrap()
            .iter()
            .find(|g| g.application_id == application_id && g.provider_id == provider_id)
            .cloned();
        Box::pin(async move { Ok(found) })
    }

    fn names(&self, ids: Vec<Uuid>) -> BoxFuture<'_, Result<Names, Failure>> {
        let names = self
            .providers
            .lock()
            .unwrap()
            .iter()
            .filter(|p| ids.contains(&p.id))
            .map(|p| (p.id, (p.name.clone(), p.slug.clone())))
            .collect();
        Box::pin(async move { Ok(names) })
    }
}

struct Held<T> {
    value: Arc<T>,
    expires: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthorizationStats {
    pub enabled: bool,
    pub providers: usize,
    pub grants: usize,
    pub hits: u64,
    pub misses: u64,
}

/// How long a slug that named no enabled destination is answered as unknown without asking again.
const UNKNOWN_SLUG_TTL: Duration = Duration::from_secs(5);
/// The most unknown slugs remembered at once.
const UNKNOWN_SLUG_ENTRIES: usize = 1024;

/// Destinations and grants, held for seconds so the database is off the request path. Sharded
/// maps rather than one locked LRU: a hit takes a shard read lock and nothing else. At the cap an
/// expired entry is dropped, else the one closest to expiry among a few sampled (Caffeine's
/// `maximumSize` evicted approximately too).
///
/// A slug that resolved to nothing is remembered too, for [`UNKNOWN_SLUG_TTL`], so a caller
/// knocking on an API that does not exist does not cost a query per call. Any destination change
/// (creation included) forgets every such slug, so a new or re-enabled API answers at once.
pub struct AuthorizationCache {
    enabled: bool,
    ttl: Duration,
    max_entries: usize,
    providers: DashMap<String, Held<Provider>>,
    unknown: DashMap<String, Instant>,
    /// Moves on every forgetting of unknown slugs; see [`Self::remember_unknown`].
    unknown_generation: AtomicU64,
    grants: DashMap<(Uuid, Uuid), Held<Grant>>,
    hits: AtomicU64,
    misses: AtomicU64,
}

fn live<K, Q, T>(map: &DashMap<K, Held<T>>, key: &Q) -> Option<Arc<T>>
where
    K: std::hash::Hash + Eq + Clone + std::borrow::Borrow<Q>,
    Q: std::hash::Hash + Eq + ?Sized,
{
    let found = map.get(key).map(|held| (held.value.clone(), held.expires))?;
    if Instant::now() >= found.1 {
        map.remove_if(key, |_, held| Instant::now() >= held.expires);
        return None;
    }
    Some(found.0)
}

fn bounded_insert<K: std::hash::Hash + Eq + Clone, T>(map: &DashMap<K, Held<T>>, max: usize, key: K, held: Held<T>) {
    if map.len() >= max && !map.contains_key(&key) {
        let now = Instant::now();
        map.retain(|_, h| h.expires > now);
        while map.len() >= max {
            let victim = map.iter().take(8).min_by_key(|e| e.value().expires).map(|e| e.key().clone());
            match victim {
                Some(victim) => {
                    map.remove(&victim);
                }
                None => break,
            }
        }
    }
    map.insert(key, held);
}

impl AuthorizationCache {
    pub fn new(enabled: bool, ttl: Duration, max_entries: u32) -> Self {
        Self {
            enabled: enabled && !ttl.is_zero() && max_entries > 0,
            ttl,
            max_entries: max_entries.max(1) as usize,
            providers: DashMap::new(),
            unknown: DashMap::new(),
            unknown_generation: AtomicU64::new(0),
            grants: DashMap::new(),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub async fn provider(&self, slug: &str, registry: &dyn Registry) -> Result<Option<Arc<Provider>>, Failure> {
        if !self.enabled {
            return Ok(registry.provider(slug).await?.map(Arc::new));
        }
        if let Some(held) = live(&self.providers, slug) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(Some(held));
        }
        if self.known_unknown(slug) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        // Read before asking, so a change published while the query runs is not undone by it.
        let generation = self.unknown_generation.load(Ordering::Acquire);
        let resolved = registry.provider(slug).await?.map(Arc::new);
        match &resolved {
            Some(p) => {
                let held = Held { value: p.clone(), expires: Instant::now() + self.ttl };
                bounded_insert(&self.providers, self.max_entries, slug.to_string(), held);
            }
            None => self.remember_unknown(slug, generation),
        }
        Ok(resolved)
    }

    pub async fn grant(
        &self,
        application_id: Uuid,
        provider_id: Uuid,
        registry: &dyn Registry,
    ) -> Result<Option<Arc<Grant>>, Failure> {
        if !self.enabled {
            return Ok(registry.grant(application_id, provider_id).await?.map(Arc::new));
        }
        let key = (application_id, provider_id);
        if let Some(held) = live(&self.grants, &key) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(Some(held));
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let resolved = registry.grant(application_id, provider_id).await?.map(Arc::new);
        if let Some(g) = &resolved {
            let held = Held { value: g.clone(), expires: Instant::now() + self.ttl };
            bounded_insert(&self.grants, self.max_entries, key, held);
        }
        Ok(resolved)
    }

    fn known_unknown(&self, slug: &str) -> bool {
        let Some(until) = self.unknown.get(slug).map(|e| *e.value()) else { return false };
        if Instant::now() < until {
            return true;
        }
        self.unknown.remove_if(slug, |_, until| Instant::now() >= *until);
        false
    }

    fn remember_unknown(&self, slug: &str, generation: u64) {
        if self.unknown.len() >= UNKNOWN_SLUG_ENTRIES {
            let now = Instant::now();
            self.unknown.retain(|_, until| *until > now);
            if self.unknown.len() >= UNKNOWN_SLUG_ENTRIES {
                // Somebody is spraying names: forgetting them all costs a query each, nothing more.
                self.unknown.clear();
            }
        }
        self.unknown.insert(slug.to_string(), Instant::now() + UNKNOWN_SLUG_TTL);
        // A destination created while the query ran must not stay hidden behind this entry.
        if self.unknown_generation.load(Ordering::Acquire) != generation {
            self.unknown.remove(slug);
        }
    }

    fn forget_unknown(&self) {
        self.unknown_generation.fetch_add(1, Ordering::AcqRel);
        self.unknown.clear();
    }

    /// A destination was created, changed or removed: what was held for it, and every slug
    /// remembered as unknown (its slug may be one of them).
    pub fn forget_provider(&self, provider_id: Uuid) {
        self.forget_unknown();
        self.providers.retain(|_, h| h.value.id != provider_id);
        self.grants.retain(|(_, p), _| *p != provider_id);
    }

    pub fn forget_grant(&self, grant_id: Uuid) {
        self.grants.retain(|_, h| h.value.id != grant_id);
    }

    pub fn forget_credential(&self, credential_id: Uuid) {
        self.grants.retain(|_, h| h.value.credential.id != credential_id);
    }

    /// Not in the Java cache, which waited out the TTL: an application changing owner or being
    /// disabled drops its grants at once.
    pub fn forget_application(&self, application_id: Uuid) {
        self.grants.retain(|(a, _), _| *a != application_id);
    }

    pub fn clear(&self) {
        self.forget_unknown();
        self.providers.clear();
        self.grants.clear();
    }

    pub fn stats(&self) -> AuthorizationStats {
        AuthorizationStats {
            enabled: self.enabled,
            providers: self.providers.len(),
            grants: self.grants.len(),
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (MemoryRegistry, Provider, Grant) {
        let registry = MemoryRegistry::default();
        let provider = Provider::new("billing", "https://billing.example");
        let grant = Grant::new(Uuid::new_v4(), &provider, Credential::new(&provider, AuthType::Bearer));
        registry.providers.lock().unwrap().push(provider.clone());
        registry.grants.lock().unwrap().push(grant.clone());
        (registry, provider, grant)
    }

    fn reads(registry: &MemoryRegistry) -> u64 {
        registry.lookups.load(Ordering::Relaxed)
    }

    #[tokio::test]
    async fn resolves_a_destination_and_a_grant_once_for_as_long_as_they_are_held() {
        let (registry, provider, grant) = fixture();
        let cache = AuthorizationCache::new(true, Duration::from_secs(10), 100);
        cache.provider("billing", &registry).await.unwrap();
        assert_eq!(cache.provider("billing", &registry).await.unwrap().unwrap().id, provider.id);
        cache.grant(grant.application_id, provider.id, &registry).await.unwrap();
        assert_eq!(cache.grant(grant.application_id, provider.id, &registry).await.unwrap().unwrap().id, grant.id);
        assert_eq!(reads(&registry), 2);
        assert_eq!((cache.stats().hits, cache.stats().misses), (2, 2));
    }

    #[tokio::test]
    async fn never_answers_one_application_with_another_applications_grant() {
        let (registry, provider, grant) = fixture();
        let theirs = Grant::new(Uuid::new_v4(), &provider, Credential::new(&provider, AuthType::Bearer));
        registry.grants.lock().unwrap().push(theirs.clone());
        let cache = AuthorizationCache::new(true, Duration::from_secs(10), 100);
        cache.grant(grant.application_id, provider.id, &registry).await.unwrap();
        let found = cache.grant(theirs.application_id, provider.id, &registry).await.unwrap().unwrap();
        assert_eq!(found.credential.id, theirs.credential.id);
    }

    #[tokio::test]
    async fn an_unknown_slug_is_asked_about_once_until_a_destination_changes() {
        let (registry, _, _) = fixture();
        let cache = AuthorizationCache::new(true, Duration::from_secs(10), 100);
        assert!(cache.provider("invented", &registry).await.unwrap().is_none());
        assert!(cache.provider("invented", &registry).await.unwrap().is_none());
        assert_eq!(reads(&registry), 1);
        assert_eq!(cache.stats().providers, 0);
        // The API is created: its creation is announced, and it answers on the next call.
        let created = Provider::new("invented", "https://invented.example");
        registry.providers.lock().unwrap().push(created.clone());
        cache.forget_provider(created.id);
        assert_eq!(cache.provider("invented", &registry).await.unwrap().unwrap().id, created.id);
        assert_eq!(reads(&registry), 2);
    }

    #[tokio::test]
    async fn an_unknown_slug_is_asked_about_again_after_a_few_seconds() {
        let (registry, _, _) = fixture();
        let cache = AuthorizationCache::new(true, Duration::from_secs(10), 100);
        cache.provider("invented", &registry).await.unwrap();
        cache.unknown.insert("invented".into(), Instant::now());
        cache.provider("invented", &registry).await.unwrap();
        assert_eq!(reads(&registry), 2);
    }

    #[tokio::test]
    async fn unknown_slugs_are_bounded() {
        let registry = MemoryRegistry::default();
        let cache = AuthorizationCache::new(true, Duration::from_secs(10), 100);
        for i in 0..(UNKNOWN_SLUG_ENTRIES + 10) {
            cache.provider(&format!("nothing-{i}"), &registry).await.unwrap();
        }
        assert!(cache.unknown.len() <= UNKNOWN_SLUG_ENTRIES);
        cache.clear();
        assert!(cache.unknown.is_empty());
    }

    #[tokio::test]
    async fn an_expired_entry_is_resolved_again() {
        let (registry, _, _) = fixture();
        let cache = AuthorizationCache::new(true, Duration::from_millis(30), 100);
        cache.provider("billing", &registry).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        cache.provider("billing", &registry).await.unwrap();
        assert_eq!(reads(&registry), 2);
    }

    #[tokio::test]
    async fn changes_drop_exactly_what_they_affect() {
        let (registry, provider, grant) = fixture();
        let cache = AuthorizationCache::new(true, Duration::from_secs(10), 100);
        cache.provider("billing", &registry).await.unwrap();
        cache.grant(grant.application_id, provider.id, &registry).await.unwrap();
        cache.forget_credential(Uuid::new_v4());
        assert_eq!(cache.stats().grants, 1);
        cache.forget_credential(grant.credential.id);
        assert_eq!(cache.stats().grants, 0);
        cache.grant(grant.application_id, provider.id, &registry).await.unwrap();
        cache.forget_grant(grant.id);
        assert_eq!(cache.stats().grants, 0);
        cache.grant(grant.application_id, provider.id, &registry).await.unwrap();
        cache.forget_provider(provider.id);
        assert_eq!((cache.stats().providers, cache.stats().grants), (0, 0));
    }

    #[tokio::test]
    async fn when_disabled_every_call_reads_the_registry_again() {
        let (registry, _, _) = fixture();
        let cache = AuthorizationCache::new(false, Duration::from_secs(10), 100);
        cache.provider("billing", &registry).await.unwrap();
        cache.provider("billing", &registry).await.unwrap();
        assert_eq!(reads(&registry), 2);
        assert!(!cache.stats().enabled);
    }

    #[tokio::test]
    async fn holds_no_more_than_its_cap() {
        let registry = MemoryRegistry::default();
        for i in 0..10 {
            registry.providers.lock().unwrap().push(Provider::new(&format!("p{i}"), "https://x.example"));
        }
        let cache = AuthorizationCache::new(true, Duration::from_secs(10), 4);
        for i in 0..10 {
            cache.provider(&format!("p{i}"), &registry).await.unwrap();
        }
        assert!(cache.stats().providers <= 4);
    }
}
