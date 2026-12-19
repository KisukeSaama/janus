//! Which security chain a request goes through, chosen by path like Spring's `securityMatcher`s:
//!
//! | Chain | Paths | What it does |
//! |---|---|---|
//! | Gateway | `/gateway/**` | stateless, no session read; gateway CORS; a bare `OPTIONS` is 401; body bounded by `JANUS_MAX_REQUEST_BYTES`. Application authentication is the gateway crate's. |
//! | OAuth | `/oauth/**`, `/.well-known/**` | open to anyone, gateway CORS, no session |
//! | Mcp | `/mcp` exactly | Origin check, bearer token through [`crate::auth::bearer`], no session |
//! | Admin | `/api/**`, `/actuator/**` | [`super::admin`] |
//! | Console | everything else | the static console; headers only |

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::cors::{self, CorsOutcome, CorsPolicy};
use crate::error::{ApiError, ErrorCode};
use crate::http::client_ip::RequestSecure;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chain {
    Gateway,
    OAuth,
    Mcp,
    Admin,
    Console,
}

pub fn chain_for(path: &str) -> Chain {
    if path.starts_with("/gateway/") {
        Chain::Gateway
    } else if path.starts_with("/oauth/") || path.starts_with("/.well-known/") {
        Chain::OAuth
    } else if path == "/mcp" {
        Chain::Mcp
    } else if path.starts_with("/api/") || path.starts_with("/actuator/") {
        Chain::Admin
    } else {
        Chain::Console
    }
}

/// Whether the backend answers this path itself: such a path never falls back to `index.html`.
pub fn is_backend_path(path: &str) -> bool {
    chain_for(path) != Chain::Console
}

pub async fn dispatch(state: State<AppState>, req: Request, next: Next) -> Response {
    match chain_for(req.uri().path()) {
        Chain::Gateway => gateway_chain(state, req, next).await,
        Chain::OAuth => oauth_chain(req, next).await,
        Chain::Mcp => mcp_chain(state, req, next).await,
        Chain::Admin => super::admin::admin_chain(state, req, next).await,
        Chain::Console => next.run(req).await,
    }
}

fn secure(req: &Request) -> bool {
    req.extensions().get::<RequestSecure>().copied().unwrap_or_default().0
}

/// The gateway chain's own entry point: 401 `authentication_required`.
pub fn gateway_challenge() -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, ErrorCode::AuthenticationRequired, "Valid credentials are required")
        .without_instance()
}

/// Whether a body read failed because the gateway's limit wrapped around it was exceeded.
pub fn is_body_too_large(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = current {
        if e.is::<http_body_util::LengthLimitError>() {
            return true;
        }
        current = e.source();
    }
    false
}

async fn gateway_chain(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let cors_headers = match cors::process(Some(&CorsPolicy::gateway()), req.method(), req.headers(), secure(&req)) {
        CorsOutcome::Respond(r) => return r,
        CorsOutcome::Continue(h) => h,
    };
    let mut response = if req.method() == Method::OPTIONS {
        // A real preflight was answered above; a bare OPTIONS would otherwise list a route's
        // methods without consulting a grant.
        gateway_challenge().into_response()
    } else {
        let limit = state.config.gateway.max_request_bytes;
        let declared = content_length(req.headers());
        if declared.is_some_and(|n| n > limit) {
            ApiError::payload_too_large().without_instance().into_response()
        } else {
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            let req = req.map(|body| Body::new(http_body_util::Limited::new(body, limit)));
            next.run(req).await
        }
    };
    cors::finish(&mut response, cors_headers);
    response
}

fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers.get(header::CONTENT_LENGTH)?.to_str().ok()?.trim().parse().ok()
}

async fn oauth_chain(req: Request, next: Next) -> Response {
    let cors_headers = match cors::process(Some(&CorsPolicy::gateway()), req.method(), req.headers(), secure(&req)) {
        CorsOutcome::Respond(r) => return r,
        CorsOutcome::Continue(h) => h,
    };
    let mut response = next.run(req).await;
    cors::finish(&mut response, cors_headers);
    response
}

/// The issuer the MCP authorisation server advertises: `JANUS_PUBLIC_URL` without a trailing slash.
pub fn mcp_issuer(state: &AppState) -> String {
    state.config.public_url.trim_end_matches('/').to_string()
}

/// `McpOAuthService.SCOPE`.
pub const MCP_SCOPE: &str = "janus";

/// `McpBearerFilter.entryPoint`: the challenge an MCP client needs to find the authorisation server.
pub fn mcp_challenge(state: &AppState, presented: bool) -> ApiError {
    let metadata = format!("{}/.well-known/oauth-protected-resource/mcp", mcp_issuer(state));
    let challenge = format!(
        "Bearer resource_metadata=\"{metadata}\", scope=\"{MCP_SCOPE}\"{}",
        if presented { ", error=\"invalid_token\"" } else { "" }
    );
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::AuthenticationRequired,
        if presented { "The access token is invalid or has expired" } else { "An access token is required" },
    )
    .with_header(header::WWW_AUTHENTICATE, challenge)
    .without_instance()
}

fn origin_of(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    Some(u.origin().ascii_serialization())
}

async fn mcp_chain(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    // A browser page may only reach /mcp from the console's own origins.
    if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let issuer = origin_of(&mcp_issuer(&state));
        let allowed = state.config.cors_origins.iter().any(|o| o == origin) || issuer.as_deref() == Some(origin);
        if !allowed {
            return ApiError::forbidden().without_instance().into_response();
        }
    }
    let authorization = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(str::to_string);
    let presented = authorization.is_some();
    if let Some(token) = authorization
        .as_deref()
        .filter(|a| a.len() >= 7 && a[..7].eq_ignore_ascii_case("bearer "))
        .map(|a| a[7..].trim().to_string())
    {
        match state.bearer_authenticator().authenticate(&state, &token).await {
            Ok(Some(user)) => {
                req.extensions_mut().insert(user);
                return next.run(req).await;
            }
            Ok(None) => {}
            Err(err) => tracing::error!("MCP bearer authentication failed: {err:#}"),
        }
    }
    mcp_challenge(&state, presented).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chains_are_chosen_like_spring_and_nginx() {
        assert_eq!(chain_for("/gateway/spotify/v1/search"), Chain::Gateway);
        assert_eq!(chain_for("/oauth/token"), Chain::OAuth);
        assert_eq!(chain_for("/oauth/callback"), Chain::OAuth);
        assert_eq!(chain_for("/.well-known/oauth-authorization-server"), Chain::OAuth);
        assert_eq!(chain_for("/mcp"), Chain::Mcp);
        assert_eq!(chain_for("/mcp/authorize"), Chain::Console);
        assert_eq!(chain_for("/api/admin/session"), Chain::Admin);
        assert_eq!(chain_for("/actuator/health"), Chain::Admin);
        assert_eq!(chain_for("/"), Chain::Console);
        assert_eq!(chain_for("/assets/index-abc.js"), Chain::Console);
        assert_eq!(chain_for("/documentation"), Chain::Console);
        assert!(is_backend_path("/api/admin/nope"));
        assert!(!is_backend_path("/robots.txt"));
    }
}
