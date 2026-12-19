//! `/gateway/{slug}/**`: who is calling (`ApiKeyAuthenticationFilter.java`), and the call itself
//! (`GatewayController.java`).

use std::time::Instant;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts};
use axum::response::{IntoResponse, Response};
use janus_core::audit::{AuditAction, AuditActor, AuditOutcome, GatewayEvent};
use janus_core::auth::applications::{GatewayPrincipal, authenticate_application};
use janus_core::error::{ApiError, ErrorCode};
use janus_core::http::chains;
use janus_core::http::client_ip::ClientIp;
use janus_core::state::AppState;
use janus_core::{application_tokens, context};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::failure::Failure;
use crate::graphql::{self, GraphQlCall, Inspection};
use crate::headers::{self as policy, APP_HEADER, IDENTITY_HEADER, KEY_HEADER};
use crate::media::{self, MediaType};
use crate::model::Provider;
use crate::path::GatewayPath;
use crate::response_cache::CacheStatus;
use crate::socket;
use crate::streams::{self, Admission};
use crate::traffic::{Exchange, Gateway};

const PREFIX: &str = "/gateway/";
pub const SOCKET_TOKEN_PREFIX: &str = "janus.bearer.";

fn supported(method: &Method) -> bool {
    [Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE, Method::HEAD].contains(method)
}

fn client_key(parts: &Parts) -> String {
    let ip = parts.extensions.get::<ClientIp>().map_or("unknown", |c| c.0.as_str());
    format!("gateway:{ip}")
}

fn is_websocket(headers: &HeaderMap) -> bool {
    policy::first(headers, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

fn bearer(state: &AppState, headers: &HeaderMap) -> Option<GatewayPrincipal> {
    if let Some(value) = policy::first(headers, header::AUTHORIZATION.as_str())
        && value.len() >= 7
        && value.is_char_boundary(7)
        && value[..7].eq_ignore_ascii_case("Bearer ")
    {
        return application_tokens::resolve(state, value[7..].trim());
    }
    socket_token(headers).and_then(|token| application_tokens::resolve(state, &token))
}

fn socket_token(headers: &HeaderMap) -> Option<String> {
    if !is_websocket(headers) {
        return None;
    }
    headers
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .find(|p| p.starts_with(SOCKET_TOKEN_PREFIX) && p.len() > SOCKET_TOKEN_PREFIX.len())
        .map(|p| p[SOCKET_TOKEN_PREFIX.len()..].to_string())
}

async fn api_key(state: &AppState, headers: &HeaderMap) -> Result<Option<GatewayPrincipal>, sqlx::Error> {
    let Some(application_id) = policy::first(headers, APP_HEADER).and_then(|v| Uuid::parse_str(v).ok()) else {
        return Ok(None);
    };
    let Some(key) = policy::first(headers, KEY_HEADER).filter(|k| !k.is_empty()) else { return Ok(None) };
    authenticate_application(&state.db, &state.passwords, &state.api_keys, application_id, key).await
}

/// The application a gateway call speaks for, or the refusal to send.
pub async fn authenticate(state: &AppState, parts: &Parts) -> Result<GatewayPrincipal, Response> {
    let client = client_key(parts);
    let blocked_for = state.throttle.blocked_for_seconds(&client);
    if blocked_for > 0 {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::AuthenticationThrottled,
            "Too many failed authentication attempts",
        )
        .without_instance()
        .retry_after(blocked_for)
        .into_response());
    }
    let mut principal = bearer(state, &parts.headers);
    if principal.is_none() {
        principal = match api_key(state, &parts.headers).await {
            Ok(found) => found,
            Err(err) => {
                tracing::error!(error = %err, "Could not authenticate a gateway call");
                return Err(Failure::internal(err).problem().into_response());
            }
        };
    }
    let origin = policy::first(&parts.headers, header::ORIGIN.as_str());
    match principal.filter(|p| p.allows_origin(origin)) {
        Some(principal) => {
            state.throttle.record_success(&client);
            Ok(principal)
        }
        None => {
            state.throttle.record_failure(&client);
            let detail = "Valid Janus application credentials are required";
            let uri = parts.uri.path().to_string();
            if let Err(err) = state
                .audit
                .record_authentication_denied(
                    AuditActor::Application,
                    AuditAction::GatewayAuthentication,
                    parts.method.as_str(),
                    &uri,
                    401,
                    detail,
                )
                .await
            {
                tracing::warn!(error = %err, "Could not journal a refused gateway authentication");
            }
            Err(ApiError::new(StatusCode::UNAUTHORIZED, ErrorCode::AuthenticationRequired, detail)
                .without_instance()
                .into_response())
        }
    }
}

/// The slug a raw `/gateway/...` path names.
pub fn slug_of(path: &str) -> Option<&str> {
    let rest = path.strip_prefix(PREFIX)?;
    Some(rest.split('/').next().unwrap_or(rest))
}

