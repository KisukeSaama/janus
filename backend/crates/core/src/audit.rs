//! The write side of the audit journal (`audit/AuditService.java`, `AuditEventWriter.java`,
//! `AuditWriterConfig.java`). The read side (listing, CSV, retention) is the audit crate's.
//!
//! Every record is its own statement on the pool, outside whatever transaction the caller holds,
//! so a denied or failed operation is still journalled when that transaction rolls back
//! (`REQUIRES_NEW`). Administrative, system and sign-in records are written inline; gateway
//! decisions go through a bounded queue (2048) drained by one writer task, written inline when the
//! queue is full rather than dropped, and drained on shutdown.

use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::auth::ConsoleUser;
use crate::context;

const ACTOR_ID_LIMIT: usize = 120;
const PATH_LIMIT: usize = 500;
const DETAIL_LIMIT: usize = 500;
const LABEL_LIMIT: usize = 120;
const QUEUE_CAPACITY: usize = 2048;

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(self) -> &'static str { match self { $($name::$variant => $text),+ } }
        }
        impl std::str::FromStr for $name {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, String> {
                match s { $($text => Ok($name::$variant),)+ other => Err(format!("unknown {}: {other}", stringify!($name))) }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.as_str()) }
        }
        crate::pg_text_enum!($name);
    };
}

text_enum!(
    /// What was attempted (`AuditAction.java`). Stored as text.
    AuditAction {
        ApplicationCreated = "APPLICATION_CREATED",
        ApplicationUpdated = "APPLICATION_UPDATED",
        ApplicationDeleted = "APPLICATION_DELETED",
        ApplicationKeyRotated = "APPLICATION_KEY_ROTATED",
        ProviderCreated = "PROVIDER_CREATED",
        ProviderUpdated = "PROVIDER_UPDATED",
        ProviderDeleted = "PROVIDER_DELETED",
        ProviderCachePurged = "PROVIDER_CACHE_PURGED",
        CredentialCreated = "CREDENTIAL_CREATED",
        CredentialUpdated = "CREDENTIAL_UPDATED",
        CredentialDeleted = "CREDENTIAL_DELETED",
        CredentialExpiryNotice = "CREDENTIAL_EXPIRY_NOTICE",
        CredentialExpiryWarning = "CREDENTIAL_EXPIRY_WARNING",
        CredentialExpired = "CREDENTIAL_EXPIRED",
        CredentialAuthorizationStarted = "CREDENTIAL_AUTHORIZATION_STARTED",
        CredentialAuthorized = "CREDENTIAL_AUTHORIZED",
        CredentialAuthorizationRevoked = "CREDENTIAL_AUTHORIZATION_REVOKED",
        GrantCreated = "GRANT_CREATED",
        GrantUpdated = "GRANT_UPDATED",
        GrantDeleted = "GRANT_DELETED",
        GatewayRequest = "GATEWAY_REQUEST",
        GatewayAuthentication = "GATEWAY_AUTHENTICATION",
        GatewayCachePurged = "GATEWAY_CACHE_PURGED",
        OauthTokenIssued = "OAUTH_TOKEN_ISSUED",
        OauthTokenReplayed = "OAUTH_TOKEN_REPLAYED",
        AccountCreated = "ACCOUNT_CREATED",
        AccountUpdated = "ACCOUNT_UPDATED",
        AccountDeleted = "ACCOUNT_DELETED",
        AccountPasswordChanged = "ACCOUNT_PASSWORD_CHANGED",
        AccountRecordsTransferred = "ACCOUNT_RECORDS_TRANSFERRED",
        AccountSignedIn = "ACCOUNT_SIGNED_IN",
        AccountSignedOut = "ACCOUNT_SIGNED_OUT",
        SettingsUpdated = "SETTINGS_UPDATED",
        McpClientAuthorized = "MCP_CLIENT_AUTHORIZED",
        McpClientRevoked = "MCP_CLIENT_REVOKED",
        CredentialRequested = "CREDENTIAL_REQUESTED",
        CredentialProvided = "CREDENTIAL_PROVIDED",
        CredentialRequestExpired = "CREDENTIAL_REQUEST_EXPIRED",
        EnrollmentRequested = "ENROLLMENT_REQUESTED",
        EnrollmentApproved = "ENROLLMENT_APPROVED",
        EnrollmentDenied = "ENROLLMENT_DENIED",
        EnrollmentDelivered = "ENROLLMENT_DELIVERED",
        EnrollmentReplayed = "ENROLLMENT_REPLAYED",
        AdminAuthentication = "ADMIN_AUTHENTICATION",
    }
);

