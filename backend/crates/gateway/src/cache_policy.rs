//! What a shared cache may store and reuse, read from HTTP's own headers (`CachePolicy.java`), and
//! how stored answers are addressed.

use std::collections::HashMap;
use std::time::SystemTime;

use axum::http::{HeaderMap, StatusCode, header};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::model::Identity;
use crate::path::GatewayPath;

pub const SEPARATOR: char = '\0';

const HEURISTICALLY_CACHEABLE: &[u16] = &[200, 203, 204, 301, 308, 404, 410];
const EXPLICITLY_CACHEABLE: &[u16] = &[200, 203, 204, 300, 301, 302, 307, 308, 404, 410];

/// Where a cache entry is: destination, credential, identity, decoded path, method, and a digest of
/// everything else that varies the answer.
pub fn key(
    provider_id: Uuid,
    credential_id: Uuid,
    identity: Identity,
    method: &str,
    route: &GatewayPath,
    request: &HeaderMap,
    body: Option<&[u8]>,
) -> String {
    let first = |name: &header::HeaderName| crate::headers::first(request, name.as_str()).unwrap_or("").to_string();
    let variant = [
        route.raw_path.clone(),
        route.raw_query.clone().unwrap_or_default(),
        first(&header::ACCEPT),
        first(&header::ACCEPT_LANGUAGE),
        body.map(digest).unwrap_or_default(),
    ]
    .join("|");
    format!(
        "{}{}{SEPARATOR}{method}{SEPARATOR}{}",
        resource_prefix(provider_id, credential_id, identity),
        route.decoded_path,
        digest(variant.as_bytes())
    )
}

pub fn resource_prefix(provider_id: Uuid, credential_id: Uuid, identity: Identity) -> String {
    format!("{provider_id}{SEPARATOR}{credential_id}{SEPARATOR}{}{SEPARATOR}", identity.name())
}

pub fn provider_prefix(provider_id: Uuid) -> String {
    format!("{provider_id}{SEPARATOR}")
}

pub fn credential_token(credential_id: Uuid) -> String {
    format!("{SEPARATOR}{credential_id}{SEPARATOR}")
}

/// Whether a write to `decoded_path` makes the entry at `key` stale: the resource and its members.
pub fn covers(key: &str, resource_prefix: &str, decoded_path: &str) -> bool {
    let Some(rest) = key.strip_prefix(resource_prefix) else { return false };
    let path = rest.split(SEPARATOR).next().unwrap_or(rest);
    let branch = if decoded_path.ends_with('/') { decoded_path.to_string() } else { format!("{decoded_path}/") };
    path == decoded_path || path.starts_with(&branch)
}

fn directives(value: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else { return map };
    for token in value.split(',') {
        let directive = token.trim();
        if directive.is_empty() {
            continue;
        }
        let (name, value) = match directive.split_once('=') {
            Some((n, v)) => (n.trim().to_lowercase(), v.trim().replace('"', "")),
            None => (directive.to_lowercase(), String::new()),
        };
        map.insert(name, value);
    }
    map
}

fn number(value: Option<&str>) -> Option<i64> {
    value.filter(|v| !v.trim().is_empty())?.trim().parse().ok()
}

fn cache_control(headers: &HeaderMap) -> HashMap<String, String> {
    directives(crate::headers::first(headers, header::CACHE_CONTROL.as_str()))
}

pub fn caller_refuses_storage(request: &HeaderMap) -> bool {
    cache_control(request).contains_key("no-store")
}

pub fn caller_refuses_reuse(request: &HeaderMap) -> bool {
    let d = cache_control(request);
    d.contains_key("no-cache") || d.contains_key("no-store") || number(d.get("max-age").map(String::as_str)) == Some(0)
}

pub fn caller_is_conditional(request: &HeaderMap) -> bool {
    [header::IF_NONE_MATCH, header::IF_MODIFIED_SINCE, header::IF_MATCH, header::IF_UNMODIFIED_SINCE, header::RANGE]
        .iter()
        .any(|h| request.contains_key(h))
}

pub fn caller_revalidates_only(request: &HeaderMap) -> bool {
    request.contains_key(header::IF_NONE_MATCH)
        && ![header::IF_MODIFIED_SINCE, header::IF_MATCH, header::IF_UNMODIFIED_SINCE, header::RANGE]
            .iter()
            .any(|h| request.contains_key(h))
}

pub fn matches_etag(if_none_match: Option<&str>, etag: Option<&str>) -> bool {
    let (Some(candidates), Some(etag)) = (if_none_match, etag) else { return false };
    let stored = opaque(etag);
    candidates.split(',').map(str::trim).any(|tag| tag == "*" || (!tag.is_empty() && opaque(tag) == stored))
}

