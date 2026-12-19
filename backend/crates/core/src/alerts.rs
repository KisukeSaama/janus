//! Announcements other than a credential's deadline: what the onboarding flow tells an owner about
//! their own records. Written here because three modules raise them (registry, oauth, and the
//! audit crate's expiry monitor beside them) and the feed that reads them all is the audit crate's.
//!
//! An alert is a row of `notifications` with a `kind`. It names records by copy, as an expiry does,
//! so it stays readable after a rename, and it never carries a secret: an address, a client name, a
//! credential's name are the most it says.
//!
//! The kinds somebody outside can cause, by knowing an application's identifier and nothing else,
//! are raised at most once an hour per owner and application ([`AlertKind::deduplicated`]): one
//! unread "somebody is asking for this service's key" says what a hundred would, and a hundred
//! would bury everything else in the feed. The journal still records every event.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::audit::truncate;

/// What happened, as the console renders it. Stored as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AlertKind {
    /// A service that already received a key asked for one again: either it lost it, or somebody
    /// who knows its identifier is trying to take its place.
    EnrollmentRequestedAgain,
    /// A device code was presented after its final answer: something holds a copy of it.
    EnrollmentReplayed,
    /// A service received its key, from the address in the detail.
    EnrollmentDelivered,
    /// Approval was refused because more than one enrolment was waiting for the same service.
    EnrollmentContested,
    /// A credential an assistant asked for was never provided, and has been removed.
    CredentialRequestExpired,
    /// An assistant reached the number of grants it may create in a day.
    McpGrantCeiling,
}

impl AlertKind {
    pub const ALL: [AlertKind; 6] = [
        Self::EnrollmentRequestedAgain,
        Self::EnrollmentReplayed,
        Self::EnrollmentDelivered,
        Self::EnrollmentContested,
        Self::CredentialRequestExpired,
        Self::McpGrantCeiling,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::EnrollmentRequestedAgain => "ENROLLMENT_REQUESTED_AGAIN",
            Self::EnrollmentReplayed => "ENROLLMENT_REPLAYED",
            Self::EnrollmentDelivered => "ENROLLMENT_DELIVERED",
            Self::EnrollmentContested => "ENROLLMENT_CONTESTED",
            Self::CredentialRequestExpired => "CREDENTIAL_REQUEST_EXPIRED",
            Self::McpGrantCeiling => "MCP_GRANT_CEILING",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == raw)
    }

    /// Raised at most once per [`DEDUPLICATION_WINDOW`] for the same owner and application: what an
    /// unauthenticated caller can provoke at will. A delivery, a lapsed request and a ceiling are
    /// each caused by somebody already trusted and each say something the previous one did not.
    pub fn deduplicated(self) -> bool {
        matches!(self, Self::EnrollmentRequestedAgain | Self::EnrollmentReplayed | Self::EnrollmentContested)
    }

    /// The tone the console renders it in, on the expiry stages' scale.
    pub fn severity(self) -> &'static str {
        match self {
            Self::EnrollmentDelivered | Self::McpGrantCeiling | Self::CredentialRequestExpired => "INFO",
            Self::EnrollmentRequestedAgain | Self::EnrollmentContested => "WARN",
            Self::EnrollmentReplayed => "CRITICAL",
        }
    }
}

/// One announcement to one owner.
#[derive(Debug, Clone)]
pub struct Alert {
    pub kind: AlertKind,
    pub owner_id: Uuid,
    pub application_id: Option<Uuid>,
    pub application_name: Option<String>,
    pub credential_name: Option<String>,
    pub provider_name: Option<String>,
    pub detail: Option<String>,
}

impl Alert {
    pub fn new(kind: AlertKind, owner_id: Uuid) -> Self {
        Self {
            kind,
            owner_id,
            application_id: None,
            application_name: None,
            credential_name: None,
            provider_name: None,
            detail: None,
        }
    }

    pub fn application(mut self, id: Uuid, name: &str) -> Self {
        self.application_id = Some(id);
        self.application_name = Some(name.to_string());
        self
    }

    pub fn credential(mut self, credential_name: &str, provider_name: &str) -> Self {
        self.credential_name = Some(credential_name.to_string());
        self.provider_name = Some(provider_name.to_string());
        self
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// Now, at the precision the database keeps.
fn now() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

/// How long an alert of a [deduplicated](AlertKind::deduplicated) kind stands for the next ones.
pub const DEDUPLICATION_WINDOW: chrono::Duration = chrono::Duration::hours(1);

/// Writes the announcement, or nothing when the same one was raised within the window: the id of
/// the row written, if any. A failure is the caller's to decide about: most raise an alert beside
/// something that already happened, and log rather than undo it.
///
/// The check and the write are one statement, not one lock: two raised at the same instant may both
/// be written, which is the most a flood gets through.
pub async fn raise<'e, E>(db: E, alert: &Alert) -> Result<Option<Uuid>, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    let id = Uuid::new_v4();
    let at = now();
    let written = sqlx::query(
        "INSERT INTO notifications (id, kind, owner_id, application_id, application_name, credential_name, \
         provider_name, detail, created_at) SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9 \
         WHERE NOT $10 OR NOT EXISTS (SELECT 1 FROM notifications WHERE owner_id = $3 AND kind = $2 \
           AND application_id IS NOT DISTINCT FROM $4 AND created_at > $11)",
    )
    .bind(id)
    .bind(alert.kind.as_str())
    .bind(alert.owner_id)
    .bind(alert.application_id)
    .bind(truncate(alert.application_name.clone(), 120))
    .bind(truncate(alert.credential_name.clone(), 120))
    .bind(truncate(alert.provider_name.clone(), 120))
    .bind(truncate(alert.detail.clone(), 500))
    .bind(at)
    .bind(alert.kind.deduplicated())
    .bind(at - DEDUPLICATION_WINDOW)
    .execute(db)
    .await?
    .rows_affected();
    Ok((written == 1).then_some(id))
}

/// [`raise`], logging instead of failing: for an alert beside a change that has already committed.
pub async fn raise_or_log(db: &sqlx::PgPool, alert: &Alert) {
    if let Err(err) = raise(db, alert).await {
        tracing::error!("Could not record a {} notification for {}: {err}", alert.kind.as_str(), alert.owner_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_travel_as_their_stored_names() {
        for kind in AlertKind::ALL {
            assert_eq!(AlertKind::parse(kind.as_str()), Some(kind));
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
        }
        assert_eq!(AlertKind::parse("CREDENTIAL_EXPIRY"), None);
        assert_eq!(AlertKind::EnrollmentReplayed.severity(), "CRITICAL");
    }
}
