//! Application (machine) authentication, shared by the gateway (static key headers) and the token
//! exchange (`client_id` / `client_secret`): `ApplicationAuthenticator`, `ApiKeyCache`,
//! `ApiKeyGenerator` and `GatewayPrincipal` from `io.janus.security`.
//!
//! Lives in core because three crates need it: gateway, oauth, and registry (which mints keys and
//! must invalidate the cache when a key is rotated, an application disabled, deleted or handed to
//! another owner — call [`ApiKeyCache::invalidate`], and publish the matching
//! [`crate::events::RegistryEvent`] so token stores drop their tokens too).

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine;
use lru::LruCache;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::password::Passwords;

/// Who a gateway call authenticated as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayPrincipal {
    pub application_id: Uuid,
    pub application_name: String,
    pub owner_id: Uuid,
    pub owner_username: String,
    /// Origins the application declared; empty means any.
    pub allowed_origins: BTreeSet<String>,
}

impl GatewayPrincipal {
    pub fn allows_origin(&self, origin: Option<&str>) -> bool {
        match origin {
            None => true,
            Some(o) => self.allowed_origins.is_empty() || self.allowed_origins.contains(o),
        }
    }
}

const KEY_TTL: Duration = Duration::from_secs(5 * 60);
const KEY_CACHE_ENTRIES: usize = 10_000;

struct CachedKey {
    stored_hash: String,
    principal: GatewayPrincipal,
    expires: Instant,
}

/// Verified API keys, remembered five minutes so a proxied request pays neither a BCrypt
/// comparison nor a database read each time. Keyed by application and a digest of the presented
/// key. The entry holds everything the gateway reads about the application (name, owner, origins),
/// so it must be dropped whenever any of those change: every mutation publishes
/// `ApplicationChanged` (update, disable, rotation, deletion, transfer), and `AccountChanged` /
/// `RecordsTransferred` clear the lot.
pub struct ApiKeyCache {
    entries: Mutex<LruCache<(Uuid, [u8; 32]), CachedKey>>,
}

impl Default for ApiKeyCache {
    fn default() -> Self {
        Self { entries: Mutex::new(LruCache::new(NonZeroUsize::new(KEY_CACHE_ENTRIES).unwrap())) }
    }
}

impl ApiKeyCache {
    pub fn lookup(&self, application_id: Uuid, presented_key: &str, stored_hash: &str) -> Option<GatewayPrincipal> {
        let key = (application_id, digest(presented_key));
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.get(&key)?;
        let fresh = Instant::now() < entry.expires;
        let same: bool = entry.stored_hash.as_bytes().ct_eq(stored_hash.as_bytes()).into();
        if fresh && same {
            return Some(entry.principal.clone());
        }
        entries.pop(&key);
        None
    }

    /// The principal a key was verified as, without consulting the stored hash: invalidation, not
    /// a fresh read, is what keeps the entry true.
    pub fn verified(&self, application_id: Uuid, presented_key: &str) -> Option<GatewayPrincipal> {
        let key = (application_id, digest(presented_key));
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.get(&key)?;
        if Instant::now() < entry.expires {
            return Some(entry.principal.clone());
        }
        entries.pop(&key);
        None
    }

    pub fn store(&self, application_id: Uuid, presented_key: &str, stored_hash: &str, principal: GatewayPrincipal) {
        self.entries.lock().unwrap().put(
            (application_id, digest(presented_key)),
            CachedKey { stored_hash: stored_hash.to_string(), principal, expires: Instant::now() + KEY_TTL },
        );
    }

    /// Drops every verified key of one application.
    pub fn invalidate(&self, application_id: Uuid) {
        let mut entries = self.entries.lock().unwrap();
        let stale: Vec<_> = entries.iter().filter(|((id, _), _)| *id == application_id).map(|(k, _)| *k).collect();
        for k in stale {
            entries.pop(&k);
        }
    }

    pub fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }
}

