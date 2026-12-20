//! Every refusal Janus writes, in one shape: `shared/ErrorCode.java`, `shared/ApiProblem.java` and
//! `shared/ApiExceptionHandler.java`.
//!
//! A handler returns `Result<T, ApiError>` ([`ApiResult`]); `?` converts database, OpenBao and
//! `anyhow` failures. The response is an RFC 9457 document:
//!
//! ```json
//! {"type":"about:blank","title":"Forbidden","status":403,"code":"grant_missing",
//!  "detail":"No active grant for this provider","instance":"/gateway/x/y",
//!  "correlationId":"0f3c…","timestamp":"2026-08-14T09:12:44.123456Z"}
//! ```
//!
//! with `Content-Type: application/problem+json` and `X-Janus-Error: <code>`. Documents produced by
//! handlers carry `instance` (Spring MVC adds the request path); documents written by the HTTP
//! chains (rate limit, URI guard, authentication) do not, like `ApiProblem.write` — see
//! [`ApiError::without_instance`].

use std::collections::BTreeMap;
use std::fmt;

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::context;

/// `X-Janus-Error`: repeats `code` where a caller can read it without touching the body.
pub const ERROR_HEADER: &str = "x-janus-error";
pub const PROBLEM_JSON: &str = "application/problem+json";

