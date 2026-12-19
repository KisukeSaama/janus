//! Expiry announcements (`io.janus.notifications`): the stage model, the console feed, the daily
//! sweep and the mail.
//!
//! - `GET /api/admin/notifications?unreadOnly` — the caller's announcements and their unread count.
//! - `POST /api/admin/notifications/{id}/read` — marks one read (stamped once).
//! - `POST /api/admin/notifications/read` — marks all read and answers the fresh feed.
//! - `DELETE /api/admin/notifications/{id}` — dismisses one; the deadline stays on the credential.
//!
//! The menu is not cleared by being looked at: marking read and dismissing are choices.

pub mod mailer;
pub mod monitor;

use std::collections::HashMap;

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use janus_core::prelude::*;
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

/// How close a stored secret is to its recorded date (`credentials/ExpiryStage.java`). Ordered:
/// the stages escalate and never move backwards while the date stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExpiryStage {
    Notice,
    Warning,
    Expired,
}

impl ExpiryStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Notice => "NOTICE",
            Self::Warning => "WARNING",
            Self::Expired => "EXPIRED",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "NOTICE" => Some(Self::Notice),
            "WARNING" => Some(Self::Warning),
            "EXPIRED" => Some(Self::Expired),
            _ => None,
        }
    }

    /// The tone the console and the outbound channels render this stage in.
    pub fn severity(self) -> &'static str {
        match self {
            Self::Notice => "INFO",
            Self::Warning => "WARN",
            Self::Expired => "CRITICAL",
        }
    }

    pub fn audit_action(self) -> AuditAction {
        match self {
            Self::Notice => AuditAction::CredentialExpiryNotice,
            Self::Warning => AuditAction::CredentialExpiryWarning,
            Self::Expired => AuditAction::CredentialExpired,
        }
    }

    /// The stage reached at `now`, or none while the deadline is further off than the notice
    /// window. A deadline exactly on a threshold counts as reached.
    pub fn reached(
        expires_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        notice_days: u32,
        warning_days: u32,
    ) -> Option<Self> {
        let expires_at = expires_at?;
        if now >= expires_at {
            return Some(Self::Expired);
        }
        let remaining = expires_at - now;
        if remaining <= Duration::days(i64::from(warning_days)) {
            return Some(Self::Warning);
        }
        if remaining <= Duration::days(i64::from(notice_days)) {
            return Some(Self::Notice);
        }
        None
    }

    /// Whole days left, rounded away from zero, negative once the date has passed.
    pub fn days_remaining(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> i64 {
        let minutes = (expires_at - now).num_minutes();
        let days = (minutes.abs() + 1439) / 1440;
        if minutes < 0 { -days } else { days }
    }
}

/// A row of `notifications` (`Notification.java`). The sentence is not stored; the console renders
/// it from the stage and the names copied here when the announcement was raised.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub id: Uuid,
    pub stage: ExpiryStage,
    pub credential_id: Uuid,
    pub owner_id: Uuid,
    pub credential_name: String,
    pub provider_name: String,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub read_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
pub(crate) struct NotificationRow {
    id: Uuid,
    stage: String,
    credential_id: Uuid,
    owner_id: Uuid,
    credential_name: String,
    provider_name: String,
    expires_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
    read_at: Option<DateTime<Utc>>,
}

impl TryFrom<NotificationRow> for Notification {
    type Error = sqlx::Error;

    fn try_from(r: NotificationRow) -> Result<Self, sqlx::Error> {
        let stage = ExpiryStage::parse(&r.stage)
            .ok_or_else(|| sqlx::Error::Decode(format!("unknown expiry stage {:?}", r.stage).into()))?;
        Ok(Self {
            id: r.id,
            stage,
            credential_id: r.credential_id,
            owner_id: r.owner_id,
            credential_name: r.credential_name,
            provider_name: r.provider_name,
            expires_at: r.expires_at,
            created_at: r.created_at,
            read_at: r.read_at,
        })
    }
}

pub(crate) const NOTIFICATION_COLUMNS: &str =
    "id, stage, credential_id, owner_id, credential_name, provider_name, expires_at, created_at, read_at";

