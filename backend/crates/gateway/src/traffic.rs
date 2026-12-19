//! The policy wrapped around every proxied call (`GatewayTrafficService.java`): the application's
//! allowance, the shared cache with coalescing, revalidation and stale-if-error, the provider's
//! allowance and cooldowns, retries of idempotent calls, the identity a call speaks with, and the
//! body transforms.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use base64::Engine;
use bytes::Bytes;
use dashmap::DashMap;
use futures::StreamExt;
use futures::stream::BoxStream;
use janus_core::config::GatewayConfig;
use janus_core::error::ErrorCode;
use janus_core::http::rate_limit::{Decision, RateLimiter};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use rand::Rng;
use tokio::sync::watch;
use url::Url;
use uuid::Uuid;

use crate::cache_policy::{self, Storability};
use crate::cooldown::{IdentityMemory, UpstreamCooldown};
use crate::failure::{Failure, Transport};
use crate::graphql::{self, GraphQlCall, Inspector, PersistedQueries};
use crate::headers::{
    self as policy, ATTEMPTS_HEADER, CACHE_HEADER, CORRELATION_REQUEST_HEADER, GRAPHQL_ERRORS_HEADER, IDENTITY_HEADER,
    LIMIT_HEADER, REMAINING_HEADER, RESET_HEADER, TRANSFORM_HEADER,
};
use crate::metrics::GatewayMetrics;
use crate::model::{AuthType, Credential, Grant, Identity, Provider};
use crate::outbound::{self, Outbound};
use crate::path::{GatewayPath, route_template};
use crate::redact;
use crate::registry::{AuthorizationCache, Registry};
use crate::response_cache::{self, CacheStatus, Entry, ResponseCache};
use crate::secrets::SecretStore;
use crate::signing;
use crate::streams::GraphQlStreams;
use crate::tokens::{UpstreamTokenCache, UpstreamTokenProvider};
use crate::transform::JsonNormalizer;
use crate::transform::array_paths::ArrayPaths;

const TRANSIENT: [u16; 4] = [429, 502, 503, 504];

/// What `UriUtils.encode` leaves alone: the unreserved characters.
const QUERY_VALUE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

/// One call through the gateway, admitted and ready to send (`GatewayExchange.java`).
#[derive(Debug, Clone)]
pub struct Exchange {
    pub provider: Arc<Provider>,
    pub grant: Arc<Grant>,
    pub application_id: Uuid,
    pub method: Method,
    pub route: GatewayPath,
    /// The caller's headers the gateway forwards.
    pub headers: HeaderMap,
    pub body: Bytes,
    pub correlation_id: String,
    pub pinned: Option<Identity>,
    pub graphql: Option<GraphQlCall>,
}

impl Exchange {
    fn safe(&self) -> bool {
        self.method == Method::GET || self.method == Method::HEAD
    }

    pub fn reads(&self) -> bool {
        self.graphql.as_ref().map_or_else(|| self.safe(), GraphQlCall::reads_only)
    }

    pub fn idempotent(&self) -> bool {
        self.graphql.as_ref().map_or_else(
            || self.safe() || self.method == Method::PUT || self.method == Method::DELETE,
            GraphQlCall::reads_only,
        )
    }

    pub fn writes(&self) -> bool {
        self.graphql.as_ref().map_or_else(|| !self.safe(), GraphQlCall::writes)
    }

    pub fn operation_shape(&self) -> Option<String> {
        self.graphql.as_ref().map(GraphQlCall::shape)
    }

    fn credential(&self) -> &Credential {
        &self.grant.credential
    }
}

/// What the caller receives (`GatewayOutcome.java`).
#[derive(Debug, Clone)]
pub struct Outcome {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
    pub cache_status: CacheStatus,
    pub audit_detail: String,
}

#[derive(Debug, Clone)]
struct Delivery {
    status: u16,
    headers: HeaderMap,
    body: Bytes,
    attempts: u32,
    cache_status: CacheStatus,
    age_seconds: Option<i64>,
    fresh_seconds: Option<i64>,
    note: Option<String>,
    identity: Identity,
}

impl Delivery {
    fn with_status(mut self, status: CacheStatus) -> Self {
        self.cache_status = status;
        self
    }

    fn noting(mut self, note: String) -> Self {
        self.note = Some(note);
        self
    }
}

/// A streamed answer, relayed as it arrives.
pub struct StreamedCall {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: BoxStream<'static, Result<Bytes, reqwest::Error>>,
    pub secrets: Vec<String>,
}

/// Where and how to open the upstream half of a GraphQL WebSocket.
#[derive(Debug, Clone)]
pub struct SocketTarget {
    pub url: Url,
    pub headers: HeaderMap,
    pub secrets: Vec<String>,
    pub identity: Identity,
}

struct Presentation {
    secret: Option<String>,
    presented: Option<String>,
    client_id: Option<String>,
}

impl Presentation {
    fn secrets(&self) -> Vec<String> {
        [&self.presented, &self.secret].into_iter().flatten().cloned().collect()
    }
}

struct Upstream {
    status: u16,
    headers: HeaderMap,
    body: Bytes,
}

type Shared = watch::Receiver<Option<Result<Delivery, Failure>>>;

struct Leader {
    id: u64,
    result: Shared,
    request: HeaderMap,
}

/// Removes a leader's entry when its call ends, however it ends.
struct Leading<'a> {
    flights: &'a DashMap<String, Leader>,
    key: String,
    id: u64,
}

impl Drop for Leading<'_> {
    fn drop(&mut self) {
        self.flights.remove_if(&self.key, |_, l| l.id == self.id);
    }
}