/// The stable name of a refusal (`ErrorCode.java`). Travels in lower snake case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    // Who the caller is.
    AuthenticationRequired,
    AuthenticationThrottled,
    NotSignedIn,
    Forbidden,
    DelegationEnded,
    DelegationInsufficient,
    // The shape of the request.
    PathAmbiguous,
    PathInvalid,
    PayloadTooLarge,
    MethodNotSupported,
    UnsupportedMediaType,
    ValidationFailed,
    MalformedBody,
    BadRequest,
    NotFound,
    Conflict,
    // Whether this caller may reach this destination.
    ProviderUnavailable,
    GrantMissing,
    CredentialDisabled,
    CredentialNotProvided,
    PathNotGranted,
    MethodNotGranted,
    ConnectionNotAuthorised,
    IdentityNotGranted,
    // GraphQL.
    GraphqlInvalid,
    GraphqlTooComplex,
    GraphqlOperationNotGranted,
    GraphqlFieldNotGranted,
    GraphqlOutsideEndpoint,
    // Allowances.
    RateLimitClient,
    RateLimitGrant,
    RateLimitProvider,
    ProviderCooldown,
    StreamLimit,
    // Reaching the upstream.
    ProviderMisconfigured,
    DestinationBlocked,
    TokenExchangeFailed,
    UpstreamUnreachable,
    UpstreamTimeout,
    UpstreamFailed,
    // Janus itself.
    SecretStoreUnavailable,
    InternalError,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 42] = [
        Self::AuthenticationRequired,
        Self::AuthenticationThrottled,
        Self::NotSignedIn,
        Self::Forbidden,
        Self::DelegationEnded,
        Self::DelegationInsufficient,
        Self::PathAmbiguous,
        Self::PathInvalid,
        Self::PayloadTooLarge,
        Self::MethodNotSupported,
        Self::UnsupportedMediaType,
        Self::ValidationFailed,
        Self::MalformedBody,
        Self::BadRequest,
        Self::NotFound,
        Self::Conflict,
        Self::ProviderUnavailable,
        Self::GrantMissing,
        Self::CredentialDisabled,
        Self::CredentialNotProvided,
        Self::PathNotGranted,
        Self::MethodNotGranted,
        Self::ConnectionNotAuthorised,
        Self::IdentityNotGranted,
        Self::GraphqlInvalid,
        Self::GraphqlTooComplex,
        Self::GraphqlOperationNotGranted,
        Self::GraphqlFieldNotGranted,
        Self::GraphqlOutsideEndpoint,
        Self::RateLimitClient,
        Self::RateLimitGrant,
        Self::RateLimitProvider,
        Self::ProviderCooldown,
        Self::StreamLimit,
        Self::ProviderMisconfigured,
        Self::DestinationBlocked,
        Self::TokenExchangeFailed,
        Self::UpstreamUnreachable,
        Self::UpstreamTimeout,
        Self::UpstreamFailed,
        Self::SecretStoreUnavailable,
        Self::InternalError,
    ];

    /// The form that travels: lower snake case, part of the API's contract.
    pub fn wire(self) -> &'static str {
        match self {
            Self::AuthenticationRequired => "authentication_required",
            Self::AuthenticationThrottled => "authentication_throttled",
            Self::NotSignedIn => "not_signed_in",
            Self::Forbidden => "forbidden",
            Self::DelegationEnded => "delegation_ended",
            Self::DelegationInsufficient => "delegation_insufficient",
            Self::PathAmbiguous => "path_ambiguous",
            Self::PathInvalid => "path_invalid",
            Self::PayloadTooLarge => "payload_too_large",
            Self::MethodNotSupported => "method_not_supported",
            Self::UnsupportedMediaType => "unsupported_media_type",
            Self::ValidationFailed => "validation_failed",
            Self::MalformedBody => "malformed_body",
            Self::BadRequest => "bad_request",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::GrantMissing => "grant_missing",
            Self::CredentialDisabled => "credential_disabled",
            Self::CredentialNotProvided => "credential_not_provided",
            Self::PathNotGranted => "path_not_granted",
            Self::MethodNotGranted => "method_not_granted",
            Self::ConnectionNotAuthorised => "connection_not_authorised",
            Self::IdentityNotGranted => "identity_not_granted",
            Self::GraphqlInvalid => "graphql_invalid",
            Self::GraphqlTooComplex => "graphql_too_complex",
            Self::GraphqlOperationNotGranted => "graphql_operation_not_granted",
            Self::GraphqlFieldNotGranted => "graphql_field_not_granted",
            Self::GraphqlOutsideEndpoint => "graphql_outside_endpoint",
            Self::RateLimitClient => "rate_limit_client",
            Self::RateLimitGrant => "rate_limit_grant",
            Self::RateLimitProvider => "rate_limit_provider",
            Self::ProviderCooldown => "provider_cooldown",
            Self::StreamLimit => "stream_limit",
            Self::ProviderMisconfigured => "provider_misconfigured",
            Self::DestinationBlocked => "destination_blocked",
            Self::TokenExchangeFailed => "token_exchange_failed",
            Self::UpstreamUnreachable => "upstream_unreachable",
            Self::UpstreamTimeout => "upstream_timeout",
            Self::UpstreamFailed => "upstream_failed",
            Self::SecretStoreUnavailable => "secret_store_unavailable",
            Self::InternalError => "internal_error",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.wire())
    }
}

