//! `AccessTokenStore`: the bearer tokens Janus has issued and not yet forgotten.
//!
//! In memory, per instance, opaque rather than signed so that revocation is immediate. Entries are
//! keyed by the SHA-256 of the token, so a heap dump yields nothing that can be presented.
//! Bounded twice: a ceiling for the whole store and one per application, so one caller asking for
//! tokens in a loop evicts its own tokens rather than everybody else's.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use janus_core::application_tokens::ApplicationTokenResolver;
use janus_core::auth::applications::GatewayPrincipal;
use janus_core::config::OAuthConfig;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::support::random_value;

pub const PREFIX: &str = "jnt_";
const ENTROPY_BYTES: usize = 32;

type Key = [u8; 32];

struct Grant {
    principal: GatewayPrincipal,
    /// Monotonic, so a clock adjustment cannot extend a token.
    expires: Instant,
    /// Position in the access order.
    seq: u64,
}

#[derive(Default)]
struct Issued {
    grants: HashMap<Key, Grant>,
    /// Least recently used first, like the access-ordered `LinkedHashMap`.
    order: BTreeMap<u64, Key>,
    next: u64,
}

impl Issued {
    fn touch(&mut self, key: &Key) {
        let next = self.next;
        if let Some(grant) = self.grants.get_mut(key) {
            self.order.remove(&grant.seq);
            grant.seq = next;
            self.order.insert(next, *key);
            self.next += 1;
        }
    }

    fn remove(&mut self, key: &Key) -> Option<Grant> {
        let grant = self.grants.remove(key)?;
        self.order.remove(&grant.seq);
        Some(grant)
    }

    /// Drops the `excess` least recently used entries among those `among` admits.
    fn drop_oldest(&mut self, mut excess: usize, among: impl Fn(&Grant) -> bool) {
        if excess == 0 {
            return;
        }
        let mut victims = Vec::new();
        for key in self.order.values() {
            if excess == 0 {
                break;
            }
            if among(&self.grants[key]) {
                victims.push(*key);
                excess -= 1;
            }
        }
        for key in victims {
            self.remove(&key);
        }
    }
}

pub struct AccessTokenStore {
    max_entries: usize,
    max_per_application: usize,
    issued: Mutex<Issued>,
}

impl AccessTokenStore {
    pub fn new(config: &OAuthConfig) -> Self {
        Self::with_bounds(config.max_active_tokens as usize, config.application_token_ceiling() as usize)
    }

    pub fn with_bounds(max_entries: usize, max_per_application: usize) -> Self {
        Self { max_entries, max_per_application, issued: Mutex::new(Issued::default()) }
    }

    /// Mints a token for this caller and answers the value, which is the only time it exists.
    pub fn issue(&self, principal: GatewayPrincipal, ttl_seconds: u64) -> String {
        let token = format!("{PREFIX}{}", random_value(ENTROPY_BYTES));
        let application_id = principal.application_id;
        let expires = Instant::now() + Duration::from_secs(ttl_seconds);
        let mut issued = self.issued.lock().unwrap();
        let key = key(&token);
        let seq = issued.next;
        issued.next += 1;
        if let Some(previous) = issued.grants.insert(key, Grant { principal, expires, seq }) {
            issued.order.remove(&previous.seq);
        }
        issued.order.insert(seq, key);
        self.enforce_bounds(&mut issued, application_id);
        token
    }

    /// Expired entries first, then the caller's own ceiling, then the store's.
    fn enforce_bounds(&self, issued: &mut Issued, application_id: Uuid) {
        let now = Instant::now();
        let expired: Vec<Key> = issued.grants.iter().filter(|(_, g)| now >= g.expires).map(|(k, _)| *k).collect();
        for key in expired {
            issued.remove(&key);
        }
        let held = issued.grants.values().filter(|g| g.principal.application_id == application_id).count();
        issued.drop_oldest(held.saturating_sub(self.max_per_application), |g| {
            g.principal.application_id == application_id
        });
        let total = issued.grants.len();
        issued.drop_oldest(total.saturating_sub(self.max_entries), |_| true);
    }

    /// The caller behind a bearer token, or nothing if it is unknown, expired, or revoked.
    pub fn resolve(&self, token: &str) -> Option<GatewayPrincipal> {
        if token.is_empty() {
            return None;
        }
        let key = key(token);
        let mut issued = self.issued.lock().unwrap();
        let expires = issued.grants.get(&key)?.expires;
        if Instant::now() >= expires {
            issued.remove(&key);
            return None;
        }
        issued.touch(&key);
        Some(issued.grants[&key].principal.clone())
    }

    pub fn revoke(&self, token: &str) -> bool {
        self.issued.lock().unwrap().remove(&key(token)).is_some()
    }

    /// Drops every token issued to one application: its key rotated, it was disabled, deleted, or
    /// handed to somebody else.
    pub fn revoke_application(&self, application_id: Uuid) -> usize {
        self.revoke_where(|p| p.application_id == application_id)
    }

    /// Drops every token issued to an application this account owned (its records were handed to
    /// somebody else).
    pub fn revoke_owner(&self, owner_id: Uuid) -> usize {
        self.revoke_where(|p| p.owner_id == owner_id)
    }

