//! Console authentication: who is signed in, and what they may do.
//!
//! The admin chain ([`crate::http::admin`]) puts a [`ConsoleUser`] in the request extensions when
//! the caller presented a live session cookie or valid HTTP Basic credentials; the MCP chain puts
//! the same principal there for an assistant's bearer token (with [`ConsoleUser::assistant`] set).
//! Handlers take it as an extractor:
//!
//! ```ignore
//! async fn list(State(state): State<AppState>, user: ConsoleUser) -> ApiResult<ApiJson<Vec<Item>>> {
//!     user.require_administrator()?;          // 403 forbidden unless SUPER_ADMIN or ADMIN
//!     let owner = user.owner_filter();        // AccessScope.ownerFilter()
//!     …
//! }
//! ```
//!
//! `Option<ConsoleUser>` is also an extractor, for the few endpoints open to anonymous callers.

pub mod accounts;
pub mod applications;
pub mod bearer;
pub mod bootstrap;
pub mod csrf;
pub mod delegation;
pub mod password;
pub mod policy;
pub mod routes;
pub mod session;
pub mod throttle;

use std::fmt;
use std::str::FromStr;

use axum::extract::{FromRequestParts, OptionalFromRequestParts};
use axum::http::request::Parts;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{ApiError, ErrorCode};
pub use delegation::{Acting, DelegationLevel};

/// The account the V7 migration inserts, given its password on first start.
pub const BOOTSTRAP_ID: Uuid = Uuid::from_u128(1);
pub const BOOTSTRAP_USERNAME: &str = "kisuke";
/// `Account.BOOTSTRAP_HASH`: not a BCrypt hash, so nothing matches it.
pub const BOOTSTRAP_HASH: &str = "!";

/// `Account.normalise`: the one form a login is stored and compared in.
pub fn normalise_username(username: &str) -> String {
    username.trim().to_lowercase()
}

/// What a person may do in the console (`AccountRole.java`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccountRole {
    SuperAdmin,
    Admin,
    User,
}

impl AccountRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SuperAdmin => "SUPER_ADMIN",
            Self::Admin => "ADMIN",
            Self::User => "USER",
        }
    }

    /// Whether this role manages accounts and the shared API catalogue.
    pub fn administers(self) -> bool {
        matches!(self, Self::SuperAdmin | Self::Admin)
    }
}

impl fmt::Display for AccountRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AccountRole {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "SUPER_ADMIN" => Ok(Self::SuperAdmin),
            "ADMIN" => Ok(Self::Admin),
            "USER" => Ok(Self::User),
            other => Err(format!("unknown role {other:?}")),
        }
    }
}

crate::pg_text_enum!(AccountRole);

/// The AI assistant a request arrived through (`ActingAssistant.java`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActingAssistant {
    pub connection_id: Uuid,
    /// What the assistant called itself when it registered: descriptive, never proof.
    pub client_name: String,
}

/// The signed-in person (`ConsoleUser.java`), as every handler sees them.
///
/// A snapshot taken when the session was opened (or the Basic credentials / bearer token were
/// checked), exactly like the principal Spring kept in the session: a role changed afterwards is
/// seen at the next sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleUser {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: AccountRole,
    /// Set when the request came through an MCP assistant acting as this person.
    pub assistant: Option<ActingAssistant>,
    /// The console session this request is on; `None` for HTTP Basic and bearer tokens.
    pub session_id: Option<String>,
    /// Set when this person acts for somebody who delegated access to them ([`delegation`]).
    pub acting: Option<Acting>,
}

impl ConsoleUser {
    /// The principal an MCP bearer token stands for: the person, with the assistant beside them.
    pub fn for_assistant(
        id: Uuid,
        username: String,
        display_name: String,
        role: AccountRole,
        assistant: ActingAssistant,
    ) -> Self {
        Self { id, username, display_name, role, assistant: Some(assistant), session_id: None, acting: None }
    }

    /// `AccessScope.ownerFilter()`: whose records this request reads and writes. The caller's own,
    /// or, while they act for somebody, that person's.
    pub fn owner_filter(&self) -> Uuid {
        self.acting.as_ref().map_or(self.id, |a| a.owner_id)
    }