/// Every request under `/gateway/`.
pub async fn entry(State(state): State<AppState>, request: Request) -> Response {
    // The clock for the journal starts here, so a call's duration covers its authentication and
    // the reading of its body as well as the exchange with the API.
    let received = Instant::now();
    let gateway = state.ext::<Gateway>();
    let (mut parts, body) = request.into_parts();
    let principal = match authenticate(&state, &parts).await {
        Ok(p) => p,
        Err(refused) => return refused,
    };
    if is_websocket(&parts.headers) && parts.method == Method::GET {
        return socket::handshake(state, gateway, principal, &mut parts).await;
    }
    let body = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(b) => b,
        Err(err) => {
            let too_large = std::error::Error::source(&err).is_some_and(chains::is_body_too_large)
                || chains::is_body_too_large(&err);
            if too_large {
                return ApiError::payload_too_large().without_instance().into_response();
            }
            return ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, "Request body could not be read")
                .without_instance()
                .into_response();
        }
    };
    proxy(&state, &gateway, &principal, &parts, body, received).await
}

/// What one call journals and measures (`GatewayController.Call`).
pub(crate) struct Call<'a> {
    state: &'a AppState,
    gateway: &'a Gateway,
    principal: &'a GatewayPrincipal,
    method: String,
    /// When the request reached the gateway: what the journal's duration counts from.
    received: Instant,
    /// When the call was admitted for routing: what the metrics have always counted from.
    started: Instant,
    pub correlation_id: String,
    provider_id: Option<Uuid>,
    provider_slug: Option<String>,
    decoded_path: Option<String>,
    graphql: Option<GraphQlCall>,
}

impl<'a> Call<'a> {
    pub fn new(
        state: &'a AppState,
        gateway: &'a Gateway,
        principal: &'a GatewayPrincipal,
        method: &str,
        received: Instant,
    ) -> Self {
        Self {
            state,
            gateway,
            principal,
            method: method.to_string(),
            received,
            started: Instant::now(),
            correlation_id: context::correlation_id(),
            provider_id: None,
            provider_slug: None,
            decoded_path: None,
            graphql: None,
        }
    }

    pub fn routed(&mut self, decoded_path: &str) {
        self.decoded_path = Some(decoded_path.to_string());
    }

    pub fn reached(&mut self, provider: &Provider) {
        self.provider_id = Some(provider.id);
        self.provider_slug = Some(provider.slug.clone());
    }

    pub async fn finish(&self, outcome: AuditOutcome, status: u16, detail: &str, cache: Option<CacheStatus>) {
        let described = match &self.graphql {
            None => detail.to_string(),
            Some(call) => format!("{}, {detail}", call.describe()),
        };
        self.state
            .audit
            .record_gateway(GatewayEvent {
                application_id: Some(self.principal.application_id),
                owner_id: Some(self.principal.owner_id),
                outcome,
                provider_id: self.provider_id,
                method: Some(self.method.clone()),
                path: self.decoded_path.clone(),
                status: Some(i32::from(status)),
                detail: Some(described),
                duration: Some(self.received.elapsed()),
                correlation_id: self.correlation_id.clone(),
            })
            .await;
        self.gateway.metrics.record(
            self.provider_slug.as_deref(),
            outcome,
            cache,
            status,
            self.started.elapsed(),
            self.graphql.as_ref().map(GraphQlCall::governing_type),
        );
    }

    pub async fn refuse(&self, failure: Failure) -> Response {
        match &failure {
            Failure::Internal(err) => {
                tracing::error!(correlation_id = %self.correlation_id, error = ?err, "Gateway request failed inside Janus");
            }
            Failure::Transport(kind) => {
                tracing::warn!(correlation_id = %self.correlation_id, ?kind, "Gateway could not reach the provider");
            }
            Failure::SecretStore(cause) => {
                tracing::warn!(correlation_id = %self.correlation_id, %cause, "Secret store unavailable");
            }
            _ => {}
        }
        self.finish(failure.outcome(), failure.status().as_u16(), &failure.audit_detail(), None).await;
        failure.into_response_with(&HeaderMap::new())
    }
}

fn asks_for_stream(headers: &HeaderMap) -> bool {
    let Ok(accepted) = media::accept(headers) else { return false };
    let streamed = [MediaType::of("text", "event-stream"), MediaType::of("multipart", "mixed")];
    accepted.iter().any(|t| !t.is_wildcard_type() && streamed.iter().any(|s| s.includes(t)))
}