/// Only an expiry has a stage and a deadline; the monitor reads nothing else.
pub(crate) const EXPIRY_ONLY: &str = "kind = 'CREDENTIAL_EXPIRY'";

pub(crate) fn decode(rows: Vec<NotificationRow>) -> Result<Vec<Notification>, sqlx::Error> {
    rows.into_iter().map(Notification::try_from).collect()
}

/// The kind an expiry announcement is stored as.
pub const CREDENTIAL_EXPIRY: &str = "CREDENTIAL_EXPIRY";

/// `NotificationResponse`: the stage and the deadline rather than a countdown. An announcement of
/// another kind ([`janus_core::alerts::AlertKind`]) has no stage and no deadline, and names the
/// service it is about and, where it helps, a detail such as the address a key was delivered to.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationResponse {
    pub id: Uuid,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<ExpiryStage>,
    pub severity: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(with = "janus_core::json::instant_opt", skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(with = "janus_core::json::instant")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant_opt", skip_serializing_if = "Option::is_none")]
    pub read_at: Option<DateTime<Utc>>,
}

impl From<Notification> for NotificationResponse {
    fn from(n: Notification) -> Self {
        Self {
            id: n.id,
            kind: CREDENTIAL_EXPIRY.to_string(),
            stage: Some(n.stage),
            severity: n.stage.severity(),
            credential_id: Some(n.credential_id),
            credential_name: Some(n.credential_name),
            provider_name: Some(n.provider_name),
            application_id: None,
            application_name: None,
            detail: None,
            expires_at: Some(n.expires_at),
            created_at: n.created_at,
            read_at: n.read_at,
        }
    }
}

/// A row of the feed, whatever its kind.
#[derive(FromRow)]
pub(crate) struct FeedRow {
    id: Uuid,
    kind: String,
    stage: Option<String>,
    credential_id: Option<Uuid>,
    credential_name: Option<String>,
    provider_name: Option<String>,
    application_id: Option<Uuid>,
    application_name: Option<String>,
    detail: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    read_at: Option<DateTime<Utc>>,
}

pub(crate) const FEED_COLUMNS: &str = "id, kind, stage, credential_id, credential_name, provider_name, application_id, \
     application_name, detail, expires_at, created_at, read_at";

impl From<FeedRow> for NotificationResponse {
    fn from(r: FeedRow) -> Self {
        let stage = r.stage.as_deref().and_then(ExpiryStage::parse);
        let severity = match (stage, janus_core::alerts::AlertKind::parse(&r.kind)) {
            (Some(stage), _) => stage.severity(),
            (None, Some(kind)) => kind.severity(),
            (None, None) => "INFO",
        };
        Self {
            id: r.id,
            kind: r.kind,
            stage,
            severity,
            credential_id: r.credential_id,
            credential_name: r.credential_name,
            provider_name: r.provider_name,
            application_id: r.application_id,
            application_name: r.application_name,
            detail: r.detail,
            expires_at: r.expires_at,
            created_at: r.created_at,
            read_at: r.read_at,
        }
    }
}

/// `NotificationFeed`: the announcements and their unread count, so a badge costs one request.
#[derive(Debug, Serialize)]
pub struct NotificationFeed {
    pub items: Vec<NotificationResponse>,
    pub unread: i64,
}

/// Now, at the precision the database keeps, so what is answered is what was stored.
pub(crate) fn now_micros() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

// --- the service (NotificationService.java), scoped to the caller -----------------------------------

pub async fn feed(db: &PgPool, owner: Uuid, unread_only: bool) -> Result<NotificationFeed, sqlx::Error> {
    let sql = if unread_only {
        format!(
            "SELECT {FEED_COLUMNS} FROM notifications WHERE owner_id = $1 AND read_at IS NULL ORDER BY created_at DESC"
        )
    } else {
        format!("SELECT {FEED_COLUMNS} FROM notifications WHERE owner_id = $1 ORDER BY created_at DESC")
    };
    let items = sqlx::query_as::<_, FeedRow>(&sql).bind(owner).fetch_all(db).await?;
    let unread =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM notifications WHERE owner_id = $1 AND read_at IS NULL")
            .bind(owner)
            .fetch_one(db)
            .await?;
    Ok(NotificationFeed { items: items.into_iter().map(NotificationResponse::from).collect(), unread })
}

