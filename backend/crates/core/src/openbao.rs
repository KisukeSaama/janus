//! Minimal OpenBao KV v2 client (`openbao/*`), the pending-deletion queue and both workers.
//!
//! The client does not share the gateway's HTTP client: OpenBao lives on the internal network,
//! which the gateway client refuses. No redirects, 5 s to connect, 10 s per response, 256 KiB.
//!
//! [`OpenBaoClient::read_cached`] (the gateway's read) keeps what it read in memory for
//! `JANUS_SECRET_CACHE_TTL_SECONDS` (60; 0 turns it off), at most [`SECRET_CACHE_ENTRIES`] paths,
//! in a buffer wiped when the entry goes. Every write or delete through this client forgets the
//! path, and [`OpenBaoClient::forget_secrets`] (called on credential and API changes) forgets all
//! of them; a value changed in OpenBao behind Janus's back is seen within the TTL.
//!
//! ```ignore
//! state.openbao.write(&path, &secret).await?;          // OpenBaoError → 503 secret_store_unavailable
//! let secret = state.openbao.read(&path).await?;
//! // Deleting a record that referenced a secret, inside its transaction:
//! let pending = state.secret_deletions.enqueue(&mut tx, &[path]).await?;
//! tx.commit().await?;
//! state.secret_deletions.destroy_after_commit(pending);
//! ```

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use chrono::Utc;
use futures::StreamExt;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::config::OpenBaoConfig;
use crate::error::ApiError;

const MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// The most secret paths held in memory at once; the least recently read goes first.
pub const SECRET_CACHE_ENTRIES: usize = 4096;

/// Why the vault could not be used.
#[derive(Debug, thiserror::Error)]
pub enum OpenBaoError {
    /// Unreachable, unconfigured, or refusing the token (`SecretStoreUnavailableException`). The
    /// message is for the log only.
    #[error("{0}")]
    Unavailable(String),
    /// The path is not one Janus derives (`IllegalArgumentException("Invalid secret path")`).
    #[error("Invalid secret path")]
    InvalidPath,
    /// The read succeeded and holds no usable value (`IllegalStateException`).
    #[error("Credential secret is missing in OpenBao")]
    Missing,
}

impl From<OpenBaoError> for ApiError {
    fn from(err: OpenBaoError) -> Self {
        match err {
            OpenBaoError::Unavailable(_) => ApiError::secret_store_unavailable(err),
            OpenBaoError::InvalidPath => ApiError::bad_request("Invalid secret path"),
            OpenBaoError::Missing => ApiError::internal(err),
        }
    }
}

#[derive(Clone)]
pub struct OpenBaoClient {
    http: reqwest::Client,
    address: String,
    token: String,
    mount: String,
    /// Shared by every clone; `None` when the TTL is zero.
    cache: Option<Arc<SecretCache>>,
}

/// A secret's value, wiped from memory when dropped. Deliberately neither `Debug` nor `Display`.
struct SecretValue(Zeroizing<String>);

struct Cached {
    value: SecretValue,
    read_at: Instant,
}

/// What [`OpenBaoClient::read_cached`] has read recently. `generation` moves on every
/// invalidation, so a read that was in flight when a path was rewritten does not put the old value
/// back.
struct SecretCache {
    ttl: Duration,
    entries: Mutex<lru::LruCache<String, Cached>>,
    generation: AtomicU64,
}

impl SecretCache {
    fn get(&self, path: &str) -> Option<String> {
        let mut entries = self.entries.lock().unwrap();
        match entries.get(path) {
            Some(cached) if cached.read_at.elapsed() < self.ttl => Some(cached.value.0.as_str().to_owned()),
            Some(_) => {
                entries.pop(path);
                None
            }
            None => None,
        }
    }

    fn put(&self, path: &str, value: &str, generation: u64) {
        let mut entries = self.entries.lock().unwrap();
        // Checked under the lock that invalidation also takes, so nothing slips in between.
        if self.generation.load(Ordering::Acquire) == generation {
            let cached = Cached { value: SecretValue(Zeroizing::new(value.to_owned())), read_at: Instant::now() };
            entries.put(path.to_owned(), cached);
        }
    }