fn respond(status: StatusCode, headers: HeaderMap, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

async fn proxy(
    state: &AppState,
    gateway: &Gateway,
    principal: &GatewayPrincipal,
    parts: &Parts,
    body: bytes::Bytes,
    received: Instant,
) -> Response {
    let mut call = Call::new(state, gateway, principal, parts.method.as_str(), received);
    match admit(gateway, principal, parts, body, &mut call).await {
        Ok(Admitted::Forward(exchange)) => match gateway.forward(&exchange).await {
            Ok(outcome) => {
                call.finish(
                    AuditOutcome::Success,
                    outcome.status.as_u16(),
                    &outcome.audit_detail,
                    Some(outcome.cache_status),
                )
                .await;
                respond(outcome.status, outcome.headers, Body::from(outcome.body))
            }
            Err(failure) => call.refuse(failure).await,
        },
        Ok(Admitted::Stream(exchange)) => stream(gateway, exchange, &call).await,
        Ok(Admitted::Answered(response, detail)) => {
            call.finish(AuditOutcome::Success, 200, &detail, None).await;
            response
        }
        Err(failure) => call.refuse(failure).await,
    }
}

enum Admitted {
    Forward(Exchange),
    Stream(Exchange),
    Answered(Response, String),
}

async fn admit(
    gateway: &Gateway,
    principal: &GatewayPrincipal,
    parts: &Parts,
    body: bytes::Bytes,
    call: &mut Call<'_>,
) -> Result<Admitted, Failure> {
    let path = parts.uri.path();
    let slug = slug_of(path).unwrap_or("");
    let route = GatewayPath::parse(path, slug, parts.uri.query())?;
    call.routed(&route.decoded_path);
    let method = parts.method.clone();
    if !supported(&method) {
        return Err(Failure::denied(
            StatusCode::METHOD_NOT_ALLOWED,
            ErrorCode::MethodNotSupported,
            "HTTP method is not supported by the gateway",
        ));
    }
    let provider = gateway.provider(slug).await?;
    call.reached(&provider);
    let grant = gateway.grant(principal.application_id, &provider).await?;
    let scope = &grant.scope;
    let headers = policy::forwarded(&parts.headers);
    let mut operation = None;
    if graphql::endpoint_matches(provider.graphql_path.as_deref(), &route.decoded_path) {
        let inspection = gateway.inspector.inspect(
            &provider,
            &method,
            &headers,
            &body,
            route.raw_query.as_deref(),
            graphql::enforcing(&provider, scope),
        )?;
        match inspection {
            Inspection::UnknownPersistedQuery { entries, batch } => {
                return Ok(Admitted::Answered(
                    persisted_query_not_found(entries, batch),
                    "graphql, persisted query unknown to Janus, document requested".into(),
                ));
            }
            Inspection::Read(read) => operation = Some(read),
            Inspection::NotAnOperation => {}
        }
        call.graphql = operation.clone();
    } else if scope.narrows_graphql()
        && gateway.inspector.looks_like_graphql(&headers, &body, route.raw_query.as_deref())
    {
        let detail = match &provider.graphql_path {
            Some(endpoint) => format!("This grant narrows GraphQL, which is only sent to {endpoint}"),
            None => "This grant narrows GraphQL, and this API declares no GraphQL endpoint".to_string(),
        };
        return Err(Failure::denied(StatusCode::FORBIDDEN, ErrorCode::GraphqlOutsideEndpoint, detail));
    }
    if operation.is_none() || !scope.narrows_graphql() {
        Gateway::check_method(scope, &method)?;
    }
    Gateway::check_path(scope, &route)?;
    if let Some(op) = &operation {
        graphql::check_scope(scope, op)?;
    }
    gateway.check_destination(&provider)?;
    let pinned = Gateway::pinned(scope, policy::first(&parts.headers, IDENTITY_HEADER))?;
    let streamed = operation.as_ref().is_some_and(|op| op.subscribes() || asks_for_stream(&parts.headers));
    let exchange = Exchange {
        provider,
        grant: grant.clone(),
        application_id: principal.application_id,
        method,
        route,
        headers,
        body,
        correlation_id: call.correlation_id.clone(),
        pinned,
        graphql: operation,
    };
    Ok(if streamed { Admitted::Stream(exchange) } else { Admitted::Forward(exchange) })
}

fn persisted_query_not_found(entries: usize, batch: bool) -> Response {
    let answer =
        json!({"errors": [{"message": "PersistedQueryNotFound", "extensions": {"code": "PERSISTED_QUERY_NOT_FOUND"}}]});
    let payload = if batch { serde_json::Value::Array(vec![answer; entries]) } else { answer };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    respond(StatusCode::OK, headers, Body::from(serde_json::to_vec(&payload).unwrap_or_default()))
}

async fn stream(gateway: &Gateway, exchange: Exchange, call: &Call<'_>) -> Response {
    let closed = CancellationToken::new();
    let closing = closed.clone();
    let registration = match gateway.streams.open(
        Admission {
            application_id: exchange.application_id,
            owner_id: call.principal.owner_id,
            grant_id: exchange.grant.id,
            credential_id: exchange.grant.credential.id,
            provider_id: exchange.provider.id,
        },
        move || closing.cancel(),
    ) {
        Ok(r) => r,
        Err(failure) => return call.refuse(failure).await,
    };
    let opened = match gateway.open_stream(&exchange, gateway.settings.stream_idle_timeout).await {
        Ok(opened) => opened,
        Err(failure) => {
            drop(registration);
            return call.refuse(failure).await;
        }
    };
    let mut headers = opened.headers;
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    call.finish(AuditOutcome::Success, opened.status.as_u16(), "stream opened", Some(CacheStatus::Bypass)).await;
    let relayed = streams::relay(
        opened.body,
        opened.secrets,
        gateway.settings.stream_idle_timeout,
        gateway.settings.max_stream,
        closed,
        registration,
    );
    respond(opened.status, headers, Body::from_stream(relayed))
}