/// Somebody else's announcement is not a forbidden one: from where the caller stands it does not
/// exist.
fn not_found() -> ApiError {
    ApiError::not_found("Notification not found")
}

pub async fn mark_read(db: &PgPool, owner: Uuid, id: Uuid) -> ApiResult<NotificationResponse> {
    let sql = format!(
        "UPDATE notifications SET read_at = COALESCE(read_at, $3) WHERE id = $1 AND owner_id = $2 RETURNING {FEED_COLUMNS}"
    );
    let found = sqlx::query_as::<_, FeedRow>(&sql).bind(id).bind(owner).bind(now_micros()).fetch_all(db).await?;
    found.into_iter().next().map(NotificationResponse::from).ok_or_else(not_found)
}

pub async fn mark_all_read(db: &PgPool, owner: Uuid) -> Result<NotificationFeed, sqlx::Error> {
    sqlx::query("UPDATE notifications SET read_at = $2 WHERE read_at IS NULL AND owner_id = $1")
        .bind(owner)
        .bind(now_micros())
        .execute(db)
        .await?;
    feed(db, owner, false).await
}

/// Removes the announcement, not the deadline: a later stage is still announced when it arrives.
pub async fn dismiss(db: &PgPool, owner: Uuid, id: Uuid) -> ApiResult<()> {
    let done = sqlx::query("DELETE FROM notifications WHERE id = $1 AND owner_id = $2")
        .bind(id)
        .bind(owner)
        .execute(db)
        .await?;
    if done.rows_affected() == 0 { Err(not_found()) } else { Ok(()) }
}

// --- the controller (NotificationAdminController.java) ---------------------------------------------

/// Spring's `boolean` conversion: `true/on/yes/1` and `false/off/no/0`, any case; empty is the default.
fn bool_param(params: &HashMap<String, String>, name: &str, default: bool) -> ApiResult<bool> {
    match params.get(name).map(|v| v.trim().to_ascii_lowercase()) {
        None => Ok(default),
        Some(v) => match v.as_str() {
            "" => Ok(default),
            "true" | "on" | "yes" | "1" => Ok(true),
            "false" | "off" | "no" | "0" => Ok(false),
            _ => Err(ApiError::parameter(format!("Parameter '{name}' has an unusable value"))),
        },
    }
}

pub async fn list_handler(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiQuery(params): ApiQuery<HashMap<String, String>>,
) -> ApiResult<ApiJson<NotificationFeed>> {
    let unread_only = bool_param(&params, "unreadOnly", false)?;
    Ok(ApiJson(feed(&state.db, user.owner_filter(), unread_only).await?))
}

