//! Which headers cross the boundary in each direction (`HeaderPolicy.java`), and the headers Janus
//! itself speaks in. The `X-Janus-` namespace is reserved both ways: only Janus states what it
//! decided.

use axum::http::HeaderMap;

pub const CACHE_HEADER: &str = "x-janus-cache";
pub const IDENTITY_HEADER: &str = "x-janus-identity";
pub const LIMIT_HEADER: &str = "x-janus-ratelimit-limit";
pub const REMAINING_HEADER: &str = "x-janus-ratelimit-remaining";
pub const RESET_HEADER: &str = "x-janus-ratelimit-reset";
pub const ATTEMPTS_HEADER: &str = "x-janus-upstream-attempts";
pub const GRAPHQL_ERRORS_HEADER: &str = "x-janus-graphql-errors";
pub const TRANSFORM_HEADER: &str = "x-janus-transform";
pub const APP_HEADER: &str = "x-janus-application-id";
pub const KEY_HEADER: &str = "x-janus-api-key";
/// What every upstream call carries, so the provider's logs can be matched to Janus's.
pub const CORRELATION_REQUEST_HEADER: &str = "x-correlation-id";

const JANUS_PREFIX: &str = "x-janus-";

const BLOCKED_REQUEST: &[&str] = &[
    "host",
    "authorization",
    "proxy-authorization",
    "cookie",
    "connection",
    "keep-alive",
    "proxy-connection",
    "content-length",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "accept-encoding",
    "via",
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-forwarded-port",
    "x-real-ip",
    "x-correlation-id",
    // Describes the hop into Janus and says nothing true about the hop out of it.
    "origin",
];

const BLOCKED_RESPONSE: &[&str] = &[
    "set-cookie",
    "set-cookie2",
    "authorization",
    "proxy-authorization",
    "www-authenticate",
    "proxy-authenticate",
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "trailer",
    "te",
    "upgrade",
    "content-length",
    // The upstream's own CORS answer: Janus states its own, and two of these break a browser.
    "access-control-allow-origin",
    "access-control-allow-credentials",
    "access-control-allow-methods",
    "access-control-allow-headers",
    "access-control-expose-headers",
    "access-control-max-age",
];

pub fn is_request_header_forwarded(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !lower.starts_with(JANUS_PREFIX) && !BLOCKED_REQUEST.contains(&lower.as_str())
}

pub fn is_response_header_returned(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !lower.starts_with(JANUS_PREFIX) && !BLOCKED_RESPONSE.contains(&lower.as_str())
}

/// The caller's headers as they may travel upstream, before the credential is injected.
pub fn forwarded(request: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in request {
        if is_request_header_forwarded(name.as_str()) {
            out.append(name.clone(), value.clone());
        }
    }
    out
}

/// The upstream's headers as they may be returned.
pub fn filter_response(upstream: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in upstream {
        if is_response_header_returned(name.as_str()) {
            out.append(name.clone(), value.clone());
        }
    }
    out
}

/// Every value of `name`, joined with commas (`String.join(",", headers.getOrEmpty(name))`).
pub fn joined(headers: &HeaderMap, name: &str) -> String {
    headers
        .get_all(name)
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .collect::<Vec<_>>()
        .join(",")
}

/// The first value of `name` as text.
pub fn first<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn janus_and_caller_credentials_never_reach_the_upstream() {
        for name in ["X-Janus-Api-Key", "x-janus-application-id", "Authorization", "Cookie", "Proxy-Authorization"] {
            assert!(!is_request_header_forwarded(name), "{name}");
        }
        assert!(!is_request_header_forwarded("X-Janus-Correlation-Id"));
        assert!(!is_request_header_forwarded("x-janus-anything"));
    }

    #[test]
    fn hop_by_hop_and_inbound_hop_headers_are_not_forwarded() {
        for name in [
            "Connection",
            "Keep-Alive",
            "Proxy-Connection",
            "TE",
            "Trailer",
            "Transfer-Encoding",
            "Upgrade",
            "Expect",
            "Content-Length",
            "Host",
            "Accept-Encoding",
            "Via",
            "Forwarded",
            "X-Forwarded-For",
            "X-Forwarded-Host",
            "X-Forwarded-Proto",
            "X-Forwarded-Port",
            "X-Real-IP",
            "X-Correlation-Id",
        ] {
            assert!(!is_request_header_forwarded(name), "expected {name} to be dropped");
        }
        for name in ["Accept", "Content-Type", "If-None-Match"] {
            assert!(is_request_header_forwarded(name));
        }
    }

    fn map(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (n, v) in pairs {
            h.append(*n, HeaderValue::from_static(v));
        }
        h
    }

    fn names(h: &HeaderMap) -> Vec<String> {
        h.keys().map(|k| k.as_str().to_string()).collect()
    }

    #[test]
    fn upstream_authentication_session_and_janus_headers_are_not_returned() {
        let upstream = map(&[
            ("set-cookie", "session=abc"),
            ("www-authenticate", "Basic realm=\"upstream\""),
            ("authorization", "Bearer leaked"),
            ("proxy-authenticate", "Basic"),
            ("content-type", "application/json"),
            ("etag", "\"v1\""),
        ]);
        assert_eq!(names(&filter_response(&upstream)), ["content-type", "etag"]);
        let forged = map(&[
            ("x-janus-ratelimit-remaining", "999999"),
            ("x-janus-upstream-attempts", "1"),
            ("x-janus-cache", "HIT"),
            ("x-janus-correlation-id", "somebody-elses"),
            ("content-type", "application/json"),
        ]);
        assert_eq!(names(&filter_response(&forged)), ["content-type"]);
        assert!(filter_response(&map(&[("content-length", "512")])).is_empty());
    }
}
