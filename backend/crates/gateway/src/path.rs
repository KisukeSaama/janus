//! The caller-supplied part of a gateway URL (`GatewayPath.java`) and the shape it shares with other
//! calls to the same endpoint (`RouteTemplate.java`).
//!
//! The request is forwarded with its original encoding; everything Janus decides for itself is
//! decided on the decoded form. Encoded separators are refused, because with them the two forms
//! disagree about where segments begin.

use axum::http::StatusCode;
use janus_core::error::ErrorCode;
use url::Url;

use crate::failure::Failure;

/// Characters that must appear percent-encoded in a URI.
const FORBIDDEN_RAW_LITERALS: &str = " \"<>{}|\\^`";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayPath {
    /// Exactly as received, still percent-encoded.
    pub raw_path: String,
    /// After percent-decoding: the form Janus keys and audits on.
    pub decoded_path: String,
    /// The query string as received.
    pub raw_query: Option<String>,
}

fn unsafe_path() -> Failure {
    Failure::denied(StatusCode::BAD_REQUEST, ErrorCode::PathInvalid, "Unsafe gateway path")
}

impl GatewayPath {
    /// `request_uri` is the request's raw path; `slug` the destination it names.
    pub fn parse(request_uri: &str, slug: &str, query: Option<&str>) -> Result<Self, Failure> {
        let prefix = format!("/gateway/{slug}");
        let Some(rest) = request_uri.strip_prefix(&prefix) else { return Err(unsafe_path()) };
        let raw_path = if rest.is_empty() { "/".to_string() } else { rest.to_string() };
        if !raw_path.starts_with('/') || raw_path.contains("//") {
            return Err(unsafe_path());
        }
        reject_unsafe_raw(&raw_path)?;
        let decoded_path = percent_decode(&raw_path)?;
        reject_unsafe_decoded(&decoded_path)?;
        if decoded_path.contains("//") || has_traversal_segment(&decoded_path) {
            return Err(unsafe_path());
        }
        if let Some(q) = query {
            reject_unsafe_raw(q)?;
        }
        Ok(Self { raw_path, decoded_path, raw_query: query.map(str::to_string) })
    }

    /// Joins this path onto a provider base URL, keeping exactly one slash at the boundary.
    pub fn to_target(&self, base_url: &str) -> Result<Url, Failure> {
        let mut url = Url::parse(base_url.trim()).map_err(|_| unsafe_path())?;
        let base_path = url.path().trim_end_matches('/').to_string();
        url.set_path(&format!("{base_path}{}", self.raw_path));
        url.set_query(self.raw_query.as_deref());
        url.set_fragment(None);
        Ok(url)
    }
}

fn reject_unsafe_raw(value: &str) -> Result<(), Failure> {
    if value.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f || FORBIDDEN_RAW_LITERALS.contains(c)) {
        return Err(unsafe_path());
    }
    Ok(())
}

fn reject_unsafe_decoded(value: &str) -> Result<(), Failure> {
    if value.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f || c == '\\') {
        return Err(unsafe_path());
    }
    Ok(())
}

fn has_traversal_segment(path: &str) -> bool {
    path.split('/').any(|s| s == ".." || s == ".")
}