fn opaque(etag: &str) -> &str {
    let tag = etag.trim();
    if tag.len() >= 2 && tag.is_char_boundary(2) && tag[..2].eq_ignore_ascii_case("W/") { &tag[2..] } else { tag }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Storability {
    pub storable: bool,
    pub fresh_seconds: i64,
    pub stale_seconds: i64,
}

impl Storability {
    pub const NO: Storability = Storability { storable: false, fresh_seconds: 0, stale_seconds: 0 };
}

pub fn evaluate(status: StatusCode, upstream: &HeaderMap, provider_ttl_seconds: i64, default_stale_if_error: i64) -> Storability {
    let d = cache_control(upstream);
    if d.contains_key("no-store") || d.contains_key("private") || upstream.contains_key(header::SET_COOKIE) {
        return Storability::NO;
    }
    if vary_names(upstream).iter().any(|v| v == "*") {
        return Storability::NO;
    }
    let stale = if d.contains_key("must-revalidate") || d.contains_key("proxy-revalidate") {
        0
    } else {
        number(d.get("stale-if-error").map(String::as_str)).unwrap_or(default_stale_if_error)
    };
    let explicit = EXPLICITLY_CACHEABLE.contains(&status.as_u16());
    if d.contains_key("no-cache") {
        return if explicit {
            Storability { storable: true, fresh_seconds: 0, stale_seconds: stale }
        } else {
            Storability::NO
        };
    }
    let lifetime = number(d.get("s-maxage").map(String::as_str))
        .or_else(|| number(d.get("max-age").map(String::as_str)))
        .or_else(|| expires_in_seconds(upstream));
    if let Some(lifetime) = lifetime {
        return if lifetime >= 0 && explicit {
            Storability { storable: true, fresh_seconds: lifetime, stale_seconds: stale }
        } else {
            Storability::NO
        };
    }
    if provider_ttl_seconds > 0 && HEURISTICALLY_CACHEABLE.contains(&status.as_u16()) {
        Storability { storable: true, fresh_seconds: provider_ttl_seconds, stale_seconds: stale }
    } else {
        Storability::NO
    }
}

pub fn upstream_age_seconds(upstream: &HeaderMap) -> i64 {
    number(crate::headers::first(upstream, header::AGE.as_str())).filter(|a| *a >= 0).unwrap_or(0)
}

pub fn vary_names(upstream: &HeaderMap) -> Vec<String> {
    upstream
        .get_all(header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter(|n| !n.trim().is_empty())
        .map(|n| n.trim().to_lowercase())
        .collect()
}

fn epoch_seconds(time: SystemTime) -> i64 {
    match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

fn now_seconds() -> i64 {
    epoch_seconds(SystemTime::now())
}

/// `Retry-After` in seconds, in either of its forms; `None` when absent or unreadable.
pub fn retry_after_seconds(headers: &HeaderMap) -> Option<i64> {
    let value = crate::headers::first(headers, header::RETRY_AFTER.as_str())?.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(seconds) = number(Some(value)) {
        return Some(seconds.max(0));
    }
    let until = httpdate::parse_http_date(value).ok()?;
    Some((epoch_seconds(until) - now_seconds()).max(0))
}

fn expires_in_seconds(upstream: &HeaderMap) -> Option<i64> {
    let expires = upstream.get(header::EXPIRES)?;
    let Some(expires) = expires.to_str().ok().and_then(|e| httpdate::parse_http_date(e.trim()).ok()) else {
        // An unparseable Expires means "already expired".
        return Some(0);
    };
    let from = match upstream.get(header::DATE) {
        Some(date) => match date.to_str().ok().and_then(|d| httpdate::parse_http_date(d.trim()).ok()) {
            Some(d) => epoch_seconds(d),
            None => return Some(0),
        },
        None => now_seconds(),
    };
    Some((epoch_seconds(expires) - from).max(0))
}

pub fn digest(value: &[u8]) -> String {
    hex::encode(Sha256::digest(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderName, HeaderValue};

    const STALE: i64 = 300;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (n, v) in pairs {
            h.append(HeaderName::from_bytes(n.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap());
        }
        h
    }

    fn route(path: &str) -> GatewayPath {
        GatewayPath::parse(&format!("/gateway/billing{path}"), "billing", None).unwrap()
    }

    fn ok(h: &[(&str, &str)], ttl: i64) -> Storability {
        evaluate(StatusCode::OK, &headers(h), ttl, STALE)
    }

    #[test]
    fn what_may_be_stored() {
        let s = ok(&[("Cache-Control", "max-age=120")], 0);
        assert!(s.storable);
        assert_eq!((s.fresh_seconds, s.stale_seconds), (120, STALE));
        assert_eq!(ok(&[("Cache-Control", "max-age=10, s-maxage=90")], 0).fresh_seconds, 90);
        assert!(!ok(&[], 0).storable);
        assert_eq!(ok(&[], 60).fresh_seconds, 60);
        assert_eq!(ok(&[("Cache-Control", "max-age=5")], 60).fresh_seconds, 5);
        assert!(!ok(&[("Cache-Control", "private, max-age=600")], 60).storable);
        assert!(!ok(&[("Cache-Control", "no-store")], 60).storable);
        assert!(!ok(&[("Set-Cookie", "session=abc"), ("Cache-Control", "max-age=600")], 60).storable);
        assert!(!ok(&[("Vary", "*"), ("Cache-Control", "max-age=600")], 60).storable);
        let no_cache = ok(&[("Cache-Control", "no-cache")], 600);
        assert!(no_cache.storable);
        assert_eq!(no_cache.fresh_seconds, 0);
        assert_eq!(ok(&[("Cache-Control", "max-age=30, must-revalidate")], 0).stale_seconds, 0);
        assert_eq!(ok(&[("Cache-Control", "max-age=30, stale-if-error=60")], 0).stale_seconds, 60);
        let h = headers(&[("Cache-Control", "max-age=600")]);
        assert!(!evaluate(StatusCode::INTERNAL_SERVER_ERROR, &h, 60, STALE).storable);
        assert!(!evaluate(StatusCode::TOO_MANY_REQUESTS, &h, 60, STALE).storable);
        assert!(evaluate(StatusCode::NOT_FOUND, &headers(&[("Cache-Control", "max-age=30")]), 0, STALE).storable);
        let past = ok(&[("Date", "Wed, 21 Oct 2015 07:28:00 GMT"), ("Expires", "Wed, 21 Oct 2015 07:28:00 GMT")], 60);
        assert!(past.storable);
        assert_eq!(past.fresh_seconds, 0);
    }

    #[test]
    fn what_the_caller_asked_for() {
        assert!(caller_refuses_reuse(&headers(&[("Cache-Control", "no-cache")])));
        assert!(caller_refuses_reuse(&headers(&[("Cache-Control", "max-age=0")])));
        assert!(!caller_refuses_reuse(&headers(&[("Cache-Control", "max-age=60")])));
        assert!(!caller_refuses_reuse(&HeaderMap::new()));
        assert!(caller_refuses_storage(&headers(&[("Cache-Control", "no-store")])));
        assert!(!caller_refuses_storage(&headers(&[("Cache-Control", "no-cache")])));
        assert!(caller_is_conditional(&headers(&[("If-None-Match", "\"v1\"")])));
        assert!(caller_is_conditional(&headers(&[("Range", "bytes=0-10")])));
        assert!(!caller_is_conditional(&headers(&[("Accept", "application/json")])));
        assert!(matches_etag(Some("W/\"v1\", \"v2\""), Some("\"v1\"")));
        assert!(!matches_etag(Some("\"v3\""), Some("\"v1\"")));
    }

    #[test]
    fn addressing() {
        let p = Uuid::new_v4();
        let c = Uuid::new_v4();
        let none = HeaderMap::new();
        let k = |cred, m: &str, r: &GatewayPath, h: &HeaderMap| key(p, cred, Identity::App, m, r, h, None);
        assert_ne!(
            k(c, "GET", &route("/v1/orders"), &none),
            k(Uuid::new_v4(), "GET", &route("/v1/orders"), &none)
        );
        let json = headers(&[("Accept", "application/json")]);
        let xml = headers(&[("Accept", "application/xml")]);
        let plain = GatewayPath::parse("/gateway/billing/v1/orders", "billing", None).unwrap();
        let filtered = GatewayPath::parse("/gateway/billing/v1/orders", "billing", Some("status=open")).unwrap();
        assert_ne!(k(c, "GET", &plain, &json), k(c, "GET", &filtered, &json));
        assert_ne!(k(c, "GET", &plain, &json), k(c, "GET", &plain, &xml));
        assert_ne!(k(c, "GET", &plain, &none), k(c, "HEAD", &plain, &none));

        let prefix = resource_prefix(p, c, Identity::App);
        let collection = k(c, "GET", &route("/v1/orders"), &none);
        let member = k(c, "GET", &route("/v1/orders/42"), &none);
        let neighbour = k(c, "GET", &route("/v1/orders-archive"), &none);
        assert!(covers(&collection, &prefix, "/v1/orders"));
        assert!(covers(&member, &prefix, "/v1/orders"));
        assert!(!covers(&neighbour, &prefix, "/v1/orders"));
        assert!(!covers(&collection, &prefix, "/v1/orders/42"));
        assert!(!covers(&collection, &resource_prefix(p, Uuid::new_v4(), Identity::App), "/v1/orders"));
    }

    #[test]
    fn upstream_signals() {
        assert_eq!(retry_after_seconds(&headers(&[("Retry-After", "30")])), Some(30));
        assert_eq!(retry_after_seconds(&HeaderMap::new()), None);
        assert_eq!(retry_after_seconds(&headers(&[("Retry-After", "soon")])), None);
        assert_eq!(retry_after_seconds(&headers(&[("Retry-After", "Wed, 21 Oct 2015 07:28:00 GMT")])), Some(0));
        assert_eq!(upstream_age_seconds(&headers(&[("Age", "42")])), 42);
        assert_eq!(upstream_age_seconds(&headers(&[("Age", "-1")])), 0);
        assert_eq!(upstream_age_seconds(&HeaderMap::new()), 0);
        assert_eq!(vary_names(&headers(&[("Vary", "Accept, Accept-Language")])), ["accept", "accept-language"]);
    }
}
