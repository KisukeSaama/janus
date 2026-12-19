//! Last line of defence against an upstream that echoes the credential it was given
//! (`SecretRedactor.java`). Only textual, unencoded payloads are examined; headers always are.

use axum::http::{HeaderMap, HeaderValue, header};
use base64::Engine;
use bytes::Bytes;

use crate::media::{self, MediaType};

pub const PLACEHOLDER: &str = "[REDACTED]";

/// Below this, a match says nothing: it is a coincidence, not a leak.
const MIN_LENGTH: usize = 8;

fn replace_all(text: &str, secrets: &[&str]) -> String {
    let mut scrubbed = text.to_string();
    for secret in secrets {
        if secret.encode_utf16().count() < MIN_LENGTH {
            continue;
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
        scrubbed = scrubbed.replace(secret, PLACEHOLDER).replace(&encoded, PLACEHOLDER);
    }
    scrubbed
}

/// The body with every secret removed, or the very same bytes when nothing matched or the body is
/// not text Janus can safely rewrite.
pub fn scrub(body: Bytes, upstream_headers: &HeaderMap, secrets: &[&str]) -> Bytes {
    if body.is_empty() || secrets.is_empty() || !is_inspectable(upstream_headers) {
        return body;
    }
    let text = String::from_utf8_lossy(&body);
    let scrubbed = replace_all(&text, secrets);
    if scrubbed == text { body } else { Bytes::from(scrubbed) }
}

/// The same substitution over every header value about to be returned.
pub fn scrub_headers(headers: &HeaderMap, secrets: &[&str]) -> HeaderMap {
    if secrets.is_empty() || headers.is_empty() {
        return headers.clone();
    }
    let mut out = HeaderMap::with_capacity(headers.len());
    for (name, value) in headers {
        let text = String::from_utf8_lossy(value.as_bytes());
        let scrubbed = replace_all(&text, secrets);
        let value = if scrubbed == text {
            value.clone()
        } else {
            HeaderValue::from_str(&scrubbed).unwrap_or_else(|_| HeaderValue::from_static(PLACEHOLDER))
        };
        out.append(name.clone(), value);
    }
    out
}

/// Text known to be text: a streamed line or a WebSocket text frame.
pub fn scrub_text(text: &str, secrets: &[&str]) -> String {
    if secrets.is_empty() { text.to_string() } else { replace_all(text, secrets) }
}

fn is_inspectable(headers: &HeaderMap) -> bool {
    let Ok(Some(content_type)) = media::content_type(headers) else { return false };
    let subtype = &content_type.subtype;
    let textual = content_type.kind == "text"
        || subtype.contains("json")
        || content_type.compatible_with(&MediaType::of("application", "xml"))
        || subtype.ends_with("+xml")
        || content_type.compatible_with(&MediaType::of("application", "x-www-form-urlencoded"));
    if !textual {
        return false;
    }
    match headers.get(header::CONTENT_ENCODING) {
        None => true,
        Some(v) => v.to_str().map(|e| e.trim().eq_ignore_ascii_case("identity")).unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret() -> String {
        ["sk_", "live_", "test-redaction-value"].concat()
    }

    fn headers(content_type: Option<&str>, encoding: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(c) = content_type {
            h.insert(header::CONTENT_TYPE, HeaderValue::from_str(c).unwrap());
        }
        if let Some(e) = encoding {
            h.insert(header::CONTENT_ENCODING, HeaderValue::from_str(e).unwrap());
        }
        h
    }

    fn run(body: &str, h: &HeaderMap) -> String {
        let s = secret();
        String::from_utf8(scrub(Bytes::from(body.to_string()), h, &[&s]).to_vec()).unwrap()
    }

    #[test]
    fn scrubs_every_value_it_is_given() {
        let body = Bytes::from_static(b"{\"error\":\"bad token upstream-token for client id:s3cret\"}");
        let out = scrub(body, &headers(Some("application/json"), None), &["upstream-token", "id:s3cret"]);
        let out = String::from_utf8(out.to_vec()).unwrap();
        assert!(!out.contains("upstream-token") && !out.contains("id:s3cret") && out.contains(PLACEHOLDER));
    }

    #[test]
    fn removes_secrets_from_textual_bodies() {
        let s = secret();
        let json = headers(Some("application/json"), None);
        let out = run(&format!("{{\"error\":\"invalid key {s}\"}}"), &json);
        assert!(!out.contains(&s) && out.contains(PLACEHOLDER));
        assert!(!run(&format!("token={s}"), &headers(Some("text/plain"), None)).contains(&s));
        let encoded = base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
        assert!(!run(&format!("{{\"seen\":\"{encoded}\"}}"), &json).contains(&encoded));
        let out =
            run(&format!("<error><message>invalid key {s}</message></error>"), &headers(Some("application/xml"), None));
        assert!(!out.contains(&s) && out.contains(PLACEHOLDER));
        assert!(!run(&format!("<entry>{s}</entry>"), &headers(Some("application/atom+xml"), None)).contains(&s));
        assert!(!run(&format!("token={s}"), &headers(Some("application/x-www-form-urlencoded"), None)).contains(&s));
        assert!(
            !run(&format!("{{\"k\":\"{s}\"}}"), &headers(Some("application/vnd.example.v1+json"), None)).contains(&s)
        );
        assert!(!run(&format!("leak {s}"), &headers(Some("application/json"), Some("identity"))).contains(&s));
    }

    #[test]
    fn leaves_what_it_must_not_touch_byte_identical() {
        let s = secret();
        let same = |body: Bytes, h: HeaderMap, secret: &str| {
            let out = scrub(body.clone(), &h, &[secret]);
            assert_eq!(out.as_ptr(), body.as_ptr());
        };
        same(Bytes::from_static(b"{\"ok\":true}"), headers(Some("application/json"), None), &s);
        same(Bytes::from_static(&[0, 1, 2, 3]), headers(Some("application/octet-stream"), None), &s);
        same(Bytes::from(format!("leak {s}")), headers(Some("application/json"), Some("gzip")), &s);
        same(Bytes::from(format!("leak {s}")), headers(None, None), &s);
        same(Bytes::from_static(b"{\"ok\":\"json\"}"), headers(Some("application/json"), None), "json");
        assert!(scrub(Bytes::new(), &headers(Some("application/json"), None), &[&s]).is_empty());
    }

    #[test]
    fn removes_a_secret_echoed_in_a_response_header() {
        let s = secret();
        let mut upstream = HeaderMap::new();
        upstream.insert("x-debug-received-auth", HeaderValue::from_str(&format!("Bearer {s}")).unwrap());
        upstream.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let out = scrub_headers(&upstream, &[&s]);
        let v = out["x-debug-received-auth"].to_str().unwrap();
        assert!(!v.contains(&s) && v.contains(PLACEHOLDER));
        assert_eq!(out[header::CONTENT_TYPE], "application/json");
        let encoded = base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
        let mut echo = HeaderMap::new();
        echo.insert("x-echo", HeaderValue::from_str(&format!("Basic {encoded}")).unwrap());
        assert!(!scrub_headers(&echo, &[&s])["x-echo"].to_str().unwrap().contains(&encoded));
        assert_eq!(scrub_headers(&upstream, &["json"])[header::CONTENT_TYPE], "application/json");
    }
}