/// Decodes `%XX` escapes as UTF-8; `+` stays a plus, and an encoded separator is refused.
fn percent_decode(value: &str) -> Result<String, Failure> {
    if !value.contains('%') {
        return Ok(value.to_string());
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if i + 2 >= bytes.len() {
            return Err(unsafe_path());
        }
        let hex = |b: u8| (b as char).to_digit(16);
        let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) else { return Err(unsafe_path()) };
        let octet = (high * 16 + low) as u8;
        if octet == b'/' || octet == b'\\' || octet == 0 {
            return Err(Failure::denied(
                StatusCode::BAD_REQUEST,
                ErrorCode::PathInvalid,
                "Encoded path separators are not accepted",
            ));
        }
        out.push(octet);
        i += 3;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

const MAX_TEMPLATE_SEGMENTS: usize = 8;

/// A path reduced to the shape it shares with every other call to the same endpoint: a segment
/// carrying a digit or longer than sixteen characters is an identifier, except a version (`v2`).
pub fn route_template(decoded_path: Option<&str>) -> String {
    let Some(path) = decoded_path.filter(|p| !p.is_empty() && *p != "/") else { return "/".to_string() };
    let mut template = String::with_capacity(path.len());
    let mut segments = 0;
    for segment in path.split('/') {
        if segment.is_empty() {
            continue;
        }
        segments += 1;
        if segments > MAX_TEMPLATE_SEGMENTS {
            template.push_str("/…");
            break;
        }
        template.push('/');
        if identifier(segment) {
            template.push('*');
        } else {
            template.push_str(&segment.to_lowercase());
        }
    }
    if template.is_empty() { "/".to_string() } else { template }
}

fn identifier(segment: &str) -> bool {
    let version = segment.len() >= 2
        && segment.as_bytes()[0].eq_ignore_ascii_case(&b'v')
        && segment[1..].bytes().all(|b| b.is_ascii_digit());
    if version {
        return false;
    }
    segment.encode_utf16().count() > 16 || segment.bytes().any(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(uri: &str) -> Result<GatewayPath, Failure> {
        GatewayPath::parse(uri, "example", None)
    }

    fn refused(uri: &str) -> bool {
        parse(uri).is_err()
    }

    #[test]
    fn extracts_the_path_that_follows_the_slug() {
        let p = parse("/gateway/example/v1/customers/42").unwrap();
        assert_eq!(p.raw_path, "/v1/customers/42");
        assert_eq!(p.decoded_path, "/v1/customers/42");
        assert_eq!(parse("/gateway/example").unwrap().decoded_path, "/");
    }

    #[test]
    fn decodes_for_authorization_and_keeps_the_raw_form() {
        let p = parse("/gateway/example/v1/customers/john%20doe").unwrap();
        assert_eq!(p.raw_path, "/v1/customers/john%20doe");
        assert_eq!(p.decoded_path, "/v1/customers/john doe");
        assert_eq!(parse("/gateway/example/v1/caf%C3%A9").unwrap().decoded_path, "/v1/café");
        assert_eq!(parse("/gateway/example/v1/%61dmin").unwrap().decoded_path, "/v1/admin");
    }

    #[test]
    fn refuses_what_could_be_read_two_ways() {
        assert!(refused("/gateway/example/v1/a%2F..%2Fadmin"));
        assert!(refused("/gateway/example/v1/a%5Cadmin"));
        assert!(refused("/gateway/example/v1/../admin"));
        assert!(refused("/gateway/example/v1/./admin"));
        assert!(refused("/gateway/example/v1/%2e%2e/admin"));
        assert!(refused("/gateway/example//v1"));
        assert!(refused("/gateway/example/v1/%00"));
        assert!(refused("/gateway/example/v1/%0d%0aX-Injected:%20yes"));
        assert!(refused("/gateway/example/v1/{id}"));
        assert!(refused("/gateway/example/v1/%zz"));
        assert!(refused("/gateway/example/v1/%4"));
        assert!(GatewayPath::parse("/gateway/%65xample/v1", "example", None).is_err());
        assert!(GatewayPath::parse("/gateway/example/v1", "example", Some("q=a b")).is_err());
        let e = parse("/gateway/example/v1/a%2Fb").unwrap_err();
        assert_eq!(e.code(), ErrorCode::PathInvalid);
    }

    #[test]
    fn the_target_keeps_the_original_encoding_and_appends_to_the_base_path() {
        let p = GatewayPath::parse("/gateway/example/v1/john%20doe", "example", Some("page=2&q=a%20b")).unwrap();
        assert_eq!(
            p.to_target("https://api.example.com/base").unwrap().as_str(),
            "https://api.example.com/base/v1/john%20doe?page=2&q=a%20b"
        );
        let p = parse("/gateway/example/movie/popular").unwrap();
        assert_eq!(
            p.to_target("https://api.themoviedb.org/3/").unwrap().as_str(),
            "https://api.themoviedb.org/3/movie/popular"
        );
        let p = parse("/gateway/example/v1/items").unwrap();
        assert_eq!(p.to_target("https://api.example.com").unwrap().as_str(), "https://api.example.com/v1/items");
    }

    // --- RouteTemplateTest ---

    fn t(p: &str) -> String {
        route_template(Some(p))
    }

    #[test]
    fn templates_keep_endpoint_names_and_reduce_identifiers() {
        assert_eq!(t("/me/playlists"), "/me/playlists");
        assert_eq!(t("/search"), "/search");
        assert_eq!(t("/playlists/3cEYpjA9oz9GiPac4AsH4n"), "/playlists/*");
        assert_eq!(t("/channels/1071234567890123456/messages"), "/channels/*/messages");
        assert_eq!(t("/orders/42"), "/orders/*");
        assert_eq!(t("/users/f81d4fae-7dec-11d0-a765-00a0c91e6bf6"), "/users/*");
        assert_eq!(t("/v1/tracks"), "/v1/tracks");
        assert_eq!(t("/v10/guilds/1071234567890123456"), "/v10/guilds/*");
        assert_eq!(t("/playlists/3cEYpjA9oz9GiPac4AsH4n/tracks"), t("/playlists/6Qs4SXO9dwPj5GKvFOSXuI/tracks"));
        assert_ne!(t("/me/playlists"), t("/me/albums"));
        assert_eq!(t("/Me/Playlists"), t("/me/playlists/"));
    }

    #[test]
    fn templates_treat_the_root_alike_and_stop_after_eight_segments() {
        assert_eq!(t("/"), "/");
        assert_eq!(t(""), "/");
        assert_eq!(route_template(None), "/");
        let deep = t("/a/b/c/d/e/f/g/h/i/j/k");
        assert!(deep.ends_with('…'));
        assert!(deep.split('/').count() < 11);
    }
}