text_enum!(
    /// Who caused an event (`AuditActor.java`).
    AuditActor { Admin = "ADMIN", Application = "APPLICATION", System = "SYSTEM" }
);

text_enum!(
    /// How an attempt ended (`AuditOutcome.java`).
    AuditOutcome { Success = "SUCCESS", Denied = "DENIED", Throttled = "THROTTLED", Error = "ERROR" }
);

/// One gateway decision (`AuditService.GatewayEvent`). `detail` never carries credential material.
#[derive(Debug, Clone)]
pub struct GatewayEvent {
    pub application_id: Option<Uuid>,
    pub owner_id: Option<Uuid>,
    pub outcome: AuditOutcome,
    pub provider_id: Option<Uuid>,
    pub method: Option<String>,
    pub path: Option<String>,
    pub status: Option<i32>,
    pub detail: Option<String>,
    /// Captured on the request task: the write happens elsewhere.
    pub correlation_id: String,
}

/// A row of `audit_events`, as written.
#[derive(Debug, Clone)]
pub struct AuditRecord {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,
    pub actor_type: AuditActor,
    pub actor_id: Option<String>,
    pub actor_label: Option<String>,
    pub owner_id: Option<Uuid>,
    pub action: AuditAction,
    pub outcome: AuditOutcome,
    pub provider_id: Option<Uuid>,
    pub request_method: Option<String>,
    pub request_path: Option<String>,
    pub status_code: Option<i32>,
    pub detail: Option<String>,
    pub correlation_id: String,
}

impl AuditRecord {
    /// Stamped now, when the event happens, not when it is written.
    pub fn new(actor: AuditActor, actor_id: Option<String>, action: AuditAction, outcome: AuditOutcome) -> Self {
        Self {
            id: Uuid::new_v4(),
            occurred_at: Utc::now(),
            actor_type: actor,
            actor_id: truncate(actor_id, ACTOR_ID_LIMIT),
            actor_label: None,
            owner_id: None,
            action,
            outcome,
            provider_id: None,
            request_method: None,
            request_path: None,
            status_code: None,
            detail: None,
            correlation_id: context::correlation_id(),
        }
    }
}

/// `value.substring(0, min(length, max))`, counted in UTF-16 units like Java, without splitting a
/// character.
pub fn truncate(value: Option<String>, max: usize) -> Option<String> {
    value.map(|v| {
        let mut units = 0;
        for (i, c) in v.char_indices() {
            units += c.len_utf16();
            if units > max {
                return v[..i].to_string();
            }
        }
        v
    })
}