/// The policy knobs read once from configuration.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    pub max_attempts: u32,
    pub initial_backoff_millis: u64,
    pub max_backoff_millis: u64,
    pub throttle_max_wait: Duration,
    pub max_cooldown_seconds: i64,
    pub stale_if_error_seconds: i64,
    pub stream_idle_timeout: Duration,
    pub max_stream: Duration,
    pub max_operations_per_socket: u32,
    pub max_request_bytes: u64,
}

/// Everything the gateway holds, in one place (the Spring beans of `io.janus.gateway`).
pub struct Gateway {
    pub registry: Arc<dyn Registry>,
    pub secrets: Arc<dyn SecretStore>,
    pub authorizations: AuthorizationCache,
    pub cache: ResponseCache,
    pub limiter: RateLimiter,
    pub cooldown: UpstreamCooldown,
    pub identities: IdentityMemory,
    pub token_cache: Arc<UpstreamTokenCache>,
    pub tokens: Arc<UpstreamTokenProvider>,
    pub streams: GraphQlStreams,
    pub persisted: Arc<PersistedQueries>,
    pub inspector: Inspector,
    pub normalizer: JsonNormalizer,
    pub metrics: GatewayMetrics,
    pub outbound: Outbound,
    pub settings: Settings,
    flights: DashMap<String, Leader>,
    flight_ids: std::sync::atomic::AtomicU64,
}

fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn set(headers: &mut HeaderMap, name: &str, value: impl AsRef<str>) {
    if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), HeaderValue::from_str(value.as_ref())) {
        headers.insert(name, value);
    }
}

fn rate_limit_headers(decision: &Decision) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if decision.measured() {
        set(&mut headers, LIMIT_HEADER, decision.limit.to_string());
        set(&mut headers, REMAINING_HEADER, decision.remaining.to_string());
        set(&mut headers, RESET_HEADER, decision.reset_seconds().to_string());
    }
    headers
}

fn allowance(value: i32) -> u32 {
    u32::try_from(value).unwrap_or(0)
}

fn left_of_colon(secret: Option<&str>) -> Option<String> {
    let secret = secret?;
    match secret.find(':') {
        Some(i) if i > 0 => Some(secret[..i].to_string()),
        _ => None,
    }
}

fn with_query_parameter(url: &mut Url, parameter: &str, value: &str) {
    let encoded = utf8_percent_encode(value, QUERY_VALUE).to_string();
    signing::append_query(url, parameter, &encoded);
}

fn inject_credential(headers: &mut HeaderMap, kind: AuthType, credential: &Credential, secret: Option<&str>) {
    let secret = secret.unwrap_or("");
    match kind {
        AuthType::Bearer | AuthType::Oauth2ClientCredentials => {
            set(headers, header::AUTHORIZATION.as_str(), format!("Bearer {secret}"));
        }
        AuthType::ApiKeyHeader => {
            if let Some(name) = &credential.header_name {
                set(headers, name, secret);
            }
        }
        AuthType::HmacSignature => {
            if let (Some(name), Some(separator)) = (&credential.header_name, secret.find(':')) {
                set(headers, name, &secret[..separator]);
            }
        }
        AuthType::Basic => {
            let encoded = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
            set(headers, header::AUTHORIZATION.as_str(), format!("Basic {encoded}"));
        }
        AuthType::ApiKeyQuery | AuthType::None => {}
    }
}

fn announce_freshness(headers: &mut HeaderMap, fresh_seconds: Option<i64>) {
    let Some(fresh) = fresh_seconds.filter(|f| *f > 0) else { return };
    if headers.contains_key(header::CACHE_CONTROL) || headers.contains_key(header::EXPIRES) {
        return;
    }
    set(headers, header::CACHE_CONTROL.as_str(), format!("private, max-age={fresh}"));
}

fn keyed_body(exchange: &Exchange) -> Option<&[u8]> {
    (exchange.graphql.is_some() && !exchange.body.is_empty()).then_some(&exchange.body[..])
}

fn same_representation(delivery: &Delivery, leader: &HeaderMap, follower: &HeaderMap) -> bool {
    for name in cache_policy::vary_names(&delivery.headers) {
        if name == "*" {
            return false;
        }
        if response_cache::vary_value(leader, &name) != response_cache::vary_value(follower, &name) {
            return false;
        }
    }
    true
}

fn available(exchange: &Exchange, identity: Identity) -> bool {
    identity != Identity::Account || (exchange.credential().connected() && exchange.grant.scope.admits_account_identity)
}

fn exchanges(credential: &Credential, identity: Identity) -> bool {
    identity == Identity::Account || credential.auth_type.exchanged()
}

fn refused(exchange: &Exchange, delivery: &Delivery) -> bool {
    if delivery.status == 401 || delivery.status == 403 {
        return true;
    }
    delivery.status == 200
        && exchange.graphql.as_ref().is_some_and(GraphQlCall::reads_only)
        && graphql::summarise(&delivery.headers, &delivery.body).refused
}

fn replayable(exchange: &Exchange, status: u16) -> bool {
    status == 401 || exchange.idempotent()
}

fn replay_key(exchange: &Exchange, key: Option<&str>, identity: Identity) -> Option<String> {
    key?;
    Some(cache_policy::key(
        exchange.provider.id,
        exchange.credential().id,
        identity,
        exchange.method.as_str(),
        &exchange.route,
        &exchange.headers,
        keyed_body(exchange),
    ))
}

/// Replaces every value of each header `fresh` names.
fn overlay(target: &mut HeaderMap, fresh: &HeaderMap) {
    for name in fresh.keys() {
        target.remove(name);
        for value in fresh.get_all(name) {
            target.append(name.clone(), value.clone());
        }
    }
}

fn first(headers: &HeaderMap, name: &str) -> Option<String> {
    policy::first(headers, name).map(str::to_string)
}

