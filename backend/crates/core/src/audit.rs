//! The write side of the audit journal (`audit/AuditService.java`, `AuditEventWriter.java`,
//! `AuditWriterConfig.java`). The read side (listing, CSV, retention) is the audit crate's.
//!
//! Every record is its own statement on the pool, outside whatever transaction the caller holds,
//! so a denied or failed operation is still journalled when that transaction rolls back
//! (`REQUIRES_NEW`). Administrative, system and sign-in records are written inline; gateway
//! decisions go through a bounded queue (2048) drained by one writer task. The writer takes up to
//! 256 records, or whatever arrived within 20 ms of the first, and writes them with one multi-row
//! INSERT; a batch that fails is written again row by row, so one bad row loses nothing else. When
//! the queue is full the request waits for room (backpressure): a record is never dropped. The
//! queue is flushed on shutdown.

use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::auth::ConsoleUser;
use crate::context;

const ACTOR_ID_LIMIT: usize = 120;
const PATH_LIMIT: usize = 500;
const DETAIL_LIMIT: usize = 500;
const LABEL_LIMIT: usize = 120;
const QUEUE_CAPACITY: usize = 2048;
/// The most gateway records one INSERT carries.
const BATCH_ROWS: usize = 256;
/// How long the writer waits, after the first record of a batch, for more to arrive.
const BATCH_WINDOW: Duration = Duration::from_millis(20);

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
        DelegationGranted = "DELEGATION_GRANTED",
        DelegationUpdated = "DELEGATION_UPDATED",
        DelegationRevoked = "DELEGATION_REVOKED",
        DelegationAssumed = "DELEGATION_ASSUMED",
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
    /// How long the gateway spent on the call, measured on the request task. None when the event
    /// is not a proxied call (a token exchange, a WebSocket's journal lines).
    pub duration: Option<Duration>,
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
    /// Milliseconds a proxied call took; null for everything else.
    pub duration_ms: Option<i32>,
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
            duration_ms: None,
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

/// A duration as the column holds it: whole milliseconds, rounded down, and the column's maximum
/// (about 24 days) for anything longer.
fn whole_millis(duration: Duration) -> i32 {
    i32::try_from(duration.as_millis()).unwrap_or(i32::MAX)
}

