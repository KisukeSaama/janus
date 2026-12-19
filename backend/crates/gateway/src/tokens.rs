//! Tokens obtained for a credential (`UpstreamTokenCache.java`, `UpstreamTokenProvider.java`): a
//! client-credentials exchange for the application, a refresh-token exchange for a connected
//! account. Held until close to their expiry; a refusal is remembered briefly so a broken
//! credential does not hammer its token endpoint; concurrent misses share one exchange.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use lru::LruCache;
use serde_json::Value;
use uuid::Uuid;

use crate::failure::Failure;
use crate::model::{Credential, Identity, TokenClientAuth, form_encode};
use crate::secrets::SecretStore;

pub const SAFETY_MARGIN_SECONDS: u64 = 60;
pub const ASSUMED_LIFETIME_SECONDS: u64 = 300;
pub const FAILURE_COOLDOWN_SECONDS: u64 = 30;
const MAX_ENTRIES: usize = 5_000;

#[derive(Debug, Clone)]
struct Entry {
    token: Option<String>,
    failure_status: u16,
    usable_until: Instant,
}

pub struct UpstreamTokenCache {
    entries: Mutex<LruCache<(Uuid, Identity), Entry>>,
}

impl Default for UpstreamTokenCache {
    fn default() -> Self {
        Self { entries: Mutex::new(LruCache::new(std::num::NonZeroUsize::new(MAX_ENTRIES).unwrap())) }
    }
}

pub fn usable_seconds(expires_in: Option<u64>) -> u64 {
    expires_in.unwrap_or(ASSUMED_LIFETIME_SECONDS).saturating_sub(SAFETY_MARGIN_SECONDS).max(1)
}

impl UpstreamTokenCache {
    fn live(&self, key: (Uuid, Identity)) -> Option<Entry> {
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.get(&key)?.clone();
        if Instant::now() >= entry.usable_until {
            entries.pop(&key);
            return None;
        }
        Some(entry)
    }

    pub fn lookup(&self, credential_id: Uuid, identity: Identity) -> Option<String> {
        self.live((credential_id, identity)).and_then(|e| e.token)
    }

    pub fn recent_failure(&self, credential_id: Uuid, identity: Identity) -> Option<u16> {
        self.live((credential_id, identity)).filter(|e| e.token.is_none()).map(|e| e.failure_status)
    }

    pub fn store(&self, credential_id: Uuid, identity: Identity, token: &str, expires_in: Option<u64>) {
        let usable = Duration::from_secs(usable_seconds(expires_in));
        self.entries.lock().unwrap().put(
            (credential_id, identity),
            Entry { token: Some(token.to_string()), failure_status: 0, usable_until: Instant::now() + usable },
        );
    }

    pub fn store_failure(&self, credential_id: Uuid, identity: Identity, status: u16) {
        self.entries.lock().unwrap().put(
            (credential_id, identity),
            Entry {
                token: None,
                failure_status: status,
                usable_until: Instant::now() + Duration::from_secs(FAILURE_COOLDOWN_SECONDS),
            },
        );
    }

    pub fn invalidate(&self, credential_id: Uuid) {
        let mut entries = self.entries.lock().unwrap();
        for identity in Identity::ALL {
            entries.pop(&(credential_id, identity));
        }
    }

    pub fn invalidate_identity(&self, credential_id: Uuid, identity: Identity) {
        self.entries.lock().unwrap().pop(&(credential_id, identity));
    }

    pub fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }
}

type Pending = Shared<BoxFuture<'static, Result<String, Failure>>>;

pub struct UpstreamTokenProvider {
    client: reqwest::Client,
    pub cache: Arc<UpstreamTokenCache>,
    secrets: Arc<dyn SecretStore>,
    in_flight: DashMap<(Uuid, Identity), Pending>,
    timeout: Duration,
}

fn exchange_failed(message: impl Into<String>) -> Failure {
    Failure::TokenExchange(message.into())
}

impl UpstreamTokenProvider {
    pub fn new(
        client: reqwest::Client,
        cache: Arc<UpstreamTokenCache>,
        secrets: Arc<dyn SecretStore>,
        timeout: Duration,
    ) -> Self {
        Self { client, cache, secrets, in_flight: DashMap::new(), timeout }
    }

