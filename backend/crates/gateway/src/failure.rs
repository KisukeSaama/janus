//! Every way a gateway call can end without the upstream's answer: a decision Janus made
//! (`GatewayController.Denied`, `GraphQlRefusal`, `Throttled`), a destination it may not reach, a
//! token it could not obtain, or a failure underneath (`UpstreamFailure.java`).

use std::sync::Arc;

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use janus_core::audit::AuditOutcome;
use janus_core::error::{ApiError, ErrorCode};

/// What went wrong underneath a call that never produced a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Timeout,
    Unresolved,
    Refused,
    Tls,
    Other,
}

#[derive(Debug, Clone)]
pub enum Failure {
    /// A refusal Janus decided on (status and stable code). 5xx ones are journalled as errors.
    Denied { status: StatusCode, code: ErrorCode, detail: String },
    /// Refused to stay inside an allowance: always 429 with `Retry-After`.
    Throttled { code: ErrorCode, detail: String, retry_after: u64, headers: HeaderMap },
    /// The destination resolved to an address the gateway may not reach.
    Blocked,
    /// No token could be obtained for the credential, so nothing was sent.
    TokenExchange(String),
    /// OpenBao could not be read: nothing was sent.
    SecretStore(String),
    /// The upstream could not be reached, or did not answer.
    Transport(Transport),
    /// The upstream's answer was larger than this deployment accepts.
    ResponseTooLarge,
    /// A fault inside Janus.
    Internal(Arc<anyhow::Error>),
}

impl Failure {
    pub fn denied(status: StatusCode, code: ErrorCode, detail: impl Into<String>) -> Self {
        Failure::Denied { status, code, detail: detail.into() }
    }

    pub fn throttled(code: ErrorCode, detail: impl Into<String>, retry_after: u64, headers: HeaderMap) -> Self {
        Failure::Throttled { code, detail: detail.into(), retry_after: retry_after.max(1), headers }
    }

    pub fn internal(err: impl Into<anyhow::Error>) -> Self {
        Failure::Internal(Arc::new(err.into()))
    }

    /// `GraphQlRefusal.invalid`.
    pub fn graphql_invalid(detail: impl Into<String>) -> Self {
        Self::denied(StatusCode::BAD_REQUEST, ErrorCode::GraphqlInvalid, detail)
    }

