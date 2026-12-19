//! CSRF exactly as the admin chain configured it: `CookieCsrfTokenRepository.withHttpOnlyFalse()`
//! with the plain `CsrfTokenRequestAttributeHandler`.
//!
//! - The token lives in the readable cookie `XSRF-TOKEN` (`Path=/`, `Secure` when the request is,
//!   no `HttpOnly`, no `SameSite`); when the request carries none, a fresh UUID is generated and the
//!   cookie set on the response — on every admin-chain response, which is what `CsrfCookieFilter`
//!   achieved.
//! - Every method but GET, HEAD, TRACE and OPTIONS must echo it in `X-XSRF-TOKEN`, unchanged (no
//!   XOR masking), compared in constant time.
//! - A request carrying any `Authorization` header is exempt: a browser never attaches one on its
//!   own, so there is nothing to forge.

use axum::http::{HeaderMap, Method};
use subtle::ConstantTimeEq;

pub const COOKIE_NAME: &str = "XSRF-TOKEN";
pub const HEADER_NAME: &str = "x-xsrf-token";

/// Whether a request with this method must prove it came from the console.
pub fn requires_protection(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::TRACE | Method::OPTIONS)
}

pub fn is_exempt(headers: &HeaderMap) -> bool {
    headers.contains_key(axum::http::header::AUTHORIZATION)
}

pub fn new_token() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The `Set-Cookie` value Spring writes.
pub fn cookie(token: &str, secure: bool) -> String {
    format!("{COOKIE_NAME}={token}; Path=/{}", if secure { "; Secure" } else { "" })
}

/// The token a request presents in the header.
pub fn presented(headers: &HeaderMap) -> Option<&str> {
    headers.get(HEADER_NAME).and_then(|v| v.to_str().ok())
}

pub fn matches(expected: &str, actual: Option<&str>) -> bool {
    actual.is_some_and(|a| a.as_bytes().ct_eq(expected.as_bytes()).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unsafe_methods_need_a_token() {
        assert!(!requires_protection(&Method::GET));
        assert!(!requires_protection(&Method::OPTIONS));
        assert!(requires_protection(&Method::POST));
        assert!(requires_protection(&Method::DELETE));
        assert!(requires_protection(&Method::PATCH));
    }

    #[test]
    fn tokens_compare_exactly() {
        assert!(matches("abc", Some("abc")));
        assert!(!matches("abc", Some("abd")));
        assert!(!matches("abc", None));
        assert!(!matches("abc", Some("")));
        assert_eq!(cookie("t", true), "XSRF-TOKEN=t; Path=/; Secure");
        assert_eq!(cookie("t", false), "XSRF-TOKEN=t; Path=/");
    }
}
