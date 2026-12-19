//! Extractors whose rejections are Janus problem documents rather than axum's plain-text ones.
//!
//! - [`ApiJson<T>`]: `@RequestBody`. Wrong content type → 415 `unsupported_media_type`; unparsable →
//!   400 `malformed_body`; a field that is missing (non-`Option`) or has the wrong type → 400
//!   `validation_failed` with `errors: {"field": "is required" | "has an unusable value"}`, exactly
//!   like `ApiExceptionHandler.unreadable`. Also a response type: `ApiJson(value)` renders JSON.
//! - [`ApiQuery<T>`]: `@RequestParam` from the query string.
//! - [`ApiForm<T>`]: `@RequestParam` from an `application/x-www-form-urlencoded` body.
//! - [`ApiPath<T>`]: `@PathVariable`. A value that does not parse → 400 `validation_failed`
//!   `Parameter 'id' has an unusable value`.
//!
//! Model optional JSON members as `Option<T>` (absent and `null` both become `None`, as Jackson
//! leaves a reference null), and Java primitives (`boolean enabled`, `int limit`) as plain `bool` /
//! `i32`: a missing primitive is then refused with "is required", which is what Jackson 3 does.

use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{FromRequest, FromRequestParts, Path, RawPathParams, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::{ApiError, ErrorCode};

/// Largest form body read (`server.tomcat.max-http-form-post-size: 1MB`).
pub const MAX_FORM_BYTES: usize = 1024 * 1024;

/// A JSON request body, or a JSON response.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApiJson<T>(pub T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        if !is_json(req.headers()) {
            return Err(unsupported_media_type());
        }
        let bytes = read_body(req, state).await?;
        parse_json(&bytes).map(ApiJson)
    }
}

impl<T: Serialize> IntoResponse for ApiJson<T> {
    fn into_response(self) -> Response {
        match serde_json::to_vec(&self.0) {
            Ok(body) => {
                ([(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))], body).into_response()
            }
            Err(err) => ApiError::internal(err).into_response(),
        }
    }
}

/// Parses a JSON body with the same refusals as [`ApiJson`], for handlers that read the bytes
/// themselves.
pub fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let value: T = serde_path_to_error::deserialize(&mut de).map_err(|err| {
        let path = dotted(err.path());
        let inner = err.into_inner();
        if !matches!(inner.classify(), serde_json::error::Category::Data) {
            return malformed();
        }
        let message = inner.to_string();
        match refused_field(&path, &message) {
            Some((field, reason)) => {
                tracing::debug!("Rejected unreadable request body: {message}");
                ApiError::validation([(field, reason.to_string())].into())
            }
            None => malformed(),
        }
    })?;
    de.end().map_err(|_| malformed())?;
    Ok(value)
}

/// The field named by a data error and the phrase Java used for it.
fn refused_field(path: &str, message: &str) -> Option<(String, &'static str)> {
    if let Some(name) = between(message, "missing field `", "`") {
        let field = if path.is_empty() { name.to_string() } else { format!("{path}.{name}") };
        return Some((field, "is required"));
    }
    if path.is_empty() {
        return None;
    }
    // Jackson refuses a null primitive outright (MismatchedInputException → "is required"); any
    // other unusable value is an InvalidFormatException.
    let reason = if message.starts_with("invalid type: null") { "is required" } else { "has an unusable value" };
    Some((path.to_string(), reason))
}

fn between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = s.find(start)? + start.len();
    let len = s[from..].find(end)?;
    Some(&s[from..from + len])
}

/// Jackson's reference path: property names joined by dots, indexes left out.
fn dotted(path: &serde_path_to_error::Path) -> String {
    use serde_path_to_error::Segment;
    path.iter()
        .filter_map(|s| match s {
            Segment::Map { key } => Some(key.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn malformed() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        ErrorCode::MalformedBody,
        "The request body is not valid JSON for this endpoint",
    )
}

/// The 415 Spring answered for a body it could not read, whatever the endpoint consumes.
pub fn unsupported_media_type() -> ApiError {
    ApiError::new(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ErrorCode::UnsupportedMediaType,
        "This endpoint requires application/json",
    )
}

fn media_type(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    Some(raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
}

/// `application/json` or `application/*+json`.
pub fn is_json(headers: &HeaderMap) -> bool {
    media_type(headers).is_some_and(|m| m == "application/json" || (m.starts_with("application/") && m.ends_with("+json")))
}

pub fn is_form(headers: &HeaderMap) -> bool {
    media_type(headers).is_some_and(|m| m == "application/x-www-form-urlencoded")
}

async fn read_body<S: Send + Sync>(req: Request, state: &S) -> Result<Bytes, ApiError> {
    Bytes::from_request(req, state).await.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::payload_too_large()
        } else {
            malformed()
        }
    })
}

/// Query-string parameters.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApiQuery<T>(pub T);