    /// `GraphQlRefusal.tooComplex`.
    pub fn graphql_too_complex(detail: impl Into<String>) -> Self {
        Self::denied(StatusCode::BAD_REQUEST, ErrorCode::GraphqlTooComplex, detail)
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Failure::Denied { status, .. } => *status,
            Failure::Throttled { .. } => StatusCode::TOO_MANY_REQUESTS,
            Failure::Blocked | Failure::TokenExchange(_) | Failure::ResponseTooLarge => StatusCode::BAD_GATEWAY,
            Failure::SecretStore(_) => StatusCode::SERVICE_UNAVAILABLE,
            Failure::Transport(Transport::Timeout) => StatusCode::GATEWAY_TIMEOUT,
            Failure::Transport(_) => StatusCode::BAD_GATEWAY,
            Failure::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn code(&self) -> ErrorCode {
        match self {
            Failure::Denied { code, .. } | Failure::Throttled { code, .. } => *code,
            Failure::Blocked => ErrorCode::DestinationBlocked,
            Failure::TokenExchange(_) => ErrorCode::TokenExchangeFailed,
            Failure::SecretStore(_) => ErrorCode::SecretStoreUnavailable,
            Failure::Transport(Transport::Timeout) => ErrorCode::UpstreamTimeout,
            Failure::Transport(_) => ErrorCode::UpstreamUnreachable,
            Failure::ResponseTooLarge => ErrorCode::UpstreamFailed,
            Failure::Internal(_) => ErrorCode::InternalError,
        }
    }

    /// What the caller reads in `detail`: never an exception's own message.
    pub fn detail(&self) -> String {
        match self {
            Failure::Denied { detail, .. } | Failure::Throttled { detail, .. } => detail.clone(),
            Failure::Blocked => "Destination address is not permitted".into(),
            Failure::TokenExchange(_) => "Could not obtain an access token for this credential".into(),
            Failure::SecretStore(_) => "The secret store is unavailable, so nothing was sent to the provider".into(),
            Failure::Transport(Transport::Timeout) => {
                "The provider did not answer within the configured timeout".into()
            }
            Failure::Transport(Transport::Unresolved) => "The provider's hostname could not be resolved".into(),
            Failure::Transport(Transport::Refused) => "The provider refused the connection".into(),
            Failure::Transport(Transport::Tls) => "The TLS handshake with the provider failed".into(),
            Failure::Transport(Transport::Other) => "The provider could not be reached".into(),
            Failure::ResponseTooLarge => "The provider's response could not be completed".into(),
            Failure::Internal(_) => "The request could not be completed".into(),
        }
    }

    /// What the journal records: the token failure's own sentence (a status at most), the rest as
    /// the caller reads it.
    pub fn audit_detail(&self) -> String {
        match self {
            Failure::TokenExchange(message) => message.clone(),
            Failure::ResponseTooLarge => "Upstream response exceeded the configured limit".into(),
            other => other.detail(),
        }
    }

    pub fn outcome(&self) -> AuditOutcome {
        match self {
            Failure::Denied { status, .. } if status.is_server_error() => AuditOutcome::Error,
            Failure::Denied { .. } | Failure::Blocked => AuditOutcome::Denied,
            Failure::Throttled { .. } => AuditOutcome::Throttled,
            _ => AuditOutcome::Error,
        }
    }

    /// The problem document the caller receives. `X-Janus-Error` is what tells a refusal Janus made
    /// apart from one the upstream made.
    pub fn problem(&self) -> ApiError {
        let mut problem = ApiError::new(self.status(), self.code(), self.detail()).without_instance();
        if let Failure::Throttled { retry_after, .. } = self {
            problem = problem.retry_after(*retry_after);
        }
        problem
    }

    pub fn into_response_with(self, extra: &HeaderMap) -> Response {
        let mut headers = extra.clone();
        if let Failure::Throttled { headers: own, .. } = &self {
            for (name, value) in own {
                headers.insert(name.clone(), value.clone());
            }
        }
        let mut response = self.problem().into_response();
        for (name, value) in &headers {
            if name != header::CONTENT_TYPE {
                response.headers_mut().insert(name.clone(), value.clone());
            }
        }
        if let Failure::Throttled { retry_after, .. } = &self {
            response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(*retry_after));
        }
        response
    }
}

impl From<sqlx::Error> for Failure {
    fn from(err: sqlx::Error) -> Self {
        Failure::internal(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // UpstreamFailureTest: each failure is named by what a caller can act on.
    #[test]
    fn a_timeout_is_a_504_and_an_unreachable_host_a_502() {
        assert_eq!(Failure::Transport(Transport::Timeout).status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(Failure::Transport(Transport::Timeout).code(), ErrorCode::UpstreamTimeout);
        for (t, words) in [
            (Transport::Unresolved, "hostname could not be resolved"),
            (Transport::Refused, "refused the connection"),
            (Transport::Tls, "TLS handshake"),
            (Transport::Other, "could not be reached"),
        ] {
            let f = Failure::Transport(t);
            assert_eq!(f.status(), StatusCode::BAD_GATEWAY);
            assert_eq!(f.code(), ErrorCode::UpstreamUnreachable);
            assert!(f.detail().contains(words));
        }
    }

    #[test]
    fn the_secret_store_and_janus_itself_are_never_the_providers_fault() {
        let store = Failure::SecretStore("down".into());
        assert_eq!(store.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(store.code(), ErrorCode::SecretStoreUnavailable);
        let ours = Failure::internal(anyhow::anyhow!("secret detail"));
        assert_eq!(ours.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!ours.detail().contains("secret detail"));
    }

    #[test]
    fn a_misconfigured_destination_is_journalled_as_an_error_not_a_denial() {
        let f = Failure::denied(StatusCode::BAD_GATEWAY, ErrorCode::ProviderMisconfigured, "x");
        assert_eq!(f.outcome(), AuditOutcome::Error);
        let f = Failure::denied(StatusCode::FORBIDDEN, ErrorCode::GrantMissing, "x");
        assert_eq!(f.outcome(), AuditOutcome::Denied);
        assert_eq!(Failure::Blocked.outcome(), AuditOutcome::Denied);
    }

    #[test]
    fn a_throttle_always_says_how_long_to_wait() {
        let response = Failure::throttled(ErrorCode::RateLimitGrant, "slow down", 0, HeaderMap::new())
            .into_response_with(&HeaderMap::new());
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        assert_eq!(response.headers()["x-janus-error"], "rate_limit_grant");
    }
}
