//! `io.janus.oauth`: the token exchange for applications (`POST /oauth/token`, `POST /oauth/revoke`)
//! and the in-memory store of the bearer tokens it issues.

pub mod service;
pub mod store;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use janus_core::http::client_ip::ClientIp;
use janus_core::state::AppState;

use crate::support::{Failure, OAuthError, Params};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
        .route("/oauth/device_authorization", post(device_authorization))
}

/// RFC 8628 §3.1: a service asks to be enrolled, naming itself and nothing else. Throttled like the
/// token endpoint: an unknown identifier is a failed attempt.
async fn device_authorization(State(state): State<AppState>, ClientIp(ip): ClientIp, req: Request) -> Response {
    let agent = req.headers().get(header::USER_AGENT).and_then(|v| v.to_str().ok()).map(str::to_string);
    let params = match Params::from_form(req).await {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let client = format!("oauth:{ip}");
    let blocked_for = state.throttle.blocked_for_seconds(&client);
    if blocked_for > 0 {
        return OAuthError::throttled(blocked_for).token_endpoint_response();
    }
    match crate::enrollment::authorize_device(&state, params.get("client_id"), &ip, agent.as_deref()).await {
        // The device code is the service's bearer for its key: nothing in between may keep it.
        Ok(answer) => {
            ([(header::CACHE_CONTROL, "no-store"), (header::PRAGMA, "no-cache")], axum::Json(answer)).into_response()
        }
        Err(Failure::OAuth(refusal)) => {
            if refusal.status == StatusCode::UNAUTHORIZED {
                state.throttle.record_failure(&client);
            }
            refusal.token_endpoint_response()
        }
        Err(Failure::Api(problem)) => problem.into_response(),
    }
}

/// `OAuthTokenController.token`: form-encoded in, JSON out, RFC 6749 errors.
async fn token(State(state): State<AppState>, ClientIp(ip): ClientIp, req: Request) -> Response {
    let authorization = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(str::to_string);
    let params = match Params::from_form(req).await {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let grant_type = match params.require("grant_type") {
        Ok(g) => g.to_string(),
        Err(e) => return e.into_response(),
    };
    // Namespaced, so a client failing here cannot lock an administrator out of the console.
    let client = format!("oauth:{ip}");
    let blocked_for = state.throttle.blocked_for_seconds(&client);
    if blocked_for > 0 {
        return OAuthError::throttled(blocked_for).token_endpoint_response();
    }

    // RFC 6749 §2.3.1: the Basic header wins over the body.
    let (client_id, client_secret) = match service::basic_credentials(authorization.as_deref()) {
        Some((id, secret)) => (Some(id), Some(secret)),
        None => (params.get("client_id").map(str::to_string), params.get("client_secret").map(str::to_string)),
    };

    let outcome = match grant_type.as_str() {
        "client_credentials" => service::client_credentials(&state, client_id.as_deref(), client_secret.as_deref())
            .await
            .map(|t| axum::Json(t).into_response()),
        "refresh_token" => {
            service::refresh(&state, params.get("refresh_token")).await.map(|t| axum::Json(t).into_response())
        }
        crate::enrollment::DEVICE_GRANT => {
            crate::enrollment::redeem(&state, params.get("device_code"), client_id.as_deref(), &ip).await.map(
                |delivered| {
                    // This response carries the key itself: RFC 6749 §5.1's no-store is not optional here.
                    ([(header::CACHE_CONTROL, "no-store"), (header::PRAGMA, "no-cache")], axum::Json(delivered))
                        .into_response()
                },
            )
        }
        other => Err(Failure::OAuth(OAuthError::new(
            "unsupported_grant_type",
            StatusCode::BAD_REQUEST,
            format!(
                "Supported grant types are client_credentials, refresh_token and {}, not {other}",
                crate::enrollment::DEVICE_GRANT
            ),
        ))),
    };
    match outcome {
        Ok(response) => {
            state.throttle.record_success(&client);
            response
        }
        Err(Failure::OAuth(refusal)) => {
            // A malformed request is a mistake, not an attempt: only refused credentials count.
            if refusal.status == StatusCode::UNAUTHORIZED || refusal.error == "invalid_grant" {
                state.throttle.record_failure(&client);
            }
            refusal.token_endpoint_response()
        }
        Err(Failure::Api(problem)) => problem.into_response(),
    }
}

/// RFC 7009: 200 whether or not the token existed.
async fn revoke(State(state): State<AppState>, req: Request) -> Response {
    let params = match Params::from_form(req).await {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let token = match params.require("token") {
        Ok(t) => t.to_string(),
        Err(e) => return e.into_response(),
    };
    match service::revoke(&state, Some(&token)).await {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => janus_core::error::ApiError::from(e).into_response(),
    }
}