pub struct AuditService {
    db: PgPool,
    queue: std::sync::Mutex<Option<mpsc::Sender<AuditRecord>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl AuditService {
    /// Starts the gateway writer on the current runtime. Once `shutdown` is cancelled the writer no
    /// longer waits for a batch to fill: whatever is queued is written at once.
    pub fn new(db: PgPool, shutdown: CancellationToken) -> Self {
        let (queue, rx) = mpsc::channel::<AuditRecord>(QUEUE_CAPACITY);
        let worker = tokio::spawn(run_writer(db.clone(), rx, shutdown));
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
                // In the journal of whoever owns what changed: a delegate's change is the owner's to
                // read, under the delegate's name.
                r.owner_id = Some(user.owner_filter());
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

    /// A gateway decision, written off the request path. When the queue is full this waits for
    /// room rather than dropping the record or writing it here; once the writer has been drained
    /// (shutdown) the record is written inline. A failure is logged, never returned.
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
        record.duration_ms = decision.duration.map(whole_millis);
        record.correlation_id = decision.correlation_id;
        record.owner_id = decision.owner_id;
        let queue = self.queue.lock().unwrap().clone();
        let refused = match queue {
            Some(queue) => match queue.send(record).await {
                Ok(()) => None,
                Err(mpsc::error::SendError(r)) => Some(r),
            },
            None => Some(record),
        };
        if let Some(record) = refused {
            write_logged(&self.db, &record).await;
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

/// The gateway writer: one batch at a time until every sender is gone and the queue is empty.
async fn run_writer(db: PgPool, mut rx: mpsc::Receiver<AuditRecord>, shutdown: CancellationToken) {
    let mut batch = Vec::with_capacity(BATCH_ROWS);
    loop {
        if rx.recv_many(&mut batch, BATCH_ROWS).await == 0 {
            return;
        }
        let deadline = tokio::time::Instant::now() + BATCH_WINDOW;
        while batch.len() < BATCH_ROWS && !shutdown.is_cancelled() {
            let room = BATCH_ROWS - batch.len();
            let more = tokio::select! {
                n = rx.recv_many(&mut batch, room) => n,
                () = tokio::time::sleep_until(deadline) => break,
                () = shutdown.cancelled() => break,
            };
            if more == 0 {
                break;
            }
        }
        write_batch(&db, &batch).await;
        batch.clear();
    }
}

/// One multi-row INSERT; when it fails, each row on its own, so that only a row that cannot be
/// written is lost (and logged, as a single write would be).
async fn write_batch(db: &PgPool, batch: &[AuditRecord]) {
    match batch {
        [] => {}
        [one] => write_logged(db, one).await,
        _ => {
            if let Err(err) = insert_many(db, batch).await {
                tracing::warn!(
                    "Failed to record {} gateway audit events at once, writing them one by one: {err}",
                    batch.len()
                );
                for record in batch {
                    write_logged(db, record).await;
                }
            }
        }
    }
}

async fn write_logged(db: &PgPool, record: &AuditRecord) {
    if let Err(err) = write(db, record).await {
        tracing::error!("Failed to record a gateway audit event [correlationId={}]: {err}", record.correlation_id);
    }
}

async fn insert_many(db: &PgPool, batch: &[AuditRecord]) -> Result<(), sqlx::Error> {
    let column = |f: fn(&AuditRecord) -> Option<&str>| batch.iter().map(f).collect::<Vec<_>>();
    sqlx::query(
        "INSERT INTO audit_events (id, occurred_at, actor_type, actor_id, actor_label, owner_id, action, outcome, \
         provider_id, request_method, request_path, status_code, detail, correlation_id, duration_ms) \
         SELECT * FROM UNNEST($1::uuid[], $2::timestamptz[], $3::text[], $4::text[], $5::text[], $6::uuid[], \
         $7::text[], $8::text[], $9::uuid[], $10::text[], $11::text[], $12::int4[], $13::text[], $14::text[], \
         $15::int4[])",
    )
    .bind(batch.iter().map(|r| r.id).collect::<Vec<_>>())
    .bind(batch.iter().map(|r| r.occurred_at).collect::<Vec<_>>())
    .bind(batch.iter().map(|r| r.actor_type.as_str()).collect::<Vec<_>>())
    .bind(column(|r| r.actor_id.as_deref()))
    .bind(column(|r| r.actor_label.as_deref()))
    .bind(batch.iter().map(|r| r.owner_id).collect::<Vec<_>>())
    .bind(batch.iter().map(|r| r.action.as_str()).collect::<Vec<_>>())
    .bind(batch.iter().map(|r| r.outcome.as_str()).collect::<Vec<_>>())
    .bind(batch.iter().map(|r| r.provider_id).collect::<Vec<_>>())
    .bind(column(|r| r.request_method.as_deref()))
    .bind(column(|r| r.request_path.as_deref()))
    .bind(batch.iter().map(|r| r.status_code).collect::<Vec<_>>())
    .bind(column(|r| r.detail.as_deref()))
    .bind(batch.iter().map(|r| r.correlation_id.as_str()).collect::<Vec<_>>())
    .bind(batch.iter().map(|r| r.duration_ms).collect::<Vec<_>>())
    .execute(db)
    .await?;
    Ok(())
}

async fn write(db: &PgPool, r: &AuditRecord) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_events (id, occurred_at, actor_type, actor_id, actor_label, owner_id, action, outcome, \
         provider_id, request_method, request_path, status_code, detail, correlation_id, duration_ms) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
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
    .bind(r.duration_ms)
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
    fn a_duration_is_stored_in_whole_milliseconds() {
        assert_eq!(whole_millis(Duration::from_micros(1999)), 1);
        assert_eq!(whole_millis(Duration::ZERO), 0);
        assert_eq!(whole_millis(Duration::from_secs(u64::MAX)), i32::MAX);
    }

    #[test]
    fn actions_travel_as_java_names() {
        assert_eq!(AuditAction::AdminAuthentication.as_str(), "ADMIN_AUTHENTICATION");
        assert_eq!("GATEWAY_REQUEST".parse::<AuditAction>().unwrap(), AuditAction::GatewayRequest);
        assert_eq!(serde_json::to_string(&AuditOutcome::Throttled).unwrap(), "\"THROTTLED\"");
        assert_eq!(AuditAction::ALL.len(), 48);
    }
}
