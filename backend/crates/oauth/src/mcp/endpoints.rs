//! `McpOAuthController`: the discovery documents, registration, the authorisation endpoint, and the
//! token and revocation endpoints. None of it is behind authentication.

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use janus_core::extract::ApiJson;
use janus_core::http::client_ip::ClientIp;
use janus_core::state::AppState;
use serde::Deserialize;
use serde_json::{Value, json};

use super::oauth::{self, AuthorizeRequest, McpOAuth, SCOPE};
use crate::support::{Failure, OAuthError, Params};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(protected_resource))
        .route("/.well-known/oauth-protected-resource/mcp", get(protected_resource))
        .route("/.well-known/oauth-authorization-server", get(authorization_server))
        .route("/.well-known/openid-configuration", get(authorization_server))
        .route("/oauth/mcp/register", post(register))
        .route("/oauth/mcp/authorize", get(authorize))
        .route("/oauth/mcp/token", post(token))
        .route("/oauth/mcp/revoke", post(revoke))
}

fn failure(f: Failure) -> Response {
    match f {
        Failure::OAuth(e) => e.mcp_response(),
        Failure::Api(e) => e.into_response(),
    }
}

/// RFC 9728, at the root and under the resource's path.
async fn protected_resource(State(state): State<AppState>) -> axum::Json<Value> {
    let oauth = McpOAuth::from_state(&state);
    axum::Json(json!({
        "resource": oauth.resource(),
        "authorization_servers": [oauth.issuer()],
        "scopes_supported": [SCOPE],
        "bearer_methods_supported": ["header"],
        "resource_name": "Janus",
    }))
}

/// RFC 8414, and the OpenID location some clients try first.
async fn authorization_server(State(state): State<AppState>) -> axum::Json<Value> {
    let oauth = McpOAuth::from_state(&state);
    let issuer = oauth.issuer();
    axum::Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/mcp/authorize"),
        "token_endpoint": format!("{issuer}/oauth/mcp/token"),
        "registration_endpoint": format!("{issuer}/oauth/mcp/register"),
        "revocation_endpoint": format!("{issuer}/oauth/mcp/revoke"),
        "scopes_supported": [SCOPE],
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "authorization_response_iss_parameter_supported": true,
    }))
}

/// What a client says about itself (RFC 7591 §2). Everything else it sends is ignored.
#[derive(Debug, Deserialize)]
struct RegistrationRequest {
    client_name: Option<String>,
    redirect_uris: Option<Vec<String>>,
}

async fn register(State(state): State<AppState>, ApiJson(request): ApiJson<RegistrationRequest>) -> Response {
    match oauth::register(&state, request.client_name.as_deref(), request.redirect_uris.as_deref()).await {
        Ok(registered) => (
            StatusCode::CREATED,
            axum::Json(json!({
                "client_id": registered.client_id,
                "client_id_issued_at": registered.issued_at.timestamp(),
                "client_name": registered.client_name,
                "redirect_uris": registered.redirect_uris,
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
                "scope": SCOPE,
            })),
        )
            .into_response(),
        Err(refusal) => failure(refusal.into()),
    }
}

/// Sends the browser to the console's consent screen, or back to the client with a refusal.
async fn authorize(State(state): State<AppState>, req: Request) -> Response {
    let params = Params::parse(req.uri().query(), b"");
    let owned = |name: &str| params.get(name).map(str::to_string);
    let request = AuthorizeRequest {
        response_type: owned("response_type"),
        client_id: owned("client_id"),
        redirect_uri: owned("redirect_uri"),
        code_challenge: owned("code_challenge"),
        code_challenge_method: owned("code_challenge_method"),
        state: owned("state"),
        resource: owned("resource"),
    };
    let oauth = McpOAuth::from_state(&state);
    match oauth::authorize(&state, &oauth, &request).await {
        Ok(target) => match HeaderValue::from_str(&target) {
            Ok(location) => (StatusCode::FOUND, [(header::LOCATION, location)]).into_response(),
            Err(err) => janus_core::error::ApiError::internal(anyhow::anyhow!("unusable redirect: {err}")).into_response(),
        },
        Err(err) => janus_core::error::ApiError::from(err).into_response(),
    }
}

async fn token(State(state): State<AppState>, ClientIp(ip): ClientIp, req: Request) -> Response {
    let params = match Params::from_form(req).await {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let client = format!("mcp-oauth:{ip}");
    let blocked_for = state.throttle.blocked_for_seconds(&client);
    if blocked_for > 0 {
        return OAuthError::throttled(blocked_for).mcp_response();
    }
    let oauth = McpOAuth::from_state(&state);
    let p = |name: &str| params.get(name);
    let outcome = match p("grant_type").unwrap_or("") {
        "authorization_code" => oauth::exchange_code(
            &state,
            &oauth,
            p("code"),
            p("redirect_uri"),
            p("client_id"),
            p("code_verifier"),
            p("resource"),
        )
        .await
        .map_err(Failure::from),
        "refresh_token" => oauth::refresh(&state, &oauth, p("refresh_token"), p("client_id"), p("resource"))
            .await
            .map_err(Failure::from),
        _ => Err(Failure::OAuth(OAuthError::new(
            "unsupported_grant_type",
            StatusCode::BAD_REQUEST,
            "Supported grant types are authorization_code and refresh_token",
        ))),
    };
    match outcome {
        Ok(response) => {
            state.throttle.record_success(&client);
            // RFC 6749 §5.1: a token response is never to be cached by anything in between.
            (
                [(header::CACHE_CONTROL, "no-store"), (header::PRAGMA, "no-cache")],
                axum::Json(response),
            )
                .into_response()
        }
        Err(Failure::OAuth(refusal)) => {
            if refusal.error == "invalid_grant" {
                state.throttle.record_failure(&client);
            }
            refusal.mcp_response()
        }
        Err(other) => failure(other),
    }
}

/// RFC 7009: 200 whether or not the token existed.
async fn revoke(State(state): State<AppState>, req: Request) -> Response {
    let params = match Params::from_form(req).await {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    match oauth::revoke(&state, params.get("token")).await {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => janus_core::error::ApiError::from(e).into_response(),
    }
}