impl Gateway {
    pub fn new(config: &GatewayConfig, registry: Arc<dyn Registry>, secrets: Arc<dyn SecretStore>) -> Self {
        let outbound = Outbound::new(config);
        let token_cache = Arc::new(UpstreamTokenCache::default());
        let tokens = Arc::new(UpstreamTokenProvider::new(
            outbound.client(false).clone(),
            token_cache.clone(),
            secrets.clone(),
            outbound.response_timeout,
        ));
        let persisted = Arc::new(PersistedQueries::new(config.graphql.persisted_queries));
        let settings = Settings {
            max_attempts: config.retry.max_attempts,
            initial_backoff_millis: config.retry.initial_backoff.as_millis() as u64,
            max_backoff_millis: config.retry.max_backoff.as_millis() as u64,
            throttle_max_wait: config.throttle.max_wait,
            max_cooldown_seconds: config.throttle.max_cooldown.as_secs() as i64,
            stale_if_error_seconds: config.cache.stale_if_error.as_secs() as i64,
            stream_idle_timeout: config.graphql.stream_idle_timeout,
            max_stream: config.graphql.max_stream,
            max_operations_per_socket: config.graphql.max_operations_per_socket,
            max_request_bytes: config.max_request_bytes,
        };
        Self {
            registry,
            secrets,
            authorizations: AuthorizationCache::new(
                config.authorization.enabled,
                config.authorization.ttl,
                config.authorization.max_entries,
            ),
            cache: ResponseCache::new(
                config.cache.enabled,
                config.cache.max_entries,
                config.cache.max_entry_bytes,
                config.cache.max_total_bytes,
            ),
            limiter: RateLimiter::default(),
            cooldown: UpstreamCooldown::default(),
            identities: IdentityMemory::default(),
            token_cache,
            tokens,
            streams: GraphQlStreams::new(config.graphql.max_streams_per_application),
            inspector: Inspector::new(persisted.clone(), config.graphql.max_batch),
            persisted,
            normalizer: JsonNormalizer::new(
                config.transform.enabled,
                usize::try_from(config.transform.max_bytes).unwrap_or(usize::MAX),
            ),
            metrics: GatewayMetrics::default(),
            outbound,
            settings,
            flights: DashMap::new(),
            flight_ids: std::sync::atomic::AtomicU64::new(0),
        }
    }

    // ---- the traffic policy registry (`TrafficPolicyRegistry.java`) ----

    /// A destination changed or went: everything held for it. Returns the stored answers dropped.
    pub fn forget_provider(&self, provider_id: Uuid) -> usize {
        self.limiter.forget(&format!("provider:{provider_id}"));
        self.cooldown.clear_provider(provider_id);
        self.authorizations.forget_provider(provider_id);
        self.streams.close_provider(provider_id);
        self.persisted.forget(provider_id);
        self.cache.invalidate_provider(provider_id)
    }

    /// A credential changed: its tokens, what was learned about it, and what it was used for.
    pub fn forget_credential(&self, credential_id: Uuid) -> usize {
        self.token_cache.invalidate(credential_id);
        self.identities.forget(credential_id);
        self.authorizations.forget_credential(credential_id);
        self.streams.close_credential(credential_id);
        self.cache.invalidate_credential(credential_id)
    }

    pub fn forget_grant(&self, grant_id: Uuid) {
        self.limiter.forget(&format!("grant:{grant_id}"));
        self.authorizations.forget_grant(grant_id);
        self.streams.close_grant(grant_id);
    }

    pub fn forget_application(&self, application_id: Uuid) {
        self.authorizations.forget_application(application_id);
        self.streams.close_application(application_id);
    }

    /// An account disabled, deleted or otherwise changed: the streams its services hold close, as
    /// a disabled service's do; the next call authenticates again and is refused if it is disabled.
    pub fn forget_owner(&self, owner_id: Uuid) {
        self.streams.close_owner(owner_id);
    }

    pub fn purge_cache(&self) -> usize {
        self.authorizations.clear();
        self.cache.clear()
    }

    // ---- admission (`GatewayAdmission.java`) ----

    pub async fn provider(&self, slug: &str) -> Result<Arc<Provider>, Failure> {
        self.authorizations.provider(slug, self.registry.as_ref()).await?.ok_or_else(|| {
            Failure::denied(StatusCode::NOT_FOUND, ErrorCode::ProviderUnavailable, "Provider is not available")
        })
    }

    pub async fn grant(&self, application_id: Uuid, provider: &Provider) -> Result<Arc<Grant>, Failure> {
        let grant =
            self.authorizations.grant(application_id, provider.id, self.registry.as_ref()).await?.ok_or_else(|| {
                Failure::denied(StatusCode::FORBIDDEN, ErrorCode::GrantMissing, "No active grant for this provider")
            })?;
        if !grant.credential.enabled {
            return Err(Failure::denied(
                StatusCode::FORBIDDEN,
                ErrorCode::CredentialDisabled,
                "Credential is disabled",
            ));
        }
        // Requested by an assistant and not yet answered by its owner: there is nothing to read in
        // OpenBao, and an anonymous call in its place would be a different request from the one
        // the grant describes.
        if grant.credential.awaiting_provision {
            return Err(Failure::denied(
                StatusCode::FORBIDDEN,
                ErrorCode::CredentialNotProvided,
                "The credential for this API has been requested but not provided yet",
            ));
        }
        Ok(grant)
    }

    pub fn check_method(scope: &crate::model::GrantScope, method: &Method) -> Result<(), Failure> {
        if scope.admits_method(method.as_str()) {
            return Ok(());
        }
        Err(Failure::denied(
            StatusCode::FORBIDDEN,
            ErrorCode::MethodNotGranted,
            format!("This grant does not admit {} on this API", method.as_str()),
        ))
    }