/// Spring's `HttpStatus.getReasonPhrase()`, which differs from the `http` crate in two places.
pub fn reason_phrase(status: StatusCode) -> &'static str {
    match status.as_u16() {
        413 => "Content Too Large",
        422 => "Unprocessable Content",
        _ => status.canonical_reason().unwrap_or(""),
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// A refusal, rendered as a problem document. Build one with the constructors, then refine it with
/// the `with_*` methods. Boxed, so a `Result<_, ApiError>` stays one pointer wide on the error side.
pub struct ApiError(Box<Problem>);

/// The contents of an [`ApiError`]; read them through its getters.
pub struct Problem {
    status: StatusCode,
    code: Option<ErrorCode>,
    detail: Option<String>,
    errors: Option<BTreeMap<String, String>>,
    members: Map<String, Value>,
    headers: HeaderMap,
    instance: bool,
    cause: Option<anyhow::Error>,
}

impl ApiError {
    /// The general constructor: status, stable code, prose for the reader.
    pub fn new(status: StatusCode, code: ErrorCode, detail: impl Into<String>) -> Self {
        Self(Box::new(Problem {
            status,
            code: Some(code),
            detail: Some(detail.into()),
            errors: None,
            members: Map::new(),
            headers: HeaderMap::new(),
            instance: true,
            cause: None,
        }))
    }

    /// A `ProblemDetail.forStatusAndDetail` without Janus's members (no `code`, no
    /// `correlationId`, no `timestamp`, no `X-Janus-Error`). Only `SessionController`'s own handlers
    /// answer like this; nothing new should.
    pub fn bare(status: StatusCode, detail: impl Into<String>) -> Self {
        let mut e = Self::new(status, ErrorCode::InternalError, detail);
        e.code = None;
        e
    }

    /// 400 `bad_request`: what `IllegalArgumentException` was in Java. The detail travels back
    /// verbatim, so write it for the caller.
    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, detail)
    }

    /// 404 `not_found` (`NotFoundException`).
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, detail)
    }

    /// 409 `conflict`, with the sentence `DataIntegrityViolationException` was answered with.
    pub fn conflict() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "The record is still referenced or conflicts with an existing record",
        )
    }

    /// 403 `forbidden`, as the authorization handler words it.
    pub fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "These credentials are not permitted to make this request",
        )
    }

    /// 400 `validation_failed` with an `errors` member naming each field.
    pub fn validation(errors: BTreeMap<String, String>) -> Self {
        let mut e = Self::new(StatusCode::BAD_REQUEST, ErrorCode::ValidationFailed, "Request validation failed");
        e.errors = Some(errors);
        e
    }

    /// 400 `validation_failed` for one request parameter (`Parameter 'x' has an unusable value`).
    pub fn parameter(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, ErrorCode::ValidationFailed, detail)
    }

    /// 413 `payload_too_large`.
    pub fn payload_too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::PayloadTooLarge,
            "Request body exceeds the configured limit",
        )
    }

    /// 503 `secret_store_unavailable`. The cause is logged, never quoted.
    pub fn secret_store_unavailable(cause: impl Into<anyhow::Error>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::SecretStoreUnavailable,
            "The secret store is unavailable, so the request could not be completed",
        )
        .with_cause(cause)
    }

    /// 500 `internal_error`. The cause is logged with the correlation id and never quoted.
    pub fn internal(cause: impl Into<anyhow::Error>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::InternalError, "The request could not be completed")
            .with_cause(cause)
    }

    /// Adds a response header (`Retry-After`, `WWW-Authenticate`, …).
    pub fn with_header(mut self, name: impl TryInto<HeaderName>, value: impl TryInto<HeaderValue>) -> Self {
        if let (Ok(n), Ok(v)) = (name.try_into(), value.try_into()) {
            self.headers.insert(n, v);
        }
        self
    }

    /// `Retry-After: <seconds>`.
    pub fn retry_after(self, seconds: u64) -> Self {
        self.with_header(header::RETRY_AFTER, seconds.to_string())
    }

    /// Adds a member of its own to the document, beside the standard ones.
    pub fn with_member(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.members.insert(name.into(), value.into());
        self
    }

    /// Replaces the `errors` member.
    pub fn with_errors(mut self, errors: BTreeMap<String, String>) -> Self {
        self.errors = Some(errors);
        self
    }

    /// Omits `instance`, like a document written by a servlet filter (`ApiProblem.write`).
    pub fn without_instance(mut self) -> Self {
        self.instance = false;
        self
    }

    /// Keeps the underlying failure for the log.
    pub fn with_cause(mut self, cause: impl Into<anyhow::Error>) -> Self {
        self.cause = Some(cause.into());
        self
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn code(&self) -> Option<ErrorCode> {
        self.code
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    pub fn errors(&self) -> Option<&BTreeMap<String, String>> {
        self.errors.as_ref()
    }

    /// The underlying failure kept by [`with_cause`](Self::with_cause). A refusal may carry the
    /// service's own reason here, as Java's exception message, while the problem document keeps
    /// the HTTP wording (the MCP tools quote it: "Not permitted for this account: <reason>").
    pub fn cause(&self) -> Option<&anyhow::Error> {
        self.cause.as_ref()
    }

    /// The problem document as JSON.
    pub fn body(&self) -> Value {
        let title = reason_phrase(self.status);
        let mut body = json!({
            "type": "about:blank",
            "title": title,
            "status": self.status.as_u16(),
            "detail": self.detail.clone().unwrap_or_else(|| title.to_string()),
        });
        let map = body.as_object_mut().expect("object");
        if self.instance
            && let Some(path) = context::request_path()
        {
            map.insert("instance".into(), Value::String(path));
        }
        if let Some(code) = self.code {
            map.insert("code".into(), Value::String(code.wire().into()));
            map.insert("correlationId".into(), Value::String(context::correlation_id()));
            map.insert("timestamp".into(), Value::String(crate::json::format_instant(&chrono::Utc::now())));
        }
        if let Some(errors) = &self.errors {
            map.insert("errors".into(), serde_json::to_value(errors).unwrap_or_default());
        }
        for (k, v) in &self.members {
            map.insert(k.clone(), v.clone());
        }
        body
    }

    fn log(&self) {
        match (self.code, &self.cause) {
            (Some(ErrorCode::SecretStoreUnavailable), cause) => tracing::error!(
                correlation_id = %context::correlation_id(),
                "Secret store unavailable [correlationId={}]: {:?}",
                context::correlation_id(),
                cause
            ),
            (_, Some(cause)) if self.status.is_server_error() => tracing::error!(
                correlation_id = %context::correlation_id(),
                "Unhandled failure [correlationId={}]: {:?}",
                context::correlation_id(),
                cause
            ),
            (_, Some(cause)) => tracing::debug!("Refused request: {cause:#}"),
            _ => {}
        }
    }
}

impl std::ops::Deref for ApiError {
    type Target = Problem;
    fn deref(&self) -> &Problem {
        &self.0
    }
}

impl std::ops::DerefMut for ApiError {
    fn deref_mut(&mut self) -> &mut Problem {
        &mut self.0
    }
}

impl fmt::Debug for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiError")
            .field("status", &self.status)
            .field("code", &self.code)
            .field("detail", &self.detail)
            .field("errors", &self.errors)
            .field("cause", &self.cause)
            .finish()
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {}: {}",
            self.status.as_u16(),
            self.code.map(ErrorCode::wire).unwrap_or("-"),
            self.detail.as_deref().unwrap_or("")
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        self.log();
        let body = self.body();
        let mut response = (self.status, serde_json::to_vec(&body).unwrap_or_default()).into_response();
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
        if let Some(code) = self.code {
            headers.insert(ERROR_HEADER, HeaderValue::from_static(code.wire()));
        }
        for (name, value) in self.headers.iter() {
            headers.insert(name.clone(), value.clone());
        }
        response
    }
}

/// Integrity violations (SQLSTATE class 23: unique, foreign key, not null, check) are the caller's
/// conflict; everything else is ours.
impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        if is_integrity_violation(&err) {
            return ApiError::conflict().with_cause(err);
        }
        ApiError::internal(err)
    }
}

/// Whether a database error is an integrity violation (what Spring called
/// `DataIntegrityViolationException`).
pub fn is_integrity_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if db.code().is_some_and(|c| c.starts_with("23")))
}

/// The SQLSTATE and constraint of a database error, for code that answers one violation differently.
pub fn constraint_violation(err: &sqlx::Error) -> Option<(String, Option<String>)> {
    match err {
        sqlx::Error::Database(db) => Some((db.code()?.into_owned(), db.constraint().map(str::to_string))),
        _ => None,
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        match err.downcast::<crate::openbao::OpenBaoError>() {
            Ok(openbao) => openbao.into(),
            Err(err) => ApiError::internal(err),
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(err: serde_json::Error) -> Self {
        ApiError::internal(err)
    }
}