    fn forget(&self, path: &str) {
        let mut entries = self.entries.lock().unwrap();
        self.generation.fetch_add(1, Ordering::AcqRel);
        entries.pop(path);
    }

    fn clear(&self) {
        let mut entries = self.entries.lock().unwrap();
        self.generation.fetch_add(1, Ordering::AcqRel);
        entries.clear();
    }
}

impl OpenBaoClient {
    pub fn new(config: &OpenBaoConfig) -> anyhow::Result<Self> {
        warn_if_in_clear(&config.address);
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()?;
        let cache = (!config.secret_cache_ttl.is_zero()).then(|| {
            Arc::new(SecretCache {
                ttl: config.secret_cache_ttl,
                entries: Mutex::new(lru::LruCache::new(NonZeroUsize::new(SECRET_CACHE_ENTRIES).expect("non-zero"))),
                generation: AtomicU64::new(0),
            })
        });
        Ok(Self {
            http,
            address: config.address.trim_end_matches('/').to_string(),
            token: config.token.clone(),
            mount: config.kv_mount.clone(),
            cache,
        })
    }

    /// `POST /v1/{mount}/data/{path}` with `{"data":{"value":…}}`. The path is forgotten by the
    /// cache whatever the outcome: a write that failed may still have landed.
    pub async fn write(&self, path: &str, value: &str) -> Result<(), OpenBaoError> {
        self.require_configured()?;
        let url = format!("{}/v1/{}/data/{}", self.address, self.mount, safe(path)?);
        let request = self.http.post(url).json(&serde_json::json!({"data": {"value": value}}));
        let result = self.exchange(request, "store the secret").await;
        self.forget_secret(path);
        result
    }

    /// [`read`](Self::read), answered from memory when the same path was read within the TTL.
    /// Only successful reads are kept.
    pub async fn read_cached(&self, path: &str) -> Result<String, OpenBaoError> {
        let Some(cache) = &self.cache else { return self.read(path).await };
        if let Some(value) = cache.get(path) {
            return Ok(value);
        }
        let generation = cache.generation.load(Ordering::Acquire);
        let value = self.read(path).await?;
        cache.put(path, &value, generation);
        Ok(value)
    }

    /// Drops one path from the cache.
    pub fn forget_secret(&self, path: &str) {
        if let Some(cache) = &self.cache {
            cache.forget(path);
        }
    }

    /// Drops every cached secret (a credential or an API changed).
    pub fn forget_secrets(&self) {
        if let Some(cache) = &self.cache {
            cache.clear();
        }
    }

