//! The HTTP stack every request goes through, outermost first:
//!
//! 1. [`correlation`] — correlation id, task-local context, `X-Janus-Correlation-Id`
//! 2. [`client_ip`] — the client address and scheme (RemoteIpValve)
//! 3. [`headers`] — security response headers
//! 4. [`guard::header_size`] — 16 KB request head
//! 5. [`guard::uri_guard`] — ambiguous paths
//! 6. [`rate_limit`] — per-address ceiling
//! 7. [`chains`] — the security chain for the path (gateway / oauth / mcp / admin / console)
//! 8. the router: every module's routes, then the fallbacks (404/405 problems on backend paths,
//!    the static console elsewhere)
//!
//! [`app`] assembles it.

pub mod admin;
pub mod chains;
pub mod client_ip;
pub mod correlation;
pub mod cors;
pub mod guard;
pub mod headers;
pub mod rate_limit;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{Method, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use tower::ServiceExt;

use crate::error::{ApiError, ErrorCode};
use crate::state::AppState;

/// The whole application: `routes` (every module merged, plus core's own) behind the stack above.
/// `console` serves every path the backend does not own; `None` answers those with 404.
pub fn app(state: AppState, routes: Router<AppState>, console: Option<Router>) -> Router {
    let max_json = state.config.server.max_json_bytes;
    routes
        .merge(crate::health::routes())
        .merge(crate::auth::routes::routes())
        .fallback(move |req: Request| fallback(req, console.clone()))
        .method_not_allowed_fallback(method_not_allowed)
        .layer(from_fn_with_state(state.clone(), chains::dispatch))
        .layer(from_fn_with_state(state.clone(), rate_limit::client_rate_limit))
        .layer(from_fn(guard::uri_guard))
        .layer(from_fn_with_state(state.clone(), guard::header_size))
        .layer(from_fn(headers::security_headers))
        .layer(from_fn_with_state(state.clone(), client_ip::resolve_client))
        .layer(from_fn(correlation::correlation))
        .layer(DefaultBodyLimit::max(max_json))
        .with_state(state)
}

/// 404 `not_found` on backend paths (`NoResourceFoundException`), the console elsewhere.
async fn fallback(req: Request, console: Option<Router>) -> Response {
    if chains::is_backend_path(req.uri().path()) {
        return not_found().into_response();
    }
    match console {
        Some(console) => console.oneshot(req).await.unwrap_or_else(|never| match never {}),
        None => not_found().into_response(),
    }
}

pub fn not_found() -> ApiError {
    ApiError::not_found("The requested resource does not exist")
}

async fn method_not_allowed(method: Method) -> ApiError {
    ApiError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        ErrorCode::MethodNotSupported,
        format!("This endpoint does not support {method}"),
    )
}
