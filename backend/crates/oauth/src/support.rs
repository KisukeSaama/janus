//! Small pieces both halves of the crate use: token material, digests, the OAuth error document and
//! Spring-style request parameters.

use std::collections::HashMap;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use janus_core::error::ApiError;
use janus_core::extract::{is_form, unsupported_media_type};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Tomcat's `maxPostSize` (2 MB): the largest form body read for parameters.
const MAX_FORM_BYTES: usize = 2 * 1024 * 1024;

/// `AccessTokenStore.digest` / `McpOAuthService.digest`: the hex SHA-256 every stored token is
/// kept as.
pub fn digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// `random(bytes)`: unpadded base64url of fresh random material.
pub fn random_value(bytes: usize) -> String {
    let mut material = vec![0u8; bytes];
    rand::Rng::fill(&mut rand::thread_rng(), material.as_mut_slice());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(material)
}

/// `value.endsWith("/") ? value.substring(0, length - 1) : value`.
pub fn trim_slash(value: &str) -> &str {
    value.strip_suffix('/').unwrap_or(value)
}

/// A refusal in the shape RFC 6749 §5.2 defines (`OAuthException`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthError {
    pub error: String,
    pub status: StatusCode,
    pub description: String,
    /// Seconds the caller should wait, or 0.
    pub retry_after: u64,
}

impl OAuthError {
    pub fn new(error: &str, status: StatusCode, description: impl Into<String>) -> Self {
        Self { error: error.to_string(), status, description: description.into(), retry_after: 0 }
    }

    pub fn invalid_request(description: impl Into<String>) -> Self {
        Self::new("invalid_request", StatusCode::BAD_REQUEST, description)
    }

    /// Both an unknown client and a wrong secret.
    pub fn invalid_client() -> Self {
        Self::new("invalid_client", StatusCode::UNAUTHORIZED, "Client authentication failed")
    }

    pub fn invalid_grant(description: impl Into<String>) -> Self {
        Self::new("invalid_grant", StatusCode::BAD_REQUEST, description)
    }

    pub fn throttled(seconds: u64) -> Self {
        Self {
            retry_after: seconds,
            ..Self::new(
                "invalid_request",
                StatusCode::TOO_MANY_REQUESTS,
                "Too many failed attempts. Wait and try again.",
            )
        }
    }

    fn body(&self) -> Value {
        let mut body = Map::new();
        body.insert("error".into(), Value::String(self.error.clone()));
        body.insert("error_description".into(), Value::String(self.description.clone()));
        body.insert("correlationId".into(), Value::String(janus_core::context::correlation_id()));
        Value::Object(body)
    }

    fn respond(&self, mut headers: HeaderMap) -> Response {
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if self.retry_after > 0 {
            headers.insert(header::RETRY_AFTER, HeaderValue::from(self.retry_after));
        }
        let mut response = (self.status, self.body().to_string()).into_response();
        response.headers_mut().extend(headers);
        response
    }

    /// `OAuthTokenController.failure`: a 401 carries a Basic challenge.
    pub fn token_endpoint_response(&self) -> Response {
        let mut headers = HeaderMap::new();
        if self.status == StatusCode::UNAUTHORIZED {
            headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"janus\""));
        }
        self.respond(headers)
    }

    /// `McpOAuthController.failure`: never cached.
    pub fn mcp_response(&self) -> Response {
        let mut headers = HeaderMap::new();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        self.respond(headers)
    }
}

/// What a handler on the OAuth surface can fail with: the OAuth document, or anything the global
/// handler would have turned into a problem document.
#[derive(Debug)]
pub enum Failure {
    OAuth(OAuthError),
    Api(ApiError),
}

impl From<OAuthError> for Failure {
    fn from(e: OAuthError) -> Self {
        Self::OAuth(e)
    }
}

impl From<ApiError> for Failure {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

impl From<sqlx::Error> for Failure {
    fn from(e: sqlx::Error) -> Self {
        Self::Api(e.into())
    }
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::Api(e.into())
    }
}

/// Request parameters as `@RequestParam` reads them: the query string first, then a form body, the
/// first value of a name winning.
#[derive(Debug, Default, Clone)]
pub struct Params(HashMap<String, String>);

impl Params {
    pub fn parse(query: Option<&str>, body: &[u8]) -> Self {
        let mut values = HashMap::new();
        let query = query.unwrap_or("").as_bytes();
        for (k, v) in form_urlencoded::parse(query).chain(form_urlencoded::parse(body)) {
            values.entry(k.into_owned()).or_insert_with(|| v.into_owned());
        }
        Self(values)
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    /// A required parameter: `MissingServletRequestParameterException` when absent.
    pub fn require(&self, name: &str) -> Result<&str, ApiError> {
        self.get(name).ok_or_else(|| ApiError::parameter(format!("Parameter '{name}' is required")))
    }

    /// The parameters of a `consumes = application/x-www-form-urlencoded` endpoint: 415 for any
    /// other body type.
    pub async fn from_form(req: Request) -> Result<Self, ApiError> {
        if !is_form(req.headers()) {
            return Err(unsupported_media_type());
        }
        let query = req.uri().query().map(str::to_string);
        let bytes = axum::body::to_bytes(Body::new(req.into_body()), MAX_FORM_BYTES).await.map_err(|err| {
            if janus_core::http::chains::is_body_too_large(&err) {
                ApiError::payload_too_large()
            } else {
                ApiError::bad_request("The request body could not be read")
            }
        })?;
        Ok(Self::parse(query.as_deref(), &bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_win_over_body_values() {
        let p = Params::parse(Some("a=1&b=x+y"), b"a=2&c=%3D");
        assert_eq!(p.get("a"), Some("1"));
        assert_eq!(p.get("b"), Some("x y"));
        assert_eq!(p.get("c"), Some("="));
        assert_eq!(p.require("d").unwrap_err().detail(), Some("Parameter 'd' is required"));
    }

    #[test]
    fn digests_are_hex_sha256() {
        assert_eq!(digest("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(random_value(32).len(), 43);
        assert_eq!(trim_slash("https://x/"), "https://x");
    }
}