    /// The `value` stored at `path`.
    pub async fn read(&self, path: &str) -> Result<String, OpenBaoError> {
        self.require_configured()?;
        let url = format!("{}/v1/{}/data/{}", self.address, self.mount, safe(path)?);
        let response = self
            .authorised(self.http.get(url))
            .send()
            .await
            .map_err(|_| OpenBaoError::Unavailable("OpenBao is unreachable".into()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(OpenBaoError::Unavailable(format!(
                "OpenBao rejected the credential read with status {}",
                status.as_u16()
            )));
        }
        let body = read_limited(response).await?;
        let json: serde_json::Value = serde_json::from_slice(&body).map_err(|_| OpenBaoError::Missing)?;
        match json.pointer("/data/data/value").and_then(|v| v.as_str()) {
            Some(secret) if !secret.trim().is_empty() => Ok(secret.to_string()),
            _ => Err(OpenBaoError::Missing),
        }
    }

    /// `DELETE /v1/{mount}/metadata/{path}`: every version, destroyed.
    pub async fn delete(&self, path: &str) -> Result<(), OpenBaoError> {
        self.require_configured()?;
        let url = format!("{}/v1/{}/metadata/{}", self.address, self.mount, safe(path)?);
        let result = self.exchange(self.http.delete(url), "delete the secret").await;
        self.forget_secret(path);
        result
    }

    /// `POST /v1/auth/token/renew-self`.
    pub async fn renew_token(&self) -> Result<(), OpenBaoError> {
        self.require_configured()?;
        let url = format!("{}/v1/auth/token/renew-self", self.address);
        self.exchange(self.http.post(url), "renew its token").await
    }

    fn authorised(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        request.header("X-Vault-Token", &self.token).header("X-Vault-Request", "true")
    }

    async fn exchange(&self, request: reqwest::RequestBuilder, operation: &str) -> Result<(), OpenBaoError> {
        let response = self
            .authorised(request)
            .send()
            .await
            .map_err(|_| OpenBaoError::Unavailable("OpenBao is unreachable".into()))?;
        let status = response.status();
        if !status.is_success() {
            // The body can echo request content, so only the status is surfaced.
            return Err(OpenBaoError::Unavailable(format!(
                "OpenBao refused to {operation} (status {})",
                status.as_u16()
            )));
        }
        Ok(())
    }

    fn require_configured(&self) -> Result<(), OpenBaoError> {
        if self.token.trim().is_empty() {
            return Err(OpenBaoError::Unavailable("OpenBao token is not configured".into()));
        }
        Ok(())
    }
}

async fn read_limited(response: reqwest::Response) -> Result<Vec<u8>, OpenBaoError> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| OpenBaoError::Unavailable("OpenBao is unreachable".into()))?;
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(OpenBaoError::Unavailable("OpenBao response exceeded 256 KiB".into()));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// `[a-zA-Z0-9/_-]+`, no `..`, no `//`.
fn safe(path: &str) -> Result<&str, OpenBaoError> {
    let ok = !path.is_empty()
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-'))
        && !path.contains("..")
        && !path.contains("//");
    if ok { Ok(path) } else { Err(OpenBaoError::InvalidPath) }
}

fn warn_if_in_clear(address: &str) {
    let lower = address.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("http://") else { return };
    let host = rest.split([':', '/']).next().unwrap_or("");
    if rest.starts_with("[::1]") || host == "localhost" || host == "127.0.0.1" {
        return;
    }
    tracing::warn!(
        "janus.openbao.address is {address}, so the vault token and every secret read travel in clear. \
         Terminate TLS at OpenBao before it stops sharing a host with this process"
    );
}

/// Values no database record references any more, kept in `pending_secret_deletions` until
/// OpenBao has destroyed them (`SecretDeletionQueue` + `SecretDeletionWorker`).
pub struct SecretDeletionQueue {
    db: PgPool,
    openbao: OpenBaoClient,
}

/// Rows written inside a caller's transaction, to destroy once it has committed.
#[derive(Debug, Default)]
#[must_use = "pass it to destroy_after_commit once the transaction has committed"]
pub struct PendingDeletions(Vec<(Uuid, String)>);

impl SecretDeletionQueue {
    pub fn new(db: PgPool, openbao: OpenBaoClient) -> Self {
        Self { db, openbao }
    }

    /// Records the paths inside the caller's transaction, so the request to destroy them is as
    /// durable as the deletion that orphaned them.
    pub async fn enqueue(&self, tx: &mut PgConnection, paths: &[String]) -> Result<PendingDeletions, sqlx::Error> {
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = Vec::new();
        for path in paths.iter().filter(|p| seen.insert(p.as_str())) {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO pending_secret_deletions (id, secret_path, created_at) VALUES ($1, $2, $3)")
                .bind(id)
                .bind(path)
                .bind(Utc::now())
                .execute(&mut *tx)
                .await?;
            pending.push((id, path.clone()));
        }
        Ok(PendingDeletions(pending))
    }

    /// Destroys what [`enqueue`](Self::enqueue) recorded, in the background. Call after commit.
    /// The paths leave the secret cache at once, before the vault is reached.
    pub fn destroy_after_commit(self: &Arc<Self>, pending: PendingDeletions) {
        if pending.0.is_empty() {
            return;
        }
        for (_, path) in &pending.0 {
            self.openbao.forget_secret(path);
        }
        let queue = self.clone();
        tokio::spawn(async move { queue.destroy(pending.0).await });
    }

