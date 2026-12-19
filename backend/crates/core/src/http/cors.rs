//! CORS as Spring's `CorsFilter` + `DefaultCorsProcessor` applied it, for the two configurations:
//!
//! - [`CorsPolicy::admin`] on `/api/admin/**` (`SecurityConfig.corsConfigurationSource`): only the
//!   configured console origins, GET/POST/PUT/DELETE/OPTIONS, three request headers, exposes the
//!   correlation id, no credentials, max age 3600.
//! - [`CorsPolicy::gateway`] on `/gateway/**`, `/oauth/**`, `/.well-known/**`
//!   (`GatewayCorsConfigurationSource`): any origin, echoed, never `*`; no credentials, so a page on
//!   another origin cannot make a browser attach the console cookie.

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

#[derive(Debug, Clone)]
pub enum Origins {
    Any,
    List(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct CorsPolicy {
    pub origins: Origins,
    pub methods: Vec<&'static str>,
    pub allowed_headers: Vec<&'static str>,
    pub exposed_headers: Vec<&'static str>,
    pub max_age: u64,
}

pub const GATEWAY_EXPOSED: [&str; 8] = [
    "X-Janus-Correlation-Id",
    "X-Janus-Cache",
    "X-Janus-RateLimit-Limit",
    "X-Janus-RateLimit-Remaining",
    "X-Janus-RateLimit-Reset",
    "X-Janus-Upstream-Attempts",
    "Retry-After",
    "Age",
];

impl CorsPolicy {
    pub fn admin(origins: &[String]) -> Self {
        Self {
            origins: Origins::List(origins.iter().map(|o| o.trim().trim_end_matches('/').to_string()).collect()),
            methods: vec!["GET", "POST", "PUT", "DELETE", "OPTIONS"],
            allowed_headers: vec!["Authorization", "Content-Type", "X-Correlation-Id"],
            exposed_headers: vec!["X-Janus-Correlation-Id"],
            max_age: 3600,
        }
    }

    pub fn gateway() -> Self {
        Self {
            origins: Origins::Any,
            methods: vec!["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"],
            allowed_headers: vec![
                "Authorization",
                "Content-Type",
                "Accept",
                "Accept-Language",
                "If-None-Match",
                "If-Modified-Since",
                "X-Correlation-Id",
                "X-Janus-Application-Id",
                "X-Janus-Api-Key",
            ],
            exposed_headers: GATEWAY_EXPOSED.to_vec(),
            max_age: 600,
        }
    }
}

/// What the CORS step decided.
pub enum CorsOutcome {
    /// Carry on; add these headers to whatever the request is answered with.
    Continue(HeaderMap),
    /// The chain ends here with this response (a preflight, or a refusal).
    Respond(Response),
}

/// `CorsUtils.isPreFlightRequest`.
pub fn is_preflight(method: &Method, headers: &HeaderMap) -> bool {
    method == Method::OPTIONS
        && headers.contains_key(header::ORIGIN)
        && headers.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
}

/// `CorsUtils.isCorsRequest`: an `Origin` that differs from the request's own scheme, host, port.
pub fn is_cors_request(headers: &HeaderMap, secure: bool) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return false };
    let Ok(origin) = url::Url::parse(origin) else { return true };
    let scheme = if secure { "https" } else { "http" };
    let default_port = |s: &str| if s == "https" { 443 } else { 80 };
    let host_header = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    let (host, port) = split_host(host_header);
    let port = port.unwrap_or(default_port(scheme));
    let origin_port = origin.port().unwrap_or(default_port(origin.scheme()));
    !(origin.scheme() == scheme
        && origin.host_str().is_some_and(|h| h.eq_ignore_ascii_case(host))
        && origin_port == port)
}

fn split_host(host: &str) -> (&str, Option<u16>) {
    if let Some(rest) = host.strip_prefix('[')
        && let Some((h, tail)) = rest.split_once(']')
    {
        return (h, tail.strip_prefix(':').and_then(|p| p.parse().ok()));
    }
    match host.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => (h, p.parse().ok()),
        _ => (host, None),
    }
}

fn vary() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.append(header::VARY, HeaderValue::from_static("Origin"));
    h.append(header::VARY, HeaderValue::from_static("Access-Control-Request-Method"));
    h.append(header::VARY, HeaderValue::from_static("Access-Control-Request-Headers"));
    h
}

fn reject(mut headers: HeaderMap) -> CorsOutcome {
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain;charset=UTF-8"));
    CorsOutcome::Respond((StatusCode::FORBIDDEN, headers, "Invalid CORS request").into_response())
}