pub struct AuditService {
    db: PgPool,
    queue: std::sync::Mutex<Option<mpsc::Sender<AuditRecord>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl AuditService {
    /// Starts the gateway writer on the current runtime.
    pub fn new(db: PgPool) -> Self {
        let (queue, mut rx) = mpsc::channel::<AuditRecord>(QUEUE_CAPACITY);
        let writer_db = db.clone();
        let worker = tokio::spawn(async move {
            while let Some(record) = rx.recv().await {
                if let Err(err) = write(&writer_db, &record).await {
                    tracing::error!(
                        "Failed to record a gateway audit event [correlationId={}]: {err}",
                        record.correlation_id
                    );
                }
            }
        });
        Self { db, queue: std::sync::Mutex::new(Some(queue)), worker: Mutex::new(Some(worker)) }
    }

    /// An administrative change made by `actor` (None: Janus acting on its own, recorded as SYSTEM).
    /// No outcome: a change that failed rolled back and there is nothing to record.
    pub async fn record_admin(
        &self,
        actor: Option<&ConsoleUser>,
        action: AuditAction,
        provider_id: Option<Uuid>,
        stated: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let record = match actor {
            None => {
                let mut r = AuditRecord::new(AuditActor::System, None, action, AuditOutcome::Success);
                r.detail = truncate(stated.map(str::to_string), DETAIL_LIMIT);
                r
            }
            Some(user) => {
                let mut r =
                    AuditRecord::new(AuditActor::Admin, Some(user.id.to_string()), action, AuditOutcome::Success);
                r.detail = truncate(user.audit_detail(stated), DETAIL_LIMIT);
                r.actor_label = truncate(Some(user.username.clone()), LABEL_LIMIT);
                r.owner_id = Some(user.id);
                r
            }
        };
        let mut record = record;
        record.provider_id = provider_id;
        write(&self.db, &record).await
    }

    /// Something Janus did on its own schedule.
    pub async fn record_system(
        &self,
        action: AuditAction,
        provider_id: Option<Uuid>,
        detail: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let mut record = AuditRecord::new(AuditActor::System, None, action, AuditOutcome::Success);
        record.provider_id = provider_id;
        record.detail = truncate(detail.map(str::to_string), DETAIL_LIMIT);
        write(&self.db, &record).await
    }

    /// A refused sign-in on either authenticated surface.
    pub async fn record_authentication_denied(
        &self,
        actor: AuditActor,
        action: AuditAction,
        method: &str,
        path: &str,
        status: u16,
        detail: &str,
    ) -> Result<(), sqlx::Error> {
        let mut record = AuditRecord::new(actor, None, action, AuditOutcome::Denied);
        record.request_method = Some(method.to_string());
        record.request_path = truncate(Some(path.to_string()), PATH_LIMIT);
        record.status_code = Some(i32::from(status));
        record.detail = truncate(Some(detail.to_string()), DETAIL_LIMIT);
        write(&self.db, &record).await
    }

    /// A gateway decision, written off the request path. When the queue is full the write happens
    /// here instead (CallerRunsPolicy); a failure is logged, never returned.
    pub async fn record_gateway(&self, decision: GatewayEvent) {
        let mut record = AuditRecord::new(
            AuditActor::Application,
            decision.application_id.map(|id| id.to_string()),
            AuditAction::GatewayRequest,
            decision.outcome,
        );
        record.provider_id = decision.provider_id;
        record.detail = truncate(decision.detail, DETAIL_LIMIT);
        record.request_method = decision.method;
        record.request_path = truncate(decision.path, PATH_LIMIT);
        record.status_code = decision.status;
        record.correlation_id = decision.correlation_id;
        record.owner_id = decision.owner_id;
        let queue = self.queue.lock().unwrap().clone();
        let refused = match queue {
            Some(queue) => match queue.try_send(record) {
                Ok(()) => None,
                Err(mpsc::error::TrySendError::Full(r) | mpsc::error::TrySendError::Closed(r)) => Some(r),
            },
            None => Some(record),
        };
        match refused {
            None => {}
            Some(record) => {
                if let Err(err) = write(&self.db, &record).await {
                    tracing::error!(
                        "Failed to record a gateway audit event [correlationId={}]: {err}",
                        record.correlation_id
                    );
                }
            }
        }
    }

    /// Writes a prepared record inline.
    pub async fn write(&self, record: &AuditRecord) -> Result<(), sqlx::Error> {
        write(&self.db, record).await
    }

    /// Waits (up to 10 s) for queued gateway events to be written. Called once at shutdown.
    pub async fn drain(&self) {
        let handle = self.worker.lock().await.take();
        if let Some(handle) = handle {
            // The writer ends once every sender is gone; later events are written inline.
            drop(self.queue.lock().unwrap().take());
            if tokio::time::timeout(Duration::from_secs(10), handle).await.is_err() {
                tracing::warn!("Audit writer did not drain within 10 s; the tail of the queue is lost");
            }
        }
    }
}

async fn write(db: &PgPool, r: &AuditRecord) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_events (id, occurred_at, actor_type, actor_id, actor_label, owner_id, action, outcome, \
         provider_id, request_method, request_path, status_code, detail, correlation_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(r.id)
    .bind(r.occurred_at)
    .bind(r.actor_type)
    .bind(&r.actor_id)
    .bind(&r.actor_label)
    .bind(r.owner_id)
    .bind(r.action)
    .bind(r.outcome)
    .bind(r.provider_id)
    .bind(&r.request_method)
    .bind(&r.request_path)
    .bind(r.status_code)
    .bind(&r.detail)
    .bind(&r.correlation_id)
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_counts_utf16_units() {
        assert_eq!(truncate(Some("abcdef".into()), 3).unwrap(), "abc");
        assert_eq!(truncate(Some("ab".into()), 3).unwrap(), "ab");
        assert_eq!(truncate(Some("a😀b".into()), 2).unwrap(), "a");
        assert_eq!(truncate(None, 3), None);
    }

    #[test]
    fn actions_travel_as_java_names() {
        assert_eq!(AuditAction::AdminAuthentication.as_str(), "ADMIN_AUTHENTICATION");
        assert_eq!("GATEWAY_REQUEST".parse::<AuditAction>().unwrap(), AuditAction::GatewayRequest);
        assert_eq!(serde_json::to_string(&AuditOutcome::Throttled).unwrap(), "\"THROTTLED\"");
        assert_eq!(AuditAction::ALL.len(), 44);
    }
}
