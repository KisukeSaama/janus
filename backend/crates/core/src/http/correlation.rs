//! One correlation identifier per request (`shared/CorrelationIdFilter.java`). A caller-supplied
//! `X-Correlation-Id` is honoured only when it matches `[A-Za-z0-9._-]{1,80}`; every response
//! carries `X-Janus-Correlation-Id`. Outermost layer, so even a refused URI has one.

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;
use tracing::Instrument;

use crate::context::{self, RequestContext};

pub const REQUEST_HEADER: &str = "x-correlation-id";
pub const RESPONSE_HEADER: &str = "x-janus-correlation-id";

pub fn is_safe(value: &str) -> bool {
    (1..=80).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub async fn correlation(req: Request, next: Next) -> Response {
    let id = req
        .headers()
        .get(REQUEST_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|v| is_safe(v))
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let ctx = RequestContext { correlation_id: id.as_str().into(), path: req.uri().path().into() };
    let span = tracing::info_span!("request", correlationId = %id);
    let mut response = context::scope(ctx, next.run(req).instrument(span)).await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(RESPONSE_HEADER, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_conservative_identifiers_are_honoured() {
        assert!(is_safe("abc-123_x.y"));
        assert!(!is_safe(""));
        assert!(!is_safe("has space"));
        assert!(!is_safe("inject\nme"));
        assert!(!is_safe(&"a".repeat(81)));
        assert!(is_safe(&"a".repeat(80)));
    }
}
