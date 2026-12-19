//! Security response headers.
//!
//! Every response carries what nginx added in front of both surfaces in the Java deployment (its
//! `security-headers.conf`, now gone): HSTS, nosniff, `X-Frame-Options: DENY`, no referrer, the
//! permissions policy, COOP/CORP, `X-Robots-Tag` and the console's CSP. Backend-owned paths
//! additionally carry Spring Security's defaults (no-cache trio, `X-XSS-Protection: 0`), and the
//! admin chain replaces the CSP with its own `default-src 'none'; frame-ancestors 'none'`. A header
//! the handler already set (a relayed upstream `Cache-Control`, say) is left alone, as Spring's
//! writers leave it.

use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use axum::middleware::Next;
use axum::response::Response;

use super::chains::{Chain, chain_for};

pub const CONSOLE_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; object-src 'none'";
pub const ADMIN_CSP: &str = "default-src 'none'; frame-ancestors 'none'";
pub const PERMISSIONS_POLICY: &str = "geolocation=(), camera=(), microphone=(), payment=()";

fn set_default(headers: &mut HeaderMap, name: HeaderName, value: &'static str) {
    if !headers.contains_key(&name) {
        headers.insert(name, HeaderValue::from_static(value));
    }
}

pub fn apply(chain: Chain, headers: &mut HeaderMap) {
    set_default(headers, header::STRICT_TRANSPORT_SECURITY, "max-age=31536000; includeSubDomains");
    set_default(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set_default(headers, header::X_FRAME_OPTIONS, "DENY");
    set_default(headers, header::REFERRER_POLICY, "no-referrer");
    set_default(headers, HeaderName::from_static("permissions-policy"), PERMISSIONS_POLICY);
    set_default(headers, HeaderName::from_static("cross-origin-opener-policy"), "same-origin");
    set_default(headers, HeaderName::from_static("cross-origin-resource-policy"), "same-origin");
    set_default(headers, HeaderName::from_static("x-robots-tag"), "noindex, nofollow, noarchive, nosnippet");
    if chain == Chain::Admin {
        headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(ADMIN_CSP));
    } else {
        set_default(headers, header::CONTENT_SECURITY_POLICY, CONSOLE_CSP);
    }
    if chain != Chain::Console {
        if !headers.contains_key(header::CACHE_CONTROL)
            && !headers.contains_key(header::EXPIRES)
            && !headers.contains_key(header::PRAGMA)
        {
            headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-cache, no-store, max-age=0, must-revalidate"),
            );
            headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
            headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
        }
        set_default(headers, HeaderName::from_static("x-xss-protection"), "0");
    }
}

pub async fn security_headers(req: Request, next: Next) -> Response {
    let chain = chain_for(req.uri().path());
    let mut response = next.run(req).await;
    apply(chain, response.headers_mut());
    response
}