fn digest(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

/// A newly issued API key: shown once, stored as `hash`.
#[derive(Debug, Clone)]
pub struct IssuedKey {
    pub value: String,
    pub hash: String,
}

/// `ApiKeyGenerator.issue()`: `jns_` + 32 random bytes in unpadded base64url, BCrypt-hashed.
pub async fn issue_api_key(passwords: &Passwords) -> anyhow::Result<IssuedKey> {
    let material: [u8; 32] = rand::random();
    let value = format!("jns_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(material));
    let hash = passwords.hash(&value).await?;
    Ok(IssuedKey { value, hash })
}

#[derive(sqlx::FromRow)]
struct ApplicationRow {
    id: Uuid,
    name: String,
    api_key_hash: String,
    enabled: bool,
    owner_id: Uuid,
    owner_username: String,
    owner_enabled: bool,
    allowed_origins: Vec<String>,
}

/// `ApplicationAuthenticator.authenticate`: the principal for a valid, enabled application of an
/// enabled account, and its key, else `None`. A disabled account's services are refused with it:
/// disabling is what an administrator does when a person leaves or is compromised, and a service
/// that kept calling with their credentials would be the access the disabling meant to end. A key verified within the last five minutes, and not invalidated since, is
/// answered from memory without reading the application. Otherwise the row is read; an unknown or
/// disabled application still costs a comparison, so timing does not disclose which identifiers
/// exist. Throttling is the caller's (key `gateway:<ip>` or `oauth:<ip>`).
pub async fn authenticate_application(
    db: &sqlx::PgPool,
    passwords: &Passwords,
    cache: &ApiKeyCache,
    application_id: Uuid,
    presented_key: &str,
) -> Result<Option<GatewayPrincipal>, sqlx::Error> {
    if presented_key.is_empty() {
        return Ok(None);
    }
    if let Some(principal) = cache.verified(application_id, presented_key) {
        return Ok(Some(principal));
    }
    let row = sqlx::query_as::<_, ApplicationRow>(
        "SELECT a.id, a.name, a.api_key_hash, a.enabled, a.owner_id, o.username AS owner_username, o.enabled AS owner_enabled, \
                ARRAY(SELECT origin FROM application_origins WHERE application_id = a.id ORDER BY origin) AS allowed_origins \
         FROM applications a JOIN accounts o ON o.id = a.owner_id WHERE a.id = $1",
    )
    .bind(application_id)
    .fetch_optional(db)
    .await?;
    let Some(app) = row.filter(|a| a.enabled && a.owner_enabled) else {
        passwords.verify_decoy(presented_key).await;
        return Ok(None);
    };
    if !passwords.verify(presented_key, &app.api_key_hash).await {
        return Ok(None);
    }
    let principal = GatewayPrincipal {
        application_id: app.id,
        application_name: app.name,
        owner_id: app.owner_id,
        owner_username: app.owner_username,
        allowed_origins: app.allowed_origins.into_iter().collect(),
    };
    cache.store(application_id, presented_key, &app.api_key_hash, principal.clone());
    Ok(Some(principal))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal(id: Uuid) -> GatewayPrincipal {
        GatewayPrincipal {
            application_id: id,
            application_name: "orders".into(),
            owner_id: Uuid::nil(),
            owner_username: "ana".into(),
            allowed_origins: BTreeSet::new(),
        }
    }

    #[test]
    fn cache_honours_only_the_hash_it_verified() {
        let cache = ApiKeyCache::default();
        let id = Uuid::new_v4();
        cache.store(id, "jns_key", "$2a$hash1", principal(id));
        assert!(cache.lookup(id, "jns_key", "$2a$hash1").is_some());
        assert!(cache.lookup(id, "jns_other", "$2a$hash1").is_none());
        assert!(cache.lookup(id, "jns_key", "$2a$hash2").is_none());
        // The mismatch dropped the entry.
        assert!(cache.lookup(id, "jns_key", "$2a$hash1").is_none());
        cache.store(id, "jns_key", "$2a$hash1", principal(id));
        cache.invalidate(id);
        assert!(cache.lookup(id, "jns_key", "$2a$hash1").is_none());
    }

    #[test]
    fn a_verified_key_is_answered_until_invalidated() {
        let cache = ApiKeyCache::default();
        let (id, other) = (Uuid::new_v4(), Uuid::new_v4());
        cache.store(id, "jns_key", "$2a$hash1", principal(id));
        cache.store(other, "jns_key", "$2a$hash1", principal(other));
        assert_eq!(cache.verified(id, "jns_key"), Some(principal(id)));
        assert!(cache.verified(id, "jns_other").is_none());
        cache.invalidate(id);
        assert!(cache.verified(id, "jns_key").is_none());
        assert!(cache.verified(other, "jns_key").is_some());
        cache.clear();
        assert!(cache.verified(other, "jns_key").is_none());
    }

    #[test]
    fn origins_narrow_only_when_declared() {
        let mut p = principal(Uuid::nil());
        assert!(p.allows_origin(Some("https://x")));
        p.allowed_origins.insert("https://a".into());
        assert!(p.allows_origin(Some("https://a")));
        assert!(!p.allows_origin(Some("https://x")));
        assert!(p.allows_origin(None));
    }

    #[tokio::test]
    async fn issued_keys_look_like_javas() {
        let key = issue_api_key(&Passwords::new(4)).await.unwrap();
        assert!(key.value.starts_with("jns_"));
        assert_eq!(key.value.len(), 4 + 43);
        assert!(Passwords::new(4).verify(&key.value, &key.hash).await);
    }
}