pub async fn mark_read_handler(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<ApiJson<NotificationResponse>> {
    Ok(ApiJson(mark_read(&state.db, user.owner_filter(), id).await?))
}

pub async fn mark_all_read_handler(
    State(state): State<AppState>,
    user: ConsoleUser,
) -> ApiResult<ApiJson<NotificationFeed>> {
    Ok(ApiJson(mark_all_read(&state.db, user.owner_filter()).await?))
}

/// A `void` handler: 200 with no body.
pub async fn dismiss_handler(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<StatusCode> {
    dismiss(&state.db, user.owner_filter(), id).await?;
    Ok(StatusCode::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(raw).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn stages_escalate_with_the_deadline_and_count_a_threshold_as_reached() {
        let now = at("2026-08-10T09:00:00Z");
        let reached = |days: i64| ExpiryStage::reached(Some(now + Duration::days(days)), now, 30, 7);
        assert_eq!(reached(45), None);
        assert_eq!(reached(30), Some(ExpiryStage::Notice));
        assert_eq!(reached(8), Some(ExpiryStage::Notice));
        assert_eq!(reached(7), Some(ExpiryStage::Warning));
        assert_eq!(reached(0), Some(ExpiryStage::Expired));
        assert_eq!(reached(-3), Some(ExpiryStage::Expired));
        assert_eq!(ExpiryStage::reached(None, now, 30, 7), None);
        assert!(ExpiryStage::Notice < ExpiryStage::Warning && ExpiryStage::Warning < ExpiryStage::Expired);
    }

    #[test]
    fn days_are_rounded_away_from_zero() {
        let now = at("2026-08-10T09:00:00Z");
        assert_eq!(ExpiryStage::days_remaining(now + Duration::hours(11), now), 1);
        assert_eq!(ExpiryStage::days_remaining(now + Duration::days(5), now), 5);
        assert_eq!(ExpiryStage::days_remaining(now - Duration::hours(1), now), -1);
        assert_eq!(ExpiryStage::days_remaining(now, now), 0);
    }

    #[test]
    fn severities_and_audit_actions_follow_the_stage() {
        assert_eq!(ExpiryStage::Notice.severity(), "INFO");
        assert_eq!(ExpiryStage::Warning.severity(), "WARN");
        assert_eq!(ExpiryStage::Expired.severity(), "CRITICAL");
        assert_eq!(ExpiryStage::Expired.audit_action(), AuditAction::CredentialExpired);
        assert_eq!(ExpiryStage::Warning.audit_action(), AuditAction::CredentialExpiryWarning);
        assert_eq!(ExpiryStage::Notice.audit_action(), AuditAction::CredentialExpiryNotice);
    }

    #[test]
    fn the_response_states_the_deadline_rather_than_a_countdown() {
        let n = Notification {
            id: Uuid::new_v4(),
            stage: ExpiryStage::Warning,
            credential_id: Uuid::new_v4(),
            owner_id: Uuid::new_v4(),
            credential_name: "payments-live".into(),
            provider_name: "Payments".into(),
            expires_at: at("2026-08-14T09:00:00Z"),
            created_at: at("2026-08-10T09:00:00Z"),
            read_at: None,
        };
        let json = serde_json::to_value(NotificationResponse::from(n)).unwrap();
        assert_eq!(json["stage"], "WARNING");
        assert_eq!(json["severity"], "WARN");
        assert_eq!(json["expiresAt"], "2026-08-14T09:00:00Z");
        assert!(json.get("readAt").is_none());
        assert!(json.get("daysRemaining").is_none());
        let keys: Vec<&String> = json.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "id",
                "kind",
                "stage",
                "severity",
                "credentialId",
                "credentialName",
                "providerName",
                "expiresAt",
                "createdAt"
            ]
        );
        assert_eq!(json["kind"], "CREDENTIAL_EXPIRY");
    }

    #[test]
    fn an_alert_has_a_kind_and_no_deadline() {
        let row = FeedRow {
            id: Uuid::new_v4(),
            kind: "ENROLLMENT_DELIVERED".into(),
            stage: None,
            credential_id: None,
            credential_name: None,
            provider_name: None,
            application_id: Some(Uuid::new_v4()),
            application_name: Some("orders".into()),
            detail: Some("203.0.113.7".into()),
            expires_at: None,
            created_at: at("2026-08-10T09:00:00Z"),
            read_at: None,
        };
        let json = serde_json::to_value(NotificationResponse::from(row)).unwrap();
        assert_eq!(json["kind"], "ENROLLMENT_DELIVERED");
        assert_eq!(json["severity"], "INFO");
        assert_eq!(json["applicationName"], "orders");
        assert!(json.get("stage").is_none() && json.get("expiresAt").is_none());
    }

    #[test]
    fn unread_only_reads_like_a_spring_boolean() {
        let p = |v: &str| HashMap::from([("unreadOnly".to_string(), v.to_string())]);
        assert!(!bool_param(&HashMap::new(), "unreadOnly", false).unwrap());
        assert!(bool_param(&p("true"), "unreadOnly", false).unwrap());
        assert!(bool_param(&p("YES"), "unreadOnly", false).unwrap());
        assert!(!bool_param(&p("0"), "unreadOnly", false).unwrap());
        assert!(!bool_param(&p(""), "unreadOnly", false).unwrap());
        let err = bool_param(&p("maybe"), "unreadOnly", false).unwrap_err();
        assert_eq!(err.detail(), Some("Parameter 'unreadOnly' has an unusable value"));
    }
}