    pub fn check_path(scope: &crate::model::GrantScope, route: &GatewayPath) -> Result<(), Failure> {
        if scope.admits_path(&route.decoded_path) {
            return Ok(());
        }
        Err(Failure::denied(
            StatusCode::FORBIDDEN,
            ErrorCode::PathNotGranted,
            format!("This grant admits only {} and what is under it", scope.path_prefix.as_deref().unwrap_or("/")),
        ))
    }

    pub fn check_destination(&self, provider: &Provider) -> Result<(), Failure> {
        self.outbound
            .validate_shape(&provider.base_url, provider.allow_private_destination)
            .map(|_| ())
            .map_err(|message| Failure::denied(StatusCode::BAD_GATEWAY, ErrorCode::ProviderMisconfigured, message))
    }

    pub fn pinned(scope: &crate::model::GrantScope, header: Option<&str>) -> Result<Option<Identity>, Failure> {
        let pinned = Identity::parse(header)
            .map_err(|message| Failure::denied(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, message))?;
        if pinned == Some(Identity::Account) && !scope.admits_account_identity {
            return Err(Failure::denied(
                StatusCode::FORBIDDEN,
                ErrorCode::IdentityNotGranted,
                "This grant does not admit speaking for the connected account",
            ));
        }
        Ok(pinned)
    }

    // ---- forwarding ----

    fn grant_allowance(&self, exchange: &Exchange) -> Result<Decision, Failure> {
        let client = self.limiter.try_acquire(
            &format!("grant:{}", exchange.grant.id),
            allowance(exchange.grant.rate_limit_per_minute),
            allowance(exchange.grant.rate_limit_burst),
        );
        if !client.allowed {
            return Err(Failure::throttled(
                ErrorCode::RateLimitGrant,
                "Application rate limit for this provider exceeded",
                client.retry_after_seconds(),
                rate_limit_headers(&client),
            ));
        }
        Ok(client)
    }

    async fn provider_allowance(&self, provider: &Provider) -> Decision {
        self.limiter
            .acquire(
                &format!("provider:{}", provider.id),
                allowance(provider.rate_limit_per_minute),
                allowance(provider.rate_limit_burst),
                self.settings.throttle_max_wait,
            )
            .await
    }

    /// Sends one call through every policy, and answers it.
    pub async fn forward(&self, exchange: &Exchange) -> Result<Outcome, Failure> {
        let provider = &exchange.provider;
        let credential = exchange.credential();
        let identity = self.chosen(exchange)?;
        let client = self.grant_allowance(exchange)?;
        let revalidating_caller = cache_policy::caller_revalidates_only(&exchange.headers);
        let conditional_caller = cache_policy::caller_is_conditional(&exchange.headers);
        let cacheable = self.cache.is_enabled()
            && provider.cache_enabled
            && exchange.reads()
            && (!conditional_caller || revalidating_caller);
        let may_store = cacheable && !cache_policy::caller_refuses_storage(&exchange.headers);
        let may_reuse = may_store && !cache_policy::caller_refuses_reuse(&exchange.headers);
        let key = may_store.then(|| {
            cache_policy::key(
                provider.id,
                credential.id,
                identity,
                exchange.method.as_str(),
                &exchange.route,
                &exchange.headers,
                keyed_body(exchange),
            )
        });
        let mut stored = None;
        if may_reuse && let Some(key) = &key {
            stored = self.cache.lookup(key, &exchange.headers);
            let now = now_millis();
            if let Some(entry) = stored.as_ref().filter(|e| e.fresh(now)) {
                let unchanged = revalidating_caller
                    && cache_policy::matches_etag(
                        policy::first(&exchange.headers, "if-none-match"),
                        entry.etag.as_deref(),
                    );
                self.cache.record(CacheStatus::Hit);
                let delivery = Delivery {
                    status: if unchanged { 304 } else { entry.status },
                    headers: entry.headers.clone(),
                    body: if unchanged { Bytes::new() } else { entry.body.clone() },
                    attempts: 0,
                    cache_status: CacheStatus::Hit,
                    age_seconds: Some(entry.age_seconds(now)),
                    fresh_seconds: Some(entry.lifetime_seconds()),
                    note: None,
                    identity,
                };
                return Ok(self.complete(exchange, delivery, &client));
            }
        }
        if conditional_caller {
            let delivery = self.call(exchange, identity, None, None).await?;
            return Ok(self.complete(exchange, delivery, &client));
        }
        let delivery = if may_reuse {
            self.coalesced(key.clone().unwrap_or_default(), exchange, identity, stored).await
        } else {
            self.call(exchange, identity, key.as_deref(), None).await
        };
        match delivery {
            Ok(delivery) => Ok(self.complete(exchange, delivery, &client)),
            Err(Failure::Throttled { code, detail, retry_after, mut headers }) => {
                for (name, value) in &rate_limit_headers(&client) {
                    headers.insert(name.clone(), value.clone());
                }
                Err(Failure::Throttled { code, detail, retry_after, headers })
            }
            Err(other) => Err(other),
        }
    }

    /// Every allowance a stream or a WebSocket operation must clear before anything is sent.
    pub async fn admit_allowances(&self, exchange: &Exchange) -> Result<Decision, Failure> {
        let provider = &exchange.provider;
        let client = self.grant_allowance(exchange)?;
        if let Some(paused) = self.cooldown.remaining(&UpstreamCooldown::key(provider.id, exchange.credential().id)) {
            return Err(Failure::throttled(
                ErrorCode::ProviderCooldown,
                "Provider asked for a pause and Janus is honouring it",
                paused.max(1) as u64,
                rate_limit_headers(&client),
            ));
        }
        let ceiling = self.provider_allowance(provider).await;
        if !ceiling.allowed {
            return Err(Failure::throttled(
                ErrorCode::RateLimitProvider,
                "Provider rate limit reached",
                ceiling.retry_after_seconds(),
                rate_limit_headers(&client),
            ));
        }
        Ok(client)
    }

