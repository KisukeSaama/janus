//! Refusals before anything reads the path.
//!
//! - [`uri_guard`] (`shared/RequestUriGuardFilter.java`): an empty segment, a dot segment, a
//!   backslash or a control character in the raw path is refused with 400 `path_ambiguous`, so no
//!   two layers can disagree about which path was requested.
//! - [`header_size`]: `server.max-http-request-header-size: 16KB`. Tomcat answered an oversized
//!   head with a bare 400; here it is a 400 `bad_request` problem.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::{ApiError, ErrorCode};
use crate::state::AppState;

pub fn is_ambiguous(path: &str) -> bool {
    if path.is_empty() || path.contains("//") || path.contains('\\') {
        return true;
    }
    if path.split('/').any(|segment| segment == "." || segment == "..") {
        return true;
    }
    path.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

pub async fn uri_guard(req: Request, next: Next) -> Response {
    if is_ambiguous(req.uri().path()) {
        return ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::PathAmbiguous, "The request path is not unambiguous")
            .without_instance()
            .into_response();
    }
    next.run(req).await
}

/// Bytes of the request head as Tomcat counts them, near enough: the request line and every
/// header line with its separators.
pub fn head_size(req: &Request) -> usize {
    let line = req.method().as_str().len() + req.uri().to_string().len() + 12;
    line + req.headers().iter().map(|(k, v)| k.as_str().len() + v.as_bytes().len() + 4).sum::<usize>()
}

pub async fn header_size(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if head_size(&req) > state.config.server.max_header_bytes {
        return ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, "Request header is too large")
            .without_instance()
            .into_response();
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_paths_are_refused() {
        for path in [
            "",
            "//",
            "/api//admin",
            "/api/./admin",
            "/api/../admin",
            "/gateway/x/..",
            "/a\\b",
            "/a\tb",
            "/a b",
            "/a\x7f",
        ] {
            assert!(is_ambiguous(path), "{path:?}");
        }
        for path in ["/", "/api/admin/session", "/gateway/x/a.b/c..d", "/x/%2e%2e/y", "/.well-known/x"] {
            assert!(!is_ambiguous(path), "{path:?}");
        }
    }
}