    /// The token to present for `credential` as `identity`, exchanging `stored_secret` for one when
    /// none is held. Fails closed: no token, no request.
    pub async fn token_for(
        self: &Arc<Self>,
        credential: &Credential,
        identity: Identity,
        stored_secret: Option<&str>,
    ) -> Result<String, Failure> {
        if let Some(held) = self.cache.lookup(credential.id, identity) {
            return Ok(held);
        }
        if identity == Identity::Account && credential.awaiting_authorization() {
            return Err(exchange_failed("This connection has not been authorised yet"));
        }
        if let Some(status) = self.cache.recent_failure(credential.id, identity) {
            return Err(exchange_failed(format!(
                "The token endpoint refused these credentials moments ago (status {status})"
            )));
        }
        let key = (credential.id, identity);
        let pending = {
            let entry = self.in_flight.entry(key);
            match entry {
                dashmap::mapref::entry::Entry::Occupied(leader) => leader.get().clone(),
                dashmap::mapref::entry::Entry::Vacant(slot) => {
                    let me = self.clone();
                    let credential = credential.clone();
                    let secret = stored_secret.map(str::to_string);
                    let future: BoxFuture<'static, Result<String, Failure>> = Box::pin(async move {
                        let result = me.exchange(&credential, identity, secret.as_deref()).await;
                        me.in_flight.remove(&(credential.id, identity));
                        result
                    });
                    let shared = future.shared();
                    slot.insert(shared.clone());
                    shared
                }
            }
        };
        match tokio::time::timeout(self.timeout + Duration::from_secs(5), pending).await {
            Ok(result) => result,
            Err(_) => {
                self.in_flight.remove(&key);
                Err(exchange_failed("The token endpoint did not answer in time"))
            }
        }
    }

    pub fn invalidate(&self, credential_id: Uuid, identity: Identity) {
        self.cache.invalidate_identity(credential_id, identity);
    }

    async fn exchange(
        &self,
        credential: &Credential,
        identity: Identity,
        stored_secret: Option<&str>,
    ) -> Result<String, Failure> {
        let (client_id, client_secret) = stored_secret
            .and_then(|s| s.split_once(':'))
            .ok_or_else(|| exchange_failed("The stored secret is not in the form client_id:client_secret"))?;
        let mut form: Vec<(&str, String)> = Vec::new();
        let (token_url, client_auth) = if identity == Identity::Account {
            if !credential.offers_connection() {
                return Err(Failure::internal(anyhow::anyhow!("This destination offers no account connection")));
            }
            let refresh = self
                .secrets
                .read(&credential.refresh_token_path())
                .await
                .map_err(|_| exchange_failed("This connection needs to be authorised again"))?;
            form.push(("grant_type", "refresh_token".into()));
            form.push(("refresh_token", refresh));
            (credential.connection_token_url.clone().unwrap_or_default(), credential.connection_client_auth())
        } else {
            if !credential.auth_type.exchanged() {
                return Err(Failure::internal(anyhow::anyhow!(
                    "{} does not exchange anything for a token",
                    credential.auth_type
                )));
            }
            form.push(("grant_type", "client_credentials".into()));
            if let Some(scopes) = &credential.token_scopes {
                form.push(("scope", scopes.clone()));
            }
            (credential.token_url.clone().unwrap_or_default(), credential.token_client_auth())
        };
        if client_auth == TokenClientAuth::Post {
            form.push(("client_id", client_id.to_string()));
            form.push(("client_secret", client_secret.to_string()));
        }
        let body =
            form.iter().map(|(n, v)| format!("{}={}", form_encode(n), form_encode(v))).collect::<Vec<_>>().join("&");
        let mut request = self
            .client
            .post(&token_url)
            .timeout(self.timeout)
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(reqwest::header::ACCEPT, "application/json")
            .body(body);
        if client_auth != TokenClientAuth::Post {
            request = request.header(
                reqwest::header::AUTHORIZATION,
                format!("Basic {}", TokenClientAuth::basic_credentials(client_id, client_secret)),
            );
        }
        let response = match request.send().await {
            Ok(r) => r,
            Err(_) => {
                tracing::warn!(credential = %credential.id, "Could not reach the token endpoint");
                return Err(exchange_failed("The token endpoint could not be reached"));
            }
        };
        let status = response.status();
        if !status.is_success() {
            return Err(self.refuse(credential, identity, status.as_u16()));
        }
        let body = match tokio::time::timeout(self.timeout, response.bytes()).await {
            Ok(Ok(b)) => b,
            _ => return Err(exchange_failed("The token endpoint could not be reached")),
        };
        self.read(credential, identity, &body).await
    }

    fn refuse(&self, credential: &Credential, identity: Identity, status: u16) -> Failure {
        self.cache.store_failure(credential.id, identity, status);
        tracing::warn!(credential = %credential.id, status, "The token endpoint refused a credential");
        exchange_failed(format!("The token endpoint refused these credentials (status {status})"))
    }

    async fn read(&self, credential: &Credential, identity: Identity, body: &[u8]) -> Result<String, Failure> {
        let Some(json) = crate::util::read_json(body) else { return Err(self.refuse(credential, identity, 200)) };
        let Some(token) = json.get("access_token").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) else {
            return Err(self.refuse(credential, identity, 200));
        };
        if identity == Identity::Account
            && let Some(rotated) = json.get("refresh_token").and_then(Value::as_str).filter(|t| !t.trim().is_empty())
            && self.secrets.write(&credential.refresh_token_path(), rotated).await.is_err()
        {
            tracing::error!(credential = %credential.id, "Could not store the rotated refresh token");
        }
        let expires = json.get("expires_in").and_then(|e| e.as_u64().or_else(|| e.as_f64().map(|f| f.max(0.0) as u64)));
        self.cache.store(credential.id, identity, token, expires);
        Ok(token.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AuthType, Provider};
    use crate::secrets::MemorySecrets;
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone, Default)]
    #[allow(clippy::type_complexity)]
    struct Seen {
        requests: Arc<Mutex<Vec<(HeaderMap, String)>>>,
        answers: Arc<Mutex<Vec<(StatusCode, &'static str, String)>>>,
        count: Arc<AtomicUsize>,
    }

    async fn server(seen: Seen) -> String {
        let app = Router::new().route(
            "/oauth/token",
            post(move |headers: HeaderMap, body: String| {
                let seen = seen.clone();
                async move {
                    seen.count.fetch_add(1, Ordering::SeqCst);
                    seen.requests.lock().unwrap().push((headers, body));
                    let answer = {
                        let mut answers = seen.answers.lock().unwrap();
                        if answers.is_empty() { None } else { Some(answers.remove(0)) }
                    };
                    let (status, content_type, body) =
                        answer.unwrap_or((StatusCode::OK, "application/json", "{\"access_token\":\"token-1\"}".into()));
                    (status, [(axum::http::header::CONTENT_TYPE, content_type)], body)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}/oauth/token")
    }

    fn credential(url: &str, auth: TokenClientAuth) -> Credential {
        let provider = Provider::new("spotify", "https://api.spotify.com");
        let mut c = Credential::new(&provider, AuthType::Oauth2ClientCredentials);
        c.token_url = Some(url.to_string());
        c.token_client_auth = Some(auth);
        c
    }

    fn provider() -> Arc<UpstreamTokenProvider> {
        Arc::new(UpstreamTokenProvider::new(
            reqwest::Client::new(),
            Arc::new(UpstreamTokenCache::default()),
            Arc::new(MemorySecrets::default()),
            Duration::from_secs(5),
        ))
    }

    fn answer(seen: &Seen, status: StatusCode, content_type: &'static str, body: &str) {
        seen.answers.lock().unwrap().push((status, content_type, body.to_string()));
    }

    const PAIR: Option<&str> = Some("client-id:client-secret");

    #[tokio::test]
    async fn exchanges_the_pair_and_reuses_the_token() {
        let seen = Seen::default();
        let url = server(seen.clone()).await;
        answer(&seen, StatusCode::OK, "application/json", "{\"access_token\":\"token-1\",\"expires_in\":3600}");
        let tokens = provider();
        let c = credential(&url, TokenClientAuth::Basic);
        assert_eq!(tokens.token_for(&c, Identity::App, PAIR).await.unwrap(), "token-1");
        assert_eq!(tokens.token_for(&c, Identity::App, PAIR).await.unwrap(), "token-1");
        assert_eq!(seen.count.load(Ordering::SeqCst), 1);
        let (headers, body) = seen.requests.lock().unwrap()[0].clone();
        use base64::Engine;
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("client-id:client-secret"));
        assert_eq!(headers["authorization"], basic.as_str());
        assert_eq!(headers["content-type"], "application/x-www-form-urlencoded");
        assert!(headers["accept"].to_str().unwrap().contains("application/json"));
        assert_eq!(body, "grant_type=client_credentials");
    }

    #[tokio::test]
    async fn sends_the_pair_in_the_body_when_asked() {
        let seen = Seen::default();
        let url = server(seen.clone()).await;
        let tokens = provider();
        tokens.token_for(&credential(&url, TokenClientAuth::Post), Identity::App, PAIR).await.unwrap();
        let (headers, body) = seen.requests.lock().unwrap()[0].clone();
        assert!(!headers.contains_key("authorization"));
        assert!(body.contains("client_id=client-id&client_secret=client-secret"));
        let c = credential(&url, TokenClientAuth::Basic);
        tokens.token_for(&c, Identity::App, PAIR).await.unwrap();
        assert_eq!(tokens.cache.lookup(c.id, Identity::App).as_deref(), Some("token-1"));
        assert_eq!(usable_seconds(None), ASSUMED_LIFETIME_SECONDS - SAFETY_MARGIN_SECONDS);
    }

    #[tokio::test]
    async fn reports_refusals_without_their_body_and_does_not_repeat_them() {
        let seen = Seen::default();
        let url = server(seen.clone()).await;
        answer(
            &seen,
            StatusCode::UNAUTHORIZED,
            "application/json",
            "{\"error\":\"invalid_client\",\"description\":\"client-secret is wrong\"}",
        );
        let tokens = provider();
        let c = credential(&url, TokenClientAuth::Basic);
        let Failure::TokenExchange(message) = tokens.token_for(&c, Identity::App, PAIR).await.unwrap_err() else {
            panic!()
        };
        assert!(message.contains("status 401") && !message.contains("client-secret"));
        let Failure::TokenExchange(again) = tokens.token_for(&c, Identity::App, PAIR).await.unwrap_err() else {
            panic!()
        };
        assert!(again.contains("moments ago"));
        assert_eq!(seen.count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn refuses_what_is_not_a_token() {
        let seen = Seen::default();
        let url = server(seen.clone()).await;
        let tokens = provider();
        let Failure::TokenExchange(m) = tokens
            .token_for(&credential(&url, TokenClientAuth::Basic), Identity::App, Some("just-a-key"))
            .await
            .unwrap_err()
        else {
            panic!()
        };
        assert!(m.contains("client_id:client_secret"));
        assert_eq!(seen.count.load(Ordering::SeqCst), 0);
        answer(&seen, StatusCode::OK, "application/json", "{\"token_type\":\"Bearer\"}");
        assert!(tokens.token_for(&credential(&url, TokenClientAuth::Basic), Identity::App, PAIR).await.is_err());
        answer(&seen, StatusCode::OK, "text/html", "<html>login page</html>");
        assert!(tokens.token_for(&credential(&url, TokenClientAuth::Basic), Identity::App, PAIR).await.is_err());
    }

    #[tokio::test]
    async fn reports_an_unreachable_endpoint_without_the_transport_detail() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let tokens = provider();
        let c = credential(&format!("http://{address}/oauth/token"), TokenClientAuth::Basic);
        let Failure::TokenExchange(m) = tokens.token_for(&c, Identity::App, PAIR).await.unwrap_err() else { panic!() };
        assert_eq!(m, "The token endpoint could not be reached");
    }

    #[tokio::test]
    async fn concurrent_misses_share_one_exchange() {
        let seen = Seen::default();
        let url = server(seen.clone()).await;
        let tokens = provider();
        let c = credential(&url, TokenClientAuth::Basic);
        let (a, b, d) = tokio::join!(
            tokens.token_for(&c, Identity::App, PAIR),
            tokens.token_for(&c, Identity::App, PAIR),
            tokens.token_for(&c, Identity::App, PAIR)
        );
        assert!(a.is_ok() && b.is_ok() && d.is_ok());
        assert_eq!(seen.count.load(Ordering::SeqCst), 1);
    }

    // --- UpstreamTokenCacheTest ---

    #[test]
    fn the_cache_holds_tokens_and_failures_per_identity() {
        let cache = UpstreamTokenCache::default();
        let id = Uuid::new_v4();
        assert_eq!(cache.lookup(id, Identity::App), None);
        cache.store(id, Identity::App, "t", Some(3600));
        assert_eq!(cache.lookup(id, Identity::App).as_deref(), Some("t"));
        assert_eq!(cache.lookup(id, Identity::Account), None);
        cache.store_failure(id, Identity::Account, 400);
        assert_eq!(cache.recent_failure(id, Identity::Account), Some(400));
        assert_eq!(cache.lookup(id, Identity::Account), None);
        assert_eq!(cache.recent_failure(id, Identity::App), None);
        cache.invalidate_identity(id, Identity::App);
        assert_eq!(cache.lookup(id, Identity::App), None);
        cache.store(id, Identity::App, "t", None);
        cache.invalidate(id);
        assert_eq!(cache.lookup(id, Identity::App), None);
        assert_eq!(cache.recent_failure(id, Identity::Account), None);
        assert_eq!(usable_seconds(Some(30)), 1);
        assert_eq!(usable_seconds(Some(3600)), 3540);
    }
}