    /// Opens a streamed call (a subscription over SSE, or an incremental answer).
    pub async fn open_stream(&self, exchange: &Exchange, idle: Duration) -> Result<StreamedCall, Failure> {
        let identity = self.chosen(exchange)?;
        let client = self.admit_allowances(exchange).await?;
        let presentation = self.present(exchange.credential(), identity).await?;
        let request = self.prepare(exchange, identity, &presentation, None)?;
        let wait = if idle.is_zero() { self.outbound.response_timeout } else { idle };
        let response = match tokio::time::timeout(wait, request.send()).await {
            Err(_) => return Err(Failure::Transport(Transport::Timeout)),
            Ok(Err(err)) => return Err(outbound::classify(&err)),
            Ok(Ok(response)) => response,
        };
        let secrets = presentation.secrets();
        let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let mut headers = redact::scrub_headers(&policy::filter_response(response.headers()), &refs);
        set(&mut headers, CACHE_HEADER, CacheStatus::Bypass.name());
        set(&mut headers, IDENTITY_HEADER, identity.wire());
        for (name, value) in &rate_limit_headers(&client) {
            headers.insert(name.clone(), value.clone());
        }
        self.cache.record(CacheStatus::Bypass);
        let status = response.status();
        Ok(StreamedCall { status, headers, body: response.bytes_stream().boxed(), secrets })
    }

    pub async fn admit_operation(&self, exchange: &Exchange) -> Result<(), Failure> {
        self.admit_allowances(exchange).await.map(|_| ())
    }

    pub async fn open_socket(&self, exchange: &Exchange) -> Result<SocketTarget, Failure> {
        let credential = exchange.credential();
        let identity = self.chosen(exchange)?;
        let kind = if identity == Identity::Account { AuthType::Bearer } else { credential.auth_type };
        if kind.signs() {
            return Err(Failure::denied(
                StatusCode::BAD_REQUEST,
                ErrorCode::BadRequest,
                "This API signs every request, and a WebSocket carries no request to sign",
            ));
        }
        self.admit_allowances(exchange).await?;
        let presentation = self.present(credential, identity).await?;
        let mut url = exchange.route.to_target(&exchange.provider.base_url)?;
        if kind.in_query() {
            with_query_parameter(
                &mut url,
                credential.query_parameter.as_deref().unwrap_or(""),
                presentation.presented.as_deref().unwrap_or(""),
            );
        }
        let mut headers = HeaderMap::new();
        for (name, value) in &exchange.headers {
            if !name.as_str().starts_with("sec-websocket-") {
                headers.append(name.clone(), value.clone());
            }
        }
        inject_credential(&mut headers, kind, credential, presentation.presented.as_deref());
        if let (Some(id), Some(name)) = (&presentation.client_id, &credential.client_id_header) {
            set(&mut headers, name, id);
        }
        set(&mut headers, CORRELATION_REQUEST_HEADER, &exchange.correlation_id);
        let scheme = if url.scheme().eq_ignore_ascii_case("https") { "wss" } else { "ws" };
        let mut address = url.to_string();
        if let Some(rest) = address.find("://").map(|i| address[i..].to_string()) {
            address = format!("{scheme}{rest}");
        }
        let url = Url::parse(&address).map_err(Failure::internal)?;
        Ok(SocketTarget { url, headers, secrets: presentation.secrets(), identity })
    }

    async fn coalesced(
        &self,
        key: String,
        exchange: &Exchange,
        identity: Identity,
        stored: Option<Entry>,
    ) -> Result<Delivery, Failure> {
        loop {
            let (waiting, leading) = match self.flights.entry(key.clone()) {
                dashmap::Entry::Occupied(leader) => {
                    let l = leader.get();
                    (Some((l.id, l.result.clone(), l.request.clone())), None)
                }
                dashmap::Entry::Vacant(vacant) => {
                    let (sender, receiver) = watch::channel(None);
                    let id = self.flight_ids.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    vacant.insert(Leader { id, result: receiver, request: exchange.headers.clone() });
                    (None, Some((id, sender)))
                }
            };
            if let Some((id, sender)) = leading {
                let _leading = Leading { flights: &self.flights, key: key.clone(), id };
                let delivery = self.call(exchange, identity, Some(&key), stored.clone()).await;
                let _ = sender.send(Some(delivery.clone()));
                return delivery;
            }
            let Some((id, mut result, request)) = waiting else { continue };
            let outcome = tokio::time::timeout(self.outbound.response_timeout, async {
                result.wait_for(Option::is_some).await.map(|value| value.clone())
            })
            .await;
            let delivery = match outcome {
                Ok(Ok(value)) => value.expect("waited for a result"),
                // The leader's call timed out or went away: someone else leads.
                _ => {
                    self.flights.remove_if(&key, |_, l| l.id == id);
                    continue;
                }
            };
            let delivery = delivery?;
            if !same_representation(&delivery, &request, &exchange.headers) {
                return self.call(exchange, identity, Some(&key), stored).await;
            }
            self.cache.record(CacheStatus::Coalesced);
            return Ok(delivery.with_status(CacheStatus::Coalesced));
        }
    }