/// Runs the CORS step for a chain. `policy` is `None` on a path of that chain no configuration
/// covers: a preflight is then still ended (empty 200), as `CorsFilter` did.
pub fn process(policy: Option<&CorsPolicy>, method: &Method, headers: &HeaderMap, secure: bool) -> CorsOutcome {
    let mut out = vary();
    let preflight = is_preflight(method, headers);
    let Some(policy) = policy.filter(|_| is_cors_request(headers, secure)) else {
        return if preflight {
            CorsOutcome::Respond((StatusCode::OK, out).into_response())
        } else {
            CorsOutcome::Continue(out)
        };
    };
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or("");
    let origin_allowed = match &policy.origins {
        Origins::Any => true,
        Origins::List(list) => list.iter().any(|o| o.eq_ignore_ascii_case(origin.trim_end_matches('/'))),
    };
    if !origin_allowed {
        return reject(out);
    }
    let asked_method = if preflight {
        headers
            .get(header::ACCESS_CONTROL_REQUEST_METHOD)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .trim()
            .to_string()
    } else {
        method.as_str().to_string()
    };
    if !policy.methods.iter().any(|m| m.eq_ignore_ascii_case(&asked_method)) {
        return reject(out);
    }
    let mut granted_headers = Vec::new();
    if preflight {
        let asked: Vec<String> = headers
            .get_all(header::ACCESS_CONTROL_REQUEST_HEADERS)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
            .collect();
        for h in asked {
            if !policy.allowed_headers.iter().any(|a| a.eq_ignore_ascii_case(&h)) {
                return reject(out);
            }
            granted_headers.push(h);
        }
    }
    if let Ok(v) = HeaderValue::from_str(origin) {
        out.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
    }
    if preflight {
        out.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_str(&policy.methods.join(",")).unwrap());
        if !granted_headers.is_empty()
            && let Ok(v) = HeaderValue::from_str(&granted_headers.join(", "))
        {
            out.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, v);
        }
        out.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from(policy.max_age));
    }
    if !policy.exposed_headers.is_empty() {
        out.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_str(&policy.exposed_headers.join(", ")).unwrap(),
        );
    }
    if preflight { CorsOutcome::Respond((StatusCode::OK, out).into_response()) } else { CorsOutcome::Continue(out) }
}

/// Adds the headers a [`CorsOutcome::Continue`] carried to the final response.
pub fn finish(response: &mut Response, cors: HeaderMap) {
    let headers = response.headers_mut();
    let mut last = None;
    for (name, value) in cors {
        let name = name.or(last.clone());
        if let Some(name) = name {
            if name == header::VARY {
                headers.append(name.clone(), value);
            } else if !headers.contains_key(&name) {
                headers.insert(name.clone(), value);
            }
            last = Some(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        h
    }

    fn respond(outcome: CorsOutcome) -> Response {
        match outcome {
            CorsOutcome::Respond(r) => r,
            CorsOutcome::Continue(_) => panic!("expected a response"),
        }
    }

    #[test]
    fn same_origin_is_not_cors() {
        let h = headers(&[("origin", "https://janus.example"), ("host", "janus.example")]);
        assert!(!is_cors_request(&h, true));
        assert!(is_cors_request(&h, false));
        let h = headers(&[("origin", "http://localhost:5173"), ("host", "localhost:8080")]);
        assert!(is_cors_request(&h, false));
    }

    #[test]
    fn admin_preflight_from_the_console_is_answered() {
        let policy = CorsPolicy::admin(&["http://localhost:5173".into()]);
        let h = headers(&[
            ("origin", "http://localhost:5173"),
            ("host", "localhost:8080"),
            ("access-control-request-method", "PUT"),
            ("access-control-request-headers", "content-type, x-correlation-id"),
        ]);
        let r = respond(process(Some(&policy), &Method::OPTIONS, &h, false));
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()["access-control-allow-origin"], "http://localhost:5173");
        assert_eq!(r.headers()["access-control-allow-methods"], "GET,POST,PUT,DELETE,OPTIONS");
        assert_eq!(r.headers()["access-control-allow-headers"], "content-type, x-correlation-id");
        assert_eq!(r.headers()["access-control-max-age"], "3600");
        assert!(r.headers().get("access-control-allow-credentials").is_none());
    }

    #[test]
    fn foreign_origins_and_headers_are_refused() {
        let policy = CorsPolicy::admin(&["http://localhost:5173".into()]);
        let h = headers(&[("origin", "https://evil.example"), ("host", "localhost:8080")]);
        assert_eq!(respond(process(Some(&policy), &Method::POST, &h, false)).status(), StatusCode::FORBIDDEN);
        let h = headers(&[
            ("origin", "http://localhost:5173"),
            ("host", "localhost:8080"),
            ("access-control-request-method", "GET"),
            ("access-control-request-headers", "x-janus-api-key"),
        ]);
        assert_eq!(respond(process(Some(&policy), &Method::OPTIONS, &h, false)).status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn gateway_echoes_any_origin_and_exposes_its_headers() {
        let policy = CorsPolicy::gateway();
        let h = headers(&[("origin", "https://app.example"), ("host", "janus.example")]);
        let CorsOutcome::Continue(out) = process(Some(&policy), &Method::GET, &h, true) else { panic!() };
        assert_eq!(out["access-control-allow-origin"], "https://app.example");
        assert!(out["access-control-expose-headers"].to_str().unwrap().contains("X-Janus-RateLimit-Remaining"));
        let CorsOutcome::Continue(out) = process(Some(&policy), &Method::GET, &headers(&[]), true) else { panic!() };
        assert!(out.get("access-control-allow-origin").is_none());
        assert_eq!(out.get_all("vary").iter().count(), 3);
    }
}