    fn revoke_where(&self, matches: impl Fn(&GatewayPrincipal) -> bool) -> usize {
        let mut issued = self.issued.lock().unwrap();
        let victims: Vec<Key> = issued.grants.iter().filter(|(_, g)| matches(&g.principal)).map(|(k, _)| *k).collect();
        for key in &victims {
            issued.remove(key);
        }
        victims.len()
    }

    pub fn clear(&self) {
        let mut issued = self.issued.lock().unwrap();
        issued.grants.clear();
        issued.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.issued.lock().unwrap().grants.len()
    }
}

fn key(token: &str) -> Key {
    Sha256::digest(token.as_bytes()).into()
}

impl ApplicationTokenResolver for AccessTokenStore {
    fn resolve(&self, token: &str) -> Option<GatewayPrincipal> {
        AccessTokenStore::resolve(self, token)
    }
}

/// Ported from `AccessTokenStoreTest`.
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn store(max_entries: usize) -> AccessTokenStore {
        AccessTokenStore::with_bounds(max_entries, (max_entries / 10).max(8))
    }

    fn caller() -> GatewayPrincipal {
        GatewayPrincipal {
            application_id: Uuid::new_v4(),
            application_name: "orders".into(),
            owner_id: Uuid::new_v4(),
            owner_username: "ana".into(),
            allowed_origins: BTreeSet::new(),
        }
    }

    #[test]
    fn issues_a_prefixed_token_that_resolves_back_to_its_caller() {
        let store = store(10);
        let principal = caller();
        let token = store.issue(principal.clone(), 60);
        assert!(token.starts_with(PREFIX));
        assert_eq!(store.resolve(&token), Some(principal));
    }

    #[test]
    fn every_token_is_distinct() {
        let store = store(10);
        assert_ne!(store.issue(caller(), 60), store.issue(caller(), 60));
    }

    #[test]
    fn an_expired_token_resolves_to_nothing() {
        let store = store(10);
        let token = store.issue(caller(), 0);
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(store.resolve(&token), None);
    }

    #[test]
    fn an_unknown_or_empty_token_resolves_to_nothing() {
        let store = store(10);
        assert_eq!(store.resolve("jnt_never-issued"), None);
        assert_eq!(store.resolve(""), None);
    }

    #[test]
    fn a_revoked_token_stops_working_at_once() {
        let store = store(10);
        let token = store.issue(caller(), 600);
        assert!(store.revoke(&token));
        assert_eq!(store.resolve(&token), None);
        assert!(!store.revoke(&token));
    }

    #[test]
    fn revoking_an_application_drops_its_tokens_and_only_its_tokens() {
        let store = store(10);
        let mine = caller();
        let theirs = caller();
        let first = store.issue(mine.clone(), 600);
        let second = store.issue(mine.clone(), 600);
        let other = store.issue(theirs.clone(), 600);
        assert_eq!(store.revoke_application(mine.application_id), 2);
        assert_eq!(store.resolve(&first), None);
        assert_eq!(store.resolve(&second), None);
        assert_eq!(store.resolve(&other), Some(theirs));
    }

    #[test]
    fn the_oldest_tokens_are_dropped_once_the_store_is_full() {
        let store = store(2);
        let first = store.issue(caller(), 600);
        store.issue(caller(), 600);
        store.issue(caller(), 600);
        assert_eq!(store.resolve(&first), None);
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn one_application_in_a_loop_evicts_its_own_tokens_and_nobody_elses() {
        let store = AccessTokenStore::with_bounds(100, 2);
        let quiet = caller();
        let theirs = store.issue(quiet.clone(), 600);
        let noisy = caller();
        let mut kept = String::new();
        for _ in 0..20 {
            kept = store.issue(noisy.clone(), 600);
        }
        assert_eq!(store.resolve(&theirs), Some(quiet), "the quiet caller keeps what it was given");
        assert_eq!(store.resolve(&kept), Some(noisy.clone()), "the noisy one keeps its most recent");
        assert_eq!(store.revoke_application(noisy.application_id), 2, "and holds no more than its own ceiling");
    }

    #[test]
    fn what_has_expired_is_given_up_before_anything_still_valid() {
        let store = store(3);
        let oldest = caller();
        let earliest = store.issue(oldest.clone(), 600);
        store.issue(caller(), 600);
        store.issue(caller(), 1);
        std::thread::sleep(Duration::from_millis(1100));
        store.issue(caller(), 600);
        assert_eq!(store.resolve(&earliest), Some(oldest));
    }

    #[test]
    fn a_resolved_token_is_the_most_recently_used() {
        let store = store(2);
        let first = store.issue(caller(), 600);
        let second = store.issue(caller(), 600);
        assert!(store.resolve(&first).is_some());
        store.issue(caller(), 600);
        assert!(store.resolve(&first).is_some());
        assert_eq!(store.resolve(&second), None);
    }

    #[test]
    fn handing_records_over_drops_the_previous_owners_tokens() {
        let store = store(10);
        let mine = caller();
        let token = store.issue(mine.clone(), 600);
        let other = store.issue(caller(), 600);
        assert_eq!(store.revoke_owner(mine.owner_id), 1);
        assert_eq!(store.resolve(&token), None);
        assert!(store.resolve(&other).is_some());
        store.clear();
        assert_eq!(store.resolve(&other), None);
    }
}
