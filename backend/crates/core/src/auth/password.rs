//! BCrypt (cost 12, `BCryptPasswordEncoder(12)`) and the verified-password cache of the console
//! realm (`AdminPasswordEncoder.java`).
//!
//! Hashes in the database are Spring's: `$2a$12$…`, no `{bcrypt}` prefix (the encoder was a plain
//! `BCryptPasswordEncoder`, not a delegating one). A `{bcrypt}` prefix is still tolerated on read.
//! New hashes are written as `$2a$` so the Java application could read them back.
//!
//! Hashing runs on the blocking pool: a cost-12 comparison takes a tenth of a second of CPU.

use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lru::LruCache;
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;

pub const COST: u32 = 12;
/// How long a verified console password is remembered.
pub const CONSOLE_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const CONSOLE_CACHE_ENTRIES: usize = 64;

/// The password encoder shared by every module (`PasswordEncoder` bean) plus the console cache.
pub struct Passwords {
    cost: u32,
    verified: Mutex<LruCache<[u8; 32], Instant>>,
    decoy: OnceCell<String>,
}

impl Default for Passwords {
    fn default() -> Self {
        Self::new(COST)
    }
}

impl Passwords {
    /// `cost` other than 12 is for tests only.
    pub fn new(cost: u32) -> Self {
        Self {
            cost,
            verified: Mutex::new(LruCache::new(NonZeroUsize::new(CONSOLE_CACHE_ENTRIES).unwrap())),
            decoy: OnceCell::new(),
        }
    }

    /// A BCrypt hash of `raw` (`$2a$12$…`). Refuses passwords over 72 bytes, like Spring Security 6.
    pub async fn hash(&self, raw: &str) -> anyhow::Result<String> {
        if raw.len() > 72 {
            anyhow::bail!("password cannot be more than 72 bytes");
        }
        let raw = raw.to_string();
        let cost = self.cost;
        let parts = tokio::task::spawn_blocking(move || bcrypt::hash_with_result(raw, cost)).await??;
        Ok(parts.format_for_version(bcrypt::Version::TwoA))
    }

    /// `PasswordEncoder.matches`: false for anything that is not a BCrypt hash (the bootstrap `!`).
    /// Not cached: use it for API keys, whose cache is [`super::applications::ApiKeyCache`].
    pub async fn verify(&self, raw: &str, hash: &str) -> bool {
        let hash = hash.strip_prefix("{bcrypt}").unwrap_or(hash);
        if !hash.starts_with("$2") || raw.len() > 72 {
            return false;
        }
        let raw = raw.to_string();
        let hash = hash.to_string();
        tokio::task::spawn_blocking(move || bcrypt::verify(raw, &hash).unwrap_or(false)).await.unwrap_or(false)
    }

    /// A comparison against a hash nothing matches, so an unknown identity costs what a known one
    /// does (`DaoAuthenticationProvider`'s timing protection, `ApplicationAuthenticator`'s decoy).
    pub async fn verify_decoy(&self, raw: &str) {
        let decoy = self
            .decoy
            .get_or_init(|| async {
                let material: [u8; 32] = rand::random();
                self.hash(&hex::encode(material)).await.unwrap_or_default()
            })
            .await
            .clone();
        let _ = self.verify(raw, &decoy).await;
    }

    /// The console realm's comparison, remembering successes for five minutes keyed on a digest
    /// of the hash and the value together, so a changed password invalidates its own entries.
    pub async fn verify_console(&self, raw: &str, hash: &str) -> bool {
        let key = cache_key(raw, hash);
        {
            let mut cache = self.verified.lock().unwrap();
            if let Some(expires) = cache.get(&key).copied() {
                if Instant::now() < expires {
                    return true;
                }
                cache.pop(&key);
            }
        }
        let matched = self.verify(raw, hash).await;
        if matched {
            self.verified.lock().unwrap().put(key, Instant::now() + CONSOLE_CACHE_TTL);
        }
        matched
    }

    /// `AdminPasswordEncoder.clear()`.
    pub fn clear_console_cache(&self) {
        self.verified.lock().unwrap().clear();
    }
}

fn cache_key(raw: &str, hash: &str) -> [u8; 32] {
    let mut sha = Sha256::new();
    sha.update(hash.as_bytes());
    sha.update([0u8]);
    sha.update(raw.as_bytes());
    sha.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hashes_verify_and_spring_hashes_are_read() {
        let p = Passwords::new(4);
        let hash = p.hash("Sturdy-Passw0rd").await.unwrap();
        assert!(hash.starts_with("$2a$04$"));
        assert!(p.verify("Sturdy-Passw0rd", &hash).await);
        assert!(!p.verify("wrong", &hash).await);
        assert!(p.verify("Sturdy-Passw0rd", &format!("{{bcrypt}}{hash}")).await);
        assert!(!p.verify("anything", "!").await);
        // A hash produced by Spring's BCryptPasswordEncoder (2a, cost 4) for "password".
        let spring = bcrypt::hash_with_result("password", 4).unwrap().format_for_version(bcrypt::Version::TwoA);
        assert!(p.verify("password", &spring).await);
    }

    #[tokio::test]
    async fn console_cache_remembers_only_successes() {
        let p = Passwords::new(4);
        let hash = p.hash("Sturdy-Passw0rd").await.unwrap();
        assert!(!p.verify_console("nope", &hash).await);
        assert_eq!(p.verified.lock().unwrap().len(), 0);
        assert!(p.verify_console("Sturdy-Passw0rd", &hash).await);
        assert_eq!(p.verified.lock().unwrap().len(), 1);
        // A different hash for the same value is a different key.
        let other = p.hash("Sturdy-Passw0rd").await.unwrap();
        assert!(p.verify_console("Sturdy-Passw0rd", &other).await);
        assert_eq!(p.verified.lock().unwrap().len(), 2);
        p.clear_console_cache();
        assert_eq!(p.verified.lock().unwrap().len(), 0);
    }
}