    async fn call(
        &self,
        exchange: &Exchange,
        identity: Identity,
        key: Option<&str>,
        stored: Option<Entry>,
    ) -> Result<Delivery, Failure> {
        let credential = exchange.credential();
        let mut delivery = self.attempt(exchange, identity, key, stored).await?;
        if !refused(exchange, &delivery) || exchange.pinned.is_some() {
            return Ok(delivery);
        }
        let replayable = replayable(exchange, delivery.status);
        if replayable && exchanges(credential, identity) {
            self.tokens.invalidate(credential.id, identity);
            delivery = self.attempt(exchange, identity, key, None).await?;
            if !refused(exchange, &delivery) {
                return Ok(delivery);
            }
        }
        let other = identity.other();
        if !available(exchange, other) {
            return Ok(delivery);
        }
        if !replayable {
            return Ok(delivery.noting(format!("identity not replayed, {} may have taken effect", exchange.method)));
        }
        let replayed = self.attempt(exchange, other, replay_key(exchange, key, other).as_deref(), None).await?;
        if refused(exchange, &replayed) {
            return Ok(delivery);
        }
        let shape = exchange.operation_shape();
        self.identities.remember(
            credential.id,
            exchange.method.as_str(),
            &exchange.route.decoded_path,
            shape.as_deref(),
            other,
        );
        tracing::info!(
            correlation_id = %exchange.correlation_id,
            "{} {} answers to the {} identity; remembered",
            exchange.method,
            route_template(Some(&exchange.route.decoded_path)),
            other.wire()
        );
        Ok(replayed)
    }

    async fn attempt(
        &self,
        exchange: &Exchange,
        identity: Identity,
        key: Option<&str>,
        stored: Option<Entry>,
    ) -> Result<Delivery, Failure> {
        let provider = &exchange.provider;
        let credential = exchange.credential();
        let cooldown_key = UpstreamCooldown::key(provider.id, credential.id);
        if let Some(paused) = self.cooldown.remaining(&cooldown_key) {
            return self.stale(stored.as_ref(), identity, "provider in cooldown").ok_or_else(|| {
                Failure::throttled(
                    ErrorCode::ProviderCooldown,
                    "Provider asked for a pause and Janus is honouring it",
                    paused.max(1) as u64,
                    HeaderMap::new(),
                )
            });
        }
        let ceiling = self.provider_allowance(provider).await;
        if !ceiling.allowed {
            return self.stale(stored.as_ref(), identity, "provider allowance exhausted").ok_or_else(|| {
                Failure::throttled(
                    ErrorCode::RateLimitProvider,
                    "Provider rate limit reached",
                    ceiling.retry_after_seconds(),
                    HeaderMap::new(),
                )
            });
        }
        let presentation = self.present(credential, identity).await?;
        let revalidating = stored.as_ref().is_some_and(Entry::revalidatable);
        let mut attempts = 0u32;
        let mut transport_failure: Option<Failure>;
        let mut upstream: Option<Upstream>;
        loop {
            attempts += 1;
            match self.send(exchange, identity, &presentation, if revalidating { stored.as_ref() } else { None }).await
            {
                Ok(answer) => {
                    upstream = Some(answer);
                    transport_failure = None;
                }
                Err(Failure::Blocked) => return Err(Failure::Blocked),
                Err(failure @ (Failure::Transport(_) | Failure::ResponseTooLarge)) => {
                    upstream = None;
                    let retry = matches!(failure, Failure::Transport(_));
                    transport_failure = Some(failure);
                    if !retry || !self.retryable(exchange, attempts) {
                        break;
                    }
                    self.pause(self.backoff_millis(attempts)).await;
                    continue;
                }
                Err(other) => return Err(other),
            }
            let answer = upstream.as_ref().expect("an answer");
            if answer.status == 304 && revalidating {
                let answer = upstream.take().expect("an answer");
                return Ok(self.revalidated(
                    key,
                    stored.expect("revalidating"),
                    answer,
                    exchange,
                    identity,
                    attempts,
                    &presentation,
                ));
            }
            if !TRANSIENT.contains(&answer.status) {
                break;
            }
            let retry_after = cache_policy::retry_after_seconds(&answer.headers);
            if let Some(seconds) = retry_after
                && seconds.saturating_mul(1000) > self.settings.max_backoff_millis as i64
            {
                self.cooldown.pause(
                    &cooldown_key,
                    provider.id,
                    answer.status,
                    seconds.min(self.settings.max_cooldown_seconds),
                );
                break;
            }
            if !self.retryable(exchange, attempts) {
                break;
            }
            let wait = retry_after.map_or_else(|| self.backoff_millis(attempts), |s| (s.max(0) as u64) * 1000);
            self.pause(wait).await;
        }
        if let Some(failure) = transport_failure {
            return match self.stale(stored.as_ref(), identity, "upstream unreachable") {
                Some(rescued) => {
                    tracing::warn!(correlation_id = %exchange.correlation_id, "Serving a stale response after an upstream failure");
                    Ok(rescued)
                }
                None => Err(failure),
            };
        }
        let upstream = upstream.expect("an answer when nothing failed");
        if TRANSIENT.contains(&upstream.status)
            && let Some(rescued) =
                self.stale(stored.as_ref(), identity, &format!("upstream returned {}", upstream.status))
        {
            return Ok(rescued);
        }
        Ok(self.deliver(upstream, exchange, identity, key, attempts, &presentation))
    }

    async fn present(&self, credential: &Credential, identity: Identity) -> Result<Presentation, Failure> {
        let as_account = identity == Identity::Account;
        let path = if as_account { credential.connection_secret_path() } else { credential.secret_path.clone() };
        let stores = as_account || !credential.auth_type.anonymous();
        let secret = if stores { Some(self.secrets.read(&path).await?) } else { None };
        let presented = if exchanges(credential, identity) {
            Some(self.tokens.token_for(credential, identity, secret.as_deref()).await?)
        } else {
            secret.clone()
        };
        let client_id = if credential.client_id_header.is_some() { left_of_colon(secret.as_deref()) } else { None };
        Ok(Presentation { secret, presented, client_id })
    }