    /// Outside any transaction (maintenance code): records, then destroys at once.
    pub async fn enqueue_now(&self, paths: &[String]) -> Result<(), sqlx::Error> {
        let mut conn = self.db.acquire().await?;
        let pending = self.enqueue(&mut conn, paths).await?;
        drop(conn);
        self.destroy(pending.0).await;
        Ok(())
    }

    /// The scheduled pass: the 100 oldest queued deletions.
    pub async fn retry_pending(&self) -> Result<(), sqlx::Error> {
        let rows: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT id, secret_path FROM pending_secret_deletions ORDER BY created_at ASC LIMIT 100")
                .fetch_all(&self.db)
                .await?;
        self.destroy(rows).await;
        Ok(())
    }

    async fn destroy(&self, pending: Vec<(Uuid, String)>) {
        for (id, path) in pending {
            let result = match self.openbao.delete(&path).await {
                Ok(()) => sqlx::query("DELETE FROM pending_secret_deletions WHERE id = $1")
                    .bind(id)
                    .execute(&self.db)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            if let Err(err) = result {
                tracing::error!("Failed to destroy queued OpenBao secret {id}; it will be retried: {err}");
            }
        }
    }
}

/// `TokenRenewalWorker.renew`: logged at ERROR every pass that fails.
pub async fn renew_token(openbao: &OpenBaoClient) {
    if let Err(err) = openbao.renew_token().await {
        tracing::error!("Could not renew the OpenBao token: {err}");
    }
}

/// The status a vault outage is answered with.
pub const UNAVAILABLE_STATUS: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_checked_like_java() {
        assert!(safe("janus/credentials/abc-1_2").is_ok());
        assert!(safe("janus/../x").is_err());
        assert!(safe("janus//x").is_err());
        assert!(safe("janus/x?y").is_err());
        assert!(safe("").is_err());
    }

    #[tokio::test]
    async fn an_unconfigured_vault_is_unavailable() {
        let client = OpenBaoClient::new(&OpenBaoConfig {
            address: "http://localhost:8200".into(),
            token: String::new(),
            kv_mount: "secret".into(),
            secret_deletion_retry: Duration::from_secs(60),
            token_renewal_initial_delay: Duration::from_secs(30),
            token_renewal_interval: Duration::from_secs(60),
            secret_cache_ttl: Duration::from_secs(60),
        })
        .unwrap();
        let err = client.read("janus/x").await.unwrap_err();
        assert!(matches!(err, OpenBaoError::Unavailable(_)));
        assert_eq!(ApiError::from(err).code(), Some(crate::error::ErrorCode::SecretStoreUnavailable));
    }
}

/// Every path a credential may hold values under, from its base `secret_path`: the value itself,
/// the OAuth client of an account connection when it has one of its own (`/connection`), and the
/// connected account's refresh token (`/refresh`).
///
/// Removing a credential, or the API it belongs to, queues all three. KV v2 paths are independent
/// keys rather than a tree, so destroying the base leaves the other two behind; and a metadata
/// delete of a path that never held anything succeeds, so queuing one that was never written is
/// harmless. Java queued the base alone, which left a connection's client secret and the person's
/// refresh token in the vault after the record that named them was gone.
pub fn credential_secret_paths(base: &str) -> [String; 3] {
    [base.to_string(), format!("{base}/connection"), format!("{base}/refresh")]
}

#[cfg(test)]
mod credential_paths_tests {
    use super::credential_secret_paths;

    #[test]
    fn a_credential_owns_its_value_its_connection_client_and_its_refresh_token() {
        assert_eq!(
            credential_secret_paths("janus/api/123"),
            ["janus/api/123", "janus/api/123/connection", "janus/api/123/refresh"].map(String::from)
        );
    }
}