impl<T, S> FromRequestParts<S> for ApiQuery<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parse_params(parts.uri.query().unwrap_or("").as_bytes()).map(ApiQuery)
    }
}

/// Form-encoded body parameters.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApiForm<T>(pub T);

impl<T, S> FromRequest<S> for ApiForm<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        if !is_form(req.headers()) {
            return Err(unsupported_media_type());
        }
        let req = req.map(|body| axum::body::Body::new(http_body_util::Limited::new(body, MAX_FORM_BYTES)));
        let bytes = read_body(req, state).await?;
        parse_params(&bytes).map(ApiForm)
    }
}

/// Parses `a=1&b=2` with the refusals of `MissingServletRequestParameterException` and
/// `MethodArgumentTypeMismatchException`.
pub fn parse_params<T: DeserializeOwned>(raw: &[u8]) -> Result<T, ApiError> {
    let de = serde_urlencoded::Deserializer::new(form_urlencoded::parse(raw));
    serde_path_to_error::deserialize(de).map_err(|err| {
        let path = dotted(err.path());
        let message = err.into_inner().to_string();
        if let Some(name) = between(&message, "missing field `", "`") {
            return ApiError::parameter(format!("Parameter '{name}' is required"));
        }
        let name = if path.is_empty() { "?".to_string() } else { path };
        ApiError::parameter(format!("Parameter '{name}' has an unusable value"))
    })
}

/// Path parameters.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApiPath<T>(pub T);

impl<T, S> FromRequestParts<S> for ApiPath<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(value)) => Ok(ApiPath(value)),
            Err(PathRejection::FailedToDeserializePathParams(err)) => {
                use axum::extract::path::ErrorKind;
                let key = match err.kind() {
                    ErrorKind::ParseErrorAtKey { key, .. } | ErrorKind::InvalidUtf8InPathParam { key } => {
                        Some(key.clone())
                    }
                    _ => None,
                };
                let key = match key {
                    Some(k) => k,
                    None => RawPathParams::from_request_parts(parts, state)
                        .await
                        .ok()
                        .and_then(|raw| raw.iter().next().map(|(k, _)| k.to_string()))
                        .unwrap_or_else(|| "?".into()),
                };
                Err(ApiError::parameter(format!("Parameter '{key}' has an unusable value")))
            }
            Err(other) => Err(ApiError::internal(anyhow::anyhow!("path extraction failed: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    #[serde(rename_all = "camelCase")]
    struct Body {
        name: Option<String>,
        enabled: bool,
        kind: Option<Kind>,
        nested: Option<Nested>,
    }

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    #[serde(rename_all = "SCREAMING_SNAKE_CASE")]
    enum Kind {
        Bearer,
    }

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    #[serde(rename_all = "camelCase")]
    struct Nested {
        max_age: i32,
    }

    fn refusal(body: &str) -> ApiError {
        parse_json::<Body>(body.as_bytes()).unwrap_err()
    }

    #[test]
    fn syntax_errors_are_malformed() {
        assert_eq!(refusal("{").code(), Some(ErrorCode::MalformedBody));
        assert_eq!(refusal("").code(), Some(ErrorCode::MalformedBody));
        assert_eq!(refusal("[]").code(), Some(ErrorCode::MalformedBody));
    }

    #[test]
    fn missing_primitive_is_required() {
        let e = refusal(r#"{"name":"x"}"#);
        assert_eq!(e.code(), Some(ErrorCode::ValidationFailed));
        assert_eq!(e.errors().unwrap()["enabled"], "is required");
        assert_eq!(refusal(r#"{"enabled":null}"#).errors().unwrap()["enabled"], "is required");
    }

    #[test]
    fn unusable_values_name_their_field() {
        let e = refusal(r#"{"enabled":true,"kind":"NOPE"}"#);
        assert_eq!(e.errors().unwrap()["kind"], "has an unusable value");
        let e = refusal(r#"{"enabled":true,"nested":{"maxAge":"x"}}"#);
        assert_eq!(e.errors().unwrap()["nested.maxAge"], "has an unusable value");
        let e = refusal(r#"{"enabled":true,"nested":{}}"#);
        assert_eq!(e.errors().unwrap()["nested.maxAge"], "is required");
    }

    #[test]
    fn unknown_members_are_ignored() {
        let body: Body = parse_json(br#"{"enabled":true,"surprise":1}"#).unwrap();
        assert!(body.enabled);
    }

    #[test]
    fn parameters_are_named() {
        #[derive(Debug, Deserialize)]
        #[allow(dead_code)]
        struct Q {
            limit: u32,
        }
        let e = parse_params::<Q>(b"").unwrap_err();
        assert_eq!(e.detail(), Some("Parameter 'limit' is required"));
        let e = parse_params::<Q>(b"limit=x").unwrap_err();
        assert_eq!(e.detail(), Some("Parameter 'limit' has an unusable value"));
    }
}