    fn prepare(
        &self,
        exchange: &Exchange,
        identity: Identity,
        presentation: &Presentation,
        validator: Option<&Entry>,
    ) -> Result<reqwest::RequestBuilder, Failure> {
        let credential = exchange.credential();
        let kind = if identity == Identity::Account { AuthType::Bearer } else { credential.auth_type };
        let presented = presentation.presented.as_deref();
        let mut url = exchange.route.to_target(&exchange.provider.base_url)?;
        if kind.in_query() {
            with_query_parameter(
                &mut url,
                credential.query_parameter.as_deref().unwrap_or(""),
                presented.unwrap_or(""),
            );
        }
        let mut signed_headers = Vec::new();
        if kind.signs() {
            let settings = credential.signature.as_ref().ok_or_else(|| {
                Failure::internal(anyhow::anyhow!("credential {} signs without a signature recipe", credential.id))
            })?;
            let signed = signing::sign(
                settings,
                presented.unwrap_or(""),
                exchange.method.as_str(),
                &url,
                &exchange.body,
                chrono::Utc::now(),
            )
            .map_err(|e| Failure::internal(anyhow::anyhow!(e)))?;
            url = signed.url;
            signed_headers = signed.headers;
        }
        let private = exchange.provider.allow_private_destination;
        self.outbound.check_literal(&url, private)?;
        let mut headers = exchange.headers.clone();
        inject_credential(&mut headers, kind, credential, presented);
        if let (Some(id), Some(name)) = (&presentation.client_id, &credential.client_id_header) {
            set(&mut headers, name, id);
        }
        for (name, value) in &signed_headers {
            set(&mut headers, name, value);
        }
        set(&mut headers, CORRELATION_REQUEST_HEADER, &exchange.correlation_id);
        if let Some(validator) = validator {
            if let Some(etag) = &validator.etag {
                set(&mut headers, header::IF_NONE_MATCH.as_str(), etag);
            } else if let Some(modified) = &validator.last_modified {
                set(&mut headers, header::IF_MODIFIED_SINCE.as_str(), modified);
            }
        }
        let mut request = self.outbound.client(private).request(exchange.method.clone(), url).headers(headers);
        if !exchange.body.is_empty() {
            request = request.body(exchange.body.clone());
        }
        Ok(request)
    }

    async fn send(
        &self,
        exchange: &Exchange,
        identity: Identity,
        presentation: &Presentation,
        validator: Option<&Entry>,
    ) -> Result<Upstream, Failure> {
        let request = self.prepare(exchange, identity, presentation, validator)?;
        let deadline = tokio::time::Instant::now() + self.outbound.response_timeout;
        let response = match tokio::time::timeout_at(deadline, request.send()).await {
            Err(_) => return Err(Failure::Transport(Transport::Timeout)),
            Ok(Err(err)) => return Err(outbound::classify(&err)),
            Ok(Ok(response)) => response,
        };
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = outbound::read_body(response, self.outbound.max_response_bytes, deadline).await?;
        Ok(Upstream { status, headers, body })
    }