    /// The role that applies to this request: the person's own, wherever they act. A delegation
    /// opens somebody's workspace (their services, secrets and grants) and takes nothing away: an
    /// administrator acting for a colleague still manages the API catalogue, the accounts and the
    /// deployment, which belong to no workspace. What the delegation itself allows is
    /// [`delegation::permits`]'s to decide.
    pub fn effective_role(&self) -> AccountRole {
        self.role
    }

    pub fn administers(&self) -> bool {
        self.effective_role().administers()
    }

    /// 403 `forbidden` unless the caller holds one of `roles`.
    pub fn require_role(&self, roles: &[AccountRole]) -> Result<(), ApiError> {
        if roles.contains(&self.effective_role()) { Ok(()) } else { Err(ApiError::forbidden()) }
    }

    /// Refuses what the delegation this request acts under does not allow; anything, for a caller
    /// acting as themselves. The console's routes are held to this by the admin chain's delegated
    /// table; the MCP tools call it themselves.
    pub fn require_level(&self, need: DelegationLevel) -> Result<(), ApiError> {
        match &self.acting {
            None => Ok(()),
            Some(acting) if acting.allows(need) => Ok(()),
            Some(acting) => Err(delegation_refusal(acting)),
        }
    }

    /// 403 unless SUPER_ADMIN or ADMIN.
    pub fn require_administrator(&self) -> Result<(), ApiError> {
        self.require_role(&[AccountRole::SuperAdmin, AccountRole::Admin])
    }

    /// 403 unless SUPER_ADMIN.
    pub fn require_super_admin(&self) -> Result<(), ApiError> {
        self.require_role(&[AccountRole::SuperAdmin])
    }

    /// The detail an audit record carries for something this caller did: `stated`, followed by
    /// `(via MCP: <client>)` when an assistant acted (`AuditService.recordAdmin`).
    pub fn audit_detail(&self, stated: Option<&str>) -> Option<String> {
        match &self.assistant {
            None => stated.map(str::to_string),
            Some(a) => Some(match stated {
                None => format!("(via MCP: {})", a.client_name),
                Some(s) => format!("{s} (via MCP: {})", a.client_name),
            }),
        }
    }
}

/// 403 `delegation_ended` or `delegation_insufficient`, saying whose workspace and which level.
pub fn delegation_refusal(acting: &Acting) -> ApiError {
    let who = if acting.display_name.is_empty() { "this account" } else { acting.display_name.as_str() };
    match acting.level {
        None => ApiError::new(
            axum::http::StatusCode::FORBIDDEN,
            ErrorCode::DelegationEnded,
            format!("Your delegated access to {who} has ended"),
        ),
        Some(level) => ApiError::new(
            axum::http::StatusCode::FORBIDDEN,
            ErrorCode::DelegationInsufficient,
            format!("Your delegated access to {who} ({level}) does not allow this"),
        ),
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ConsoleUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<ConsoleUser>().cloned().ok_or_else(|| crate::http::admin::not_signed_in(&parts.headers))
    }
}

impl<S: Send + Sync> OptionalFromRequestParts<S> for ConsoleUser {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Option<Self>, Self::Rejection> {
        Ok(parts.extensions.get::<ConsoleUser>().cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_id_is_the_migrations() {
        assert_eq!(BOOTSTRAP_ID.to_string(), "00000000-0000-0000-0000-000000000001");
    }

    #[test]
    fn assistant_detail_names_the_client() {
        let user = ConsoleUser::for_assistant(
            Uuid::nil(),
            "ana".into(),
            "Ana".into(),
            AccountRole::User,
            ActingAssistant { connection_id: Uuid::nil(), client_name: "Claude".into() },
        );
        assert_eq!(user.audit_detail(Some("orders")).unwrap(), "orders (via MCP: Claude)");
        assert_eq!(user.audit_detail(None).unwrap(), "(via MCP: Claude)");
        assert!(user.require_administrator().is_err());
    }
}