    fn deliver(
        &self,
        upstream: Upstream,
        exchange: &Exchange,
        identity: Identity,
        key: Option<&str>,
        attempts: u32,
        presentation: &Presentation,
    ) -> Delivery {
        let provider = &exchange.provider;
        let credential = exchange.credential();
        let secrets = presentation.secrets();
        let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let mut headers = redact::scrub_headers(&policy::filter_response(&upstream.headers), &refs);
        let body = redact::scrub(upstream.body, &upstream.headers, &refs);
        let status = upstream.status;
        if exchange.writes() && status < 400 {
            self.cache.invalidate_resource(provider.id, credential.id, &exchange.route.decoded_path);
        }
        let errors = if exchange.graphql.is_some() { graphql::summarise(&upstream.headers, &body).errors } else { 0 };
        if errors > 0 {
            set(&mut headers, GRAPHQL_ERRORS_HEADER, errors.to_string());
        }
        let mut fresh_seconds = None;
        if let Some(key) = key
            && errors == 0
        {
            let storability = cache_policy::evaluate(
                StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
                &upstream.headers,
                i64::from(provider.cache_ttl_seconds),
                self.settings.stale_if_error_seconds,
            );
            if storability.storable {
                self.cache.store(key, entry(status, &headers, body.clone(), &upstream.headers, exchange, storability));
                fresh_seconds = Some(storability.fresh_seconds);
            }
        }
        let outcome = if key.is_none() { CacheStatus::Bypass } else { CacheStatus::Miss };
        self.cache.record(outcome);
        let note = (errors > 0).then(|| format!("{errors} GraphQL error(s)"));
        Delivery {
            status,
            headers,
            body,
            attempts,
            cache_status: outcome,
            age_seconds: None,
            fresh_seconds,
            note,
            identity,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn revalidated(
        &self,
        key: Option<&str>,
        stored: Entry,
        upstream: Upstream,
        exchange: &Exchange,
        identity: Identity,
        attempts: u32,
        presentation: &Presentation,
    ) -> Delivery {
        let storability = cache_policy::evaluate(
            StatusCode::OK,
            &upstream.headers,
            i64::from(exchange.provider.cache_ttl_seconds),
            self.settings.stale_if_error_seconds,
        );
        let now = now_millis();
        let fresh = if storability.storable { storability.fresh_seconds } else { 0 };
        let stale = if storability.storable { storability.stale_seconds } else { self.settings.stale_if_error_seconds };
        let secrets = presentation.secrets();
        let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let mut headers = stored.headers.clone();
        overlay(&mut headers, &redact::scrub_headers(&policy::filter_response(&upstream.headers), &refs));
        let refreshed = Entry {
            status: stored.status,
            headers,
            body: stored.body.clone(),
            etag: first(&upstream.headers, "etag").or(stored.etag.clone()),
            last_modified: first(&upstream.headers, "last-modified").or(stored.last_modified.clone()),
            stored_at_millis: now,
            fresh_until_millis: now + fresh * 1000,
            stale_until_millis: now + (fresh + stale) * 1000,
            vary: stored.vary.clone(),
        };
        if let Some(key) = key {
            self.cache.refresh(key, refreshed.clone());
        }
        self.cache.record(CacheStatus::Revalidated);
        Delivery {
            status: refreshed.status,
            headers: refreshed.headers,
            body: refreshed.body,
            attempts,
            cache_status: CacheStatus::Revalidated,
            age_seconds: Some(0),
            fresh_seconds: Some(fresh),
            note: None,
            identity,
        }
    }

    fn stale(&self, stored: Option<&Entry>, identity: Identity, reason: &str) -> Option<Delivery> {
        let now = now_millis();
        let stored = stored.filter(|s| s.servable_stale(now))?;
        self.cache.record(CacheStatus::Stale);
        Some(Delivery {
            status: stored.status,
            headers: stored.headers.clone(),
            body: stored.body.clone(),
            attempts: 0,
            cache_status: CacheStatus::Stale,
            age_seconds: Some(stored.age_seconds(now)),
            fresh_seconds: None,
            note: Some(reason.to_string()),
            identity,
        })
    }

    fn complete(&self, exchange: &Exchange, delivery: Delivery, client: &Decision) -> Outcome {
        let mut headers = delivery.headers.clone();
        let body = self.normalized(exchange, &mut headers, delivery.body.clone());
        set(&mut headers, CACHE_HEADER, delivery.cache_status.name());
        set(&mut headers, IDENTITY_HEADER, delivery.identity.wire());
        if let Some(age) = delivery.age_seconds {
            set(&mut headers, header::AGE.as_str(), age.to_string());
        }
        announce_freshness(&mut headers, delivery.fresh_seconds);
        if delivery.attempts > 1 {
            set(&mut headers, ATTEMPTS_HEADER, delivery.attempts.to_string());
        }
        for (name, value) in &rate_limit_headers(client) {
            headers.insert(name.clone(), value.clone());
        }
        let mut detail = delivery.cache_status.name().to_string();
        if delivery.attempts > 1 {
            detail.push_str(&format!(", {} attempts", delivery.attempts));
        }
        if let Some(note) = &delivery.note {
            detail.push_str(", ");
            detail.push_str(note);
        }
        if let Some(transform) = policy::first(&headers, TRANSFORM_HEADER) {
            detail.push_str(", ");
            detail.push_str(transform);
        }
        Outcome {
            status: StatusCode::from_u16(delivery.status).unwrap_or(StatusCode::BAD_GATEWAY),
            headers,
            body,
            cache_status: delivery.cache_status,
            audit_detail: detail,
        }
    }

    fn normalized(&self, exchange: &Exchange, headers: &mut HeaderMap, body: Bytes) -> Bytes {
        if !exchange.provider.normalize_json || !self.normalizer.enabled {
            return body;
        }
        let varies_on_accept = headers
            .get_all(header::VARY)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case("accept"));
        if !varies_on_accept {
            headers.append(header::VARY, HeaderValue::from_static("Accept"));
        }
        let outcome = self.normalizer.normalize(
            body.clone(),
            headers,
            &exchange.headers,
            &ArrayPaths::parse(exchange.provider.json_array_paths.as_deref()),
        );
        if let Some(note) = &outcome.note {
            set(headers, TRANSFORM_HEADER, note);
        }
        if !outcome.converted {
            return body;
        }
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.remove(header::ETAG);
        headers.remove(header::LAST_MODIFIED);
        outcome.body
    }

    fn chosen(&self, exchange: &Exchange) -> Result<Identity, Failure> {
        let credential = exchange.credential();
        if let Some(pinned) = exchange.pinned {
            if pinned == Identity::Account && !credential.connected() {
                return Err(Failure::denied(
                    StatusCode::FORBIDDEN,
                    ErrorCode::ConnectionNotAuthorised,
                    "This call asked to speak for the connected account, and no account is connected",
                ));
            }
            return Ok(pinned);
        }
        if !available(exchange, Identity::Account) {
            return Ok(Identity::App);
        }
        let shape = exchange.operation_shape();
        if let Some(learned) = self.identities.recall(
            credential.id,
            exchange.method.as_str(),
            &exchange.route.decoded_path,
            shape.as_deref(),
        ) {
            return Ok(learned);
        }
        Ok(if credential.auth_type.anonymous() { Identity::Account } else { Identity::App })
    }

    fn retryable(&self, exchange: &Exchange, attempts: u32) -> bool {
        exchange.idempotent() && attempts <= self.settings.max_attempts
    }

    fn backoff_millis(&self, attempt: u32) -> u64 {
        let shift = (attempt.saturating_sub(1)).min(16);
        let base =
            self.settings.initial_backoff_millis.saturating_mul(1u64 << shift).min(self.settings.max_backoff_millis);
        if base <= 1 { 1 } else { base / 2 + rand::thread_rng().gen_range(0..=base / 2) }
    }

    async fn pause(&self, millis: u64) {
        let millis = millis.min(self.settings.max_backoff_millis).max(1);
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
}

fn entry(
    status: u16,
    returned: &HeaderMap,
    body: Bytes,
    upstream: &HeaderMap,
    exchange: &Exchange,
    storability: Storability,
) -> Entry {
    let born_at = now_millis() - cache_policy::upstream_age_seconds(upstream) * 1000;
    let vary = cache_policy::vary_names(upstream)
        .into_iter()
        .map(|name| {
            let value = response_cache::vary_value(&exchange.headers, &name);
            (name, value)
        })
        .collect();
    Entry {
        status,
        headers: returned.clone(),
        body,
        etag: first(upstream, "etag"),
        last_modified: first(upstream, "last-modified"),
        stored_at_millis: born_at,
        fresh_until_millis: born_at + storability.fresh_seconds * 1000,
        stale_until_millis: born_at + (storability.fresh_seconds + storability.stale_seconds) * 1000,
        vary,
    }
}
