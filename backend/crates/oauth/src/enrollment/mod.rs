//! A service fetches its own key: OAuth 2.0 device authorization (RFC 8628).
//!
//! An application's identifier is not a secret and may be committed; its key is, and nobody but the
//! service should ever hold it. Handing it over has always meant a person copying it out of the
//! console into a secret store, and an assistant onboarding a service on its own cannot do that
//! without reading the key, which is the one thing it must never do. So the service asks for it:
//!
//! 1. At first boot it posts its identifier to `/oauth/device_authorization` and gets a device code
//!    (its bearer for what follows, kept to itself) and a short user code it prints.
//! 2. A person approves that code in the console (`/enroll`), seeing which service asked, from
//!    which address, with which client. Within narrow limits the assistant that registered the
//!    service may approve it instead (the `approve_enrollment` tool, `crate::tools`).
//! 3. The service, polling `/oauth/token` with `grant_type=urn:ietf:params:oauth:grant-type:device_code`,
//!    receives a freshly issued key once, exactly as a rotation would issue it: the previous key and
//!    the tokens it was exchanged for stop working.
//!
//! Nothing here can be redeemed twice. A device code presented after its final answer is a copy in
//! somebody else's hands, and the owner is told. A second enrolment for a service that already has
//! its key, and an approval refused because two were waiting at once, are told too.
//!
//! OpenBao response wrapping was the other way to deliver a key and was rejected: a wrap token is a
//! bearer for the key, so whoever relays it to the service (the assistant) holds the key for as long
//! as it is unopened, and detecting that it was opened by somebody else comes after the fact.

pub mod console;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use janus_core::alerts::{self, Alert, AlertKind};
use janus_core::audit::{AuditAction, AuditActor, AuditOutcome, AuditRecord, truncate};
use janus_core::auth::ConsoleUser;
use janus_core::auth::applications::GatewayPrincipal;
use janus_core::error::ApiError;
use janus_core::state::AppState;
use serde::Serialize;
use uuid::Uuid;

use crate::support::{Failure, OAuthError, digest, random_value, trim_slash};
use crate::token::service::{TokenResponse, parse_client_id, prepare_grant};

/// The grant type a device polls the token endpoint with.
pub const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// Lets a device code be recognised in a log or a test, as `jns_` marks a key.
pub const DEVICE_CODE_PREFIX: &str = "jnd_";
/// RFC 8628 §6.1: twenty consonants, no vowels (no words), no lookalikes.
const ALPHABET: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";
const USER_CODE_LENGTH: usize = 8;
/// RFC 8628 §3.2's default.
const INTERVAL_SECONDS: i32 = 5;
/// A client that waits its interval can arrive a little early through a slower request before it.
const POLL_TOLERANCE_MILLIS: i64 = 1000;
/// More than this many waiting (or approved and uncollected) for one service is somebody flooding
/// its identifier.
const MAX_PENDING: i64 = 5;
/// Kept after the request, so a late replay is still recognised as one.
const RETENTION_DAYS: i64 = 7;
const AUTHORIZATION_PATH: &str = "/oauth/device_authorization";
const TOKEN_PATH: &str = "/oauth/token";

/* ── Codes ─────────────────────────────────────────────────────────── */

fn now() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

fn new_user_code() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    (0..USER_CODE_LENGTH).map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char).collect()
}

/// `BCDF-GHJK`, as the service prints it and a person reads it.
pub fn display_user_code(code: &str) -> String {
    format!("{}-{}", &code[..4], &code[4..])
}

/// What a person typed, as stored: upper case, dash and spaces ignored. None when it cannot be a
/// code at all, so nothing is looked up for it.
pub fn normalise_user_code(raw: &str) -> Option<String> {
    let code: String = raw.chars().filter(|c| *c != '-' && !c.is_whitespace()).collect::<String>().to_ascii_uppercase();
    (code.len() == USER_CODE_LENGTH && code.bytes().all(|b| ALPHABET.contains(&b))).then_some(code)
}

/* ── Records ───────────────────────────────────────────────────────── */

/// Where an enrolment stands. Stored upper case; the console reads it lower case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pending,
    Approved,
    Denied,
    Delivered,
}

impl Status {
    fn parse(raw: &str) -> Self {
        match raw {
            "APPROVED" => Self::Approved,
            "DENIED" => Self::Denied,
            "DELIVERED" => Self::Delivered,
            _ => Self::Pending,
        }
    }
}

/// An enrolment and the service it is for.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Enrollment {
    pub id: Uuid,
    pub application_id: Uuid,
    pub application_name: String,
    pub owner_id: Uuid,
    pub application_enabled: bool,
    pub enrolled_at: Option<DateTime<Utc>>,
    pub application_created_at: DateTime<Utc>,
    pub created_by_mcp_connection: Option<Uuid>,
    status: String,
    pub requester_address: Option<String>,
    pub requester_agent: Option<String>,
    pub requested_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    decided_at: Option<DateTime<Utc>>,
    poll_interval_seconds: i32,
    last_polled_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    replay_alerted_at: Option<DateTime<Utc>>,
}

const COLUMNS: &str = "e.id, e.application_id, a.name AS application_name, a.owner_id, (a.enabled AND o.enabled) AS application_enabled, \
     a.enrolled_at, a.created_at AS application_created_at, a.created_by_mcp_connection, e.status, e.requester_address, \
     e.requester_agent, e.requested_at, e.expires_at, e.decided_at, e.poll_interval_seconds, e.last_polled_at, e.closed_at, \
     e.replay_alerted_at FROM application_enrollments e JOIN applications a ON a.id = e.application_id \
     JOIN accounts o ON o.id = a.owner_id";

impl Enrollment {
    pub fn status(&self) -> Status {
        Status::parse(&self.status)
    }

    /// Past its deadline without having been delivered or refused.
    pub fn expired_at(&self, at: DateTime<Utc>) -> bool {
        matches!(self.status(), Status::Pending | Status::Approved) && at >= self.expires_at
    }

    /// Waiting for somebody to decide, and still in time to.
    pub fn pending(&self) -> bool {
        self.status() == Status::Pending && !self.expired_at(Utc::now())
    }

    /// The word the console reads.
    pub fn status_word(&self) -> &'static str {
        if self.expired_at(Utc::now()) {
            return "expired";
        }
        match self.status() {
            Status::Pending => "pending",
            Status::Approved => "approved",
            Status::Denied => "denied",
            Status::Delivered => "delivered",
        }
    }
}

/// Somebody's own enrolment by the code their service printed: unknown and somebody else's are the
/// same `None`. An expired one is still found, for a week, so the page can say it expired rather
/// than that the code was never real.
pub async fn find(state: &AppState, owner: Uuid, user_code: &str) -> Result<Option<Enrollment>, sqlx::Error> {
    let Some(code) = normalise_user_code(user_code) else { return Ok(None) };
    let found =
        sqlx::query_as::<_, Enrollment>(&format!("SELECT {COLUMNS} WHERE e.user_code_hash = $1 AND a.owner_id = $2"))
            .bind(digest(&code))
            .bind(owner)
            .fetch_optional(&state.db)
            .await?;
    Ok(found)
}

/// What still contends for a service's key: waiting for a decision, or approved and not yet
/// collected. An approved enrolment is a key about to be issued, so a second one beside it is as
/// much a race for the identity as two waiting at once. `$1` is the service, `$2` an enrolment to
/// leave out, `$3` now.
const CONTENDING: &str = "SELECT count(*) FROM application_enrollments WHERE application_id = $1 AND id <> $2 \
     AND (status = 'PENDING' OR (status = 'APPROVED' AND closed_at IS NULL)) AND expires_at > $3";

/// How many other enrolments for the same service contend with this one.
pub async fn others_pending(state: &AppState, enrollment: &Enrollment) -> Result<i64, sqlx::Error> {
    contending(&state.db, enrollment).await
}

async fn contending<'e>(db: impl sqlx::PgExecutor<'e>, enrollment: &Enrollment) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(CONTENDING)
        .bind(enrollment.application_id)
        .bind(enrollment.id)
        .bind(Utc::now())
        .fetch_one(db)
        .await
}

/// Whether this service has an enrolment other than this one that a person or an assistant has
/// already let through, collected or not: approving another is then a re-key, never a first key.
pub async fn approved_before(state: &AppState, enrollment: &Enrollment) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM application_enrollments WHERE application_id = $1 AND id <> $2 \
         AND status IN ('APPROVED', 'DELIVERED'))",
    )
    .bind(enrollment.application_id)
    .bind(enrollment.id)
    .fetch_one(&state.db)
    .await
}

/// `requester_agent` as stored: one line, bounded.
fn agent_of(agent: Option<&str>) -> Option<String> {
    let cleaned: String = agent?.chars().filter(|c| !c.is_control()).collect();
    truncate(Some(cleaned.trim().to_string()).filter(|a| !a.is_empty()), 255)
}

/// An event the service caused, journalled under its own name and its owner's registry.
async fn journal(
    state: &AppState,
    action: AuditAction,
    outcome: AuditOutcome,
    enrollment_app: (Uuid, Uuid),
    path: &str,
    status: u16,
    detail: String,
) -> Result<(), sqlx::Error> {
    let (application_id, owner_id) = enrollment_app;
    let mut record = AuditRecord::new(AuditActor::Application, Some(application_id.to_string()), action, outcome);
    record.owner_id = Some(owner_id);
    record.request_method = Some("POST".into());
    record.request_path = Some(path.into());
    record.status_code = Some(i32::from(status));
    record.detail = truncate(Some(detail), 500);
    state.audit.write(&record).await
}

/* ── RFC 8628 §3.1–3.2: the device asks ─────────────────────────────── */

/// The answer to a device authorization request (RFC 8628 §3.2).
#[derive(Debug, Clone, Serialize)]
pub struct DeviceAuthorization {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(sqlx::FromRow)]
struct ApplicationFacts {
    id: Uuid,
    name: String,
    owner_id: Uuid,
    enabled: bool,
    enrolled_at: Option<DateTime<Utc>>,
}

/// Opens an enrolment for an application, by its identifier alone. Unknown and disabled
/// identifiers are refused the same way, as the token endpoint refuses a wrong secret.
pub async fn authorize_device(
    state: &AppState,
    client_id: Option<&str>,
    address: &str,
    agent: Option<&str>,
) -> Result<DeviceAuthorization, Failure> {
    let application_id = parse_client_id(client_id)?;
    // The service's row is held until the new enrolment is in, so requests arriving together are
    // counted one after the other and the ceiling holds.
    let mut tx = state.db.begin().await?;
    let application = sqlx::query_as::<_, ApplicationFacts>(
        "SELECT id, name, owner_id, enabled, enrolled_at FROM applications WHERE id = $1 FOR UPDATE",
    )
    .bind(application_id)
    .fetch_optional(&mut *tx)
    .await?
    .filter(|a| a.enabled)
    .ok_or_else(OAuthError::invalid_client)?;

    let at = now();
    let waiting: i64 =
        sqlx::query_scalar(CONTENDING).bind(application.id).bind(Uuid::nil()).bind(at).fetch_one(&mut *tx).await?;
    if waiting >= MAX_PENDING {
        return Err(OAuthError::invalid_request(
            "Too many enrolments are already waiting for this service; approve or deny them in the console",
        )
        .into());
    }

    let ttl = state.config.onboarding.enrollment_ttl;
    let expires_at = at + chrono::Duration::from_std(ttl).unwrap_or(chrono::Duration::minutes(15));
    let device_code = format!("{DEVICE_CODE_PREFIX}{}", random_value(32));
    let agent = agent_of(agent);
    let address = truncate(Some(address.to_string()), 64);
    // Twenty to the eighth is large enough that a collision is rare and small enough that one is
    // possible; the unique index decides, and a fresh code is drawn.
    let mut user_code = new_user_code();
    for attempt in 0..5 {
        // A savepoint per attempt: a collision aborts only the attempt, not the transaction.
        let mut attempt_tx = sqlx::Connection::begin(&mut *tx).await?;
        let inserted = sqlx::query(
            "INSERT INTO application_enrollments (id, application_id, device_code_hash, user_code_hash, status, \
             requester_address, requester_agent, requested_at, expires_at, poll_interval_seconds) \
             VALUES ($1, $2, $3, $4, 'PENDING', $5, $6, $7, $8, $9)",
        )
        .bind(Uuid::new_v4())
        .bind(application.id)
        .bind(digest(&device_code))
        .bind(digest(&user_code))
        .bind(&address)
        .bind(&agent)
        .bind(at)
        .bind(expires_at)
        .bind(INTERVAL_SECONDS)
        .execute(&mut *attempt_tx)
        .await;
        match inserted {
            Ok(_) => {
                attempt_tx.commit().await?;
                break;
            }
            Err(err)
                if attempt < 4
                    && janus_core::error::constraint_violation(&err).and_then(|(_, c)| c).as_deref()
                        == Some("uq_enrollment_user_code") =>
            {
                attempt_tx.rollback().await?;
                user_code = new_user_code();
            }
            Err(err) => return Err(err.into()),
        }
    }
    tx.commit().await?;

    let from = describe_requester(address.as_deref(), agent.as_deref());
    journal(
        state,
        AuditAction::EnrollmentRequested,
        AuditOutcome::Success,
        (application.id, application.owner_id),
        AUTHORIZATION_PATH,
        200,
        from.clone(),
    )
    .await?;
    if application.enrolled_at.is_some() {
        let alert = Alert::new(AlertKind::EnrollmentRequestedAgain, application.owner_id)
            .application(application.id, &application.name)
            .detail(from);
        alerts::raise_or_log(&state.db, &alert).await;
    }

    let console = trim_slash(&state.config.console_url);
    let shown = display_user_code(&user_code);
    Ok(DeviceAuthorization {
        device_code,
        verification_uri: format!("{console}/enroll"),
        verification_uri_complete: format!("{console}/enroll?code={shown}"),
        user_code: shown,
        expires_in: ttl.as_secs(),
        interval: INTERVAL_SECONDS as u64,
    })
}

fn describe_requester(address: Option<&str>, agent: Option<&str>) -> String {
    match (address, agent) {
        (Some(a), Some(g)) => format!("from {a} ({g})"),
        (Some(a), None) => format!("from {a}"),
        (None, Some(g)) => format!("from an unknown address ({g})"),
        (None, None) => "from an unknown address".into(),
    }
}

/* ── RFC 8628 §3.4–3.5: the device polls ───────────────────────────── */

/// A token response that also carries the key itself (`client_id` / `client_secret`): the one
/// response, besides the console's own issue screens, that ever does. It goes to the service that
/// holds the device code, and nowhere else.
#[derive(Debug, Clone, Serialize)]
pub struct DeviceTokenResponse {
    #[serde(flatten)]
    pub token: TokenResponse,
    pub client_id: String,
    pub client_secret: String,
}

fn device_error(error: &str, description: &str) -> Failure {
    Failure::OAuth(OAuthError::new(error, StatusCode::BAD_REQUEST, description))
}

/// One poll. Locks the enrolment row, so two polls at once are answered one after the other.
pub async fn redeem(
    state: &AppState,
    device_code: Option<&str>,
    client_id: Option<&str>,
    address: &str,
) -> Result<DeviceTokenResponse, Failure> {
    let device_code = device_code
        .filter(|d| !d.trim().is_empty())
        .ok_or_else(|| OAuthError::invalid_request("A device_code is required for this grant type"))?;
    let application_id = parse_client_id(client_id)?;
    let mut tx = state.db.begin().await?;
    let enrollment =
        sqlx::query_as::<_, Enrollment>(&format!("SELECT {COLUMNS} WHERE e.device_code_hash = $1 FOR UPDATE OF e"))
            .bind(digest(device_code))
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| OAuthError::invalid_grant("The device code is unknown"))?;
    if enrollment.application_id != application_id {
        return Err(OAuthError::invalid_grant("The device code was issued to another client").into());
    }
    let at = now();

    // Answered already: whoever presents it now holds a copy.
    if enrollment.closed_at.is_some() {
        let first = enrollment.replay_alerted_at.is_none();
        sqlx::query(
            "UPDATE application_enrollments SET replay_alerted_at = COALESCE(replay_alerted_at, $2) WHERE id = $1",
        )
        .bind(enrollment.id)
        .bind(at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let detail = format!("A device code already answered was presented again from {address}");
        journal(
            state,
            AuditAction::EnrollmentReplayed,
            AuditOutcome::Denied,
            (enrollment.application_id, enrollment.owner_id),
            TOKEN_PATH,
            400,
            detail.clone(),
        )
        .await?;
        if first {
            let alert = Alert::new(AlertKind::EnrollmentReplayed, enrollment.owner_id)
                .application(enrollment.application_id, &enrollment.application_name)
                .detail(detail);
            alerts::raise_or_log(&state.db, &alert).await;
        }
        tracing::warn!(
            "A device code for application {} was presented after its final answer",
            enrollment.application_id
        );
        return Err(OAuthError::invalid_grant("This device code has already been answered").into());
    }

    if enrollment.expired_at(at) {
        close(&mut tx, enrollment.id, at).await?;
        tx.commit().await?;
        return Err(device_error("expired_token", "The enrolment expired before anybody approved it; start again"));
    }

    // RFC 8628 §3.5: polled faster than told, the interval grows and the device is told to slow down.
    if let Some(last) = enrollment.last_polled_at
        && (at - last).num_milliseconds() < i64::from(enrollment.poll_interval_seconds) * 1000 - POLL_TOLERANCE_MILLIS
    {
        sqlx::query(
            "UPDATE application_enrollments SET poll_interval_seconds = poll_interval_seconds + 5, last_polled_at = $2 WHERE id = $1",
        )
        .bind(enrollment.id)
        .bind(at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Err(device_error(
            "slow_down",
            "Polled faster than the interval; wait five seconds longer between polls",
        ));
    }

    match enrollment.status() {
        Status::Pending => {
            sqlx::query("UPDATE application_enrollments SET last_polled_at = $2 WHERE id = $1")
                .bind(enrollment.id)
                .bind(at)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Err(device_error("authorization_pending", "Nobody has approved this enrolment yet"))
        }
        Status::Denied => {
            close(&mut tx, enrollment.id, at).await?;
            tx.commit().await?;
            Err(device_error("access_denied", "The enrolment was denied"))
        }
        Status::Approved if !enrollment.application_enabled => {
            close(&mut tx, enrollment.id, at).await?;
            tx.commit().await?;
            Err(device_error("access_denied", "The service was disabled after the enrolment was approved"))
        }
        Status::Approved => deliver(state, tx, &enrollment, address, at).await,
        Status::Delivered => Err(OAuthError::invalid_grant("This device code has already been answered").into()),
    }
}

/// The device has had its final answer; anything after this is a replay.
async fn close(tx: &mut sqlx::PgConnection, id: Uuid, at: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE application_enrollments SET closed_at = $2, last_polled_at = $2 WHERE id = $1")
        .bind(id)
        .bind(at)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct PrincipalRow {
    name: String,
    owner_username: String,
    allowed_origins: Vec<String>,
}

/// The key, once: issued as a rotation issues it, recorded as delivered in the same transaction.
///
/// The service's row is locked first, so two approved enrolments collected at once are answered one
/// after the other, and the second finds the service already keyed. A key issued after this
/// enrolment was approved (another enrolment collected, or a rotation in the console) means this one
/// is no longer the decision it was: it is closed rather than delivered, which would retire the key
/// somebody else is now using.
async fn deliver(
    state: &AppState,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    enrollment: &Enrollment,
    address: &str,
    at: DateTime<Utc>,
) -> Result<DeviceTokenResponse, Failure> {
    let keyed_at: DateTime<Utc> =
        sqlx::query_scalar("SELECT api_key_rotated_at FROM applications WHERE id = $1 FOR UPDATE")
            .bind(enrollment.application_id)
            .fetch_one(&mut *tx)
            .await?;
    if enrollment.decided_at.is_none_or(|decided| keyed_at > decided) {
        close(&mut tx, enrollment.id, at).await?;
        tx.commit().await?;
        let detail = format!("A key was issued after this enrolment was approved; nothing was delivered to {address}");
        let journalled = journal(
            state,
            AuditAction::EnrollmentDelivered,
            AuditOutcome::Denied,
            (enrollment.application_id, enrollment.owner_id),
            TOKEN_PATH,
            400,
            detail.clone(),
        )
        .await;
        if let Err(err) = journalled {
            tracing::error!(
                "Could not journal a contested delivery for application {}: {err}",
                enrollment.application_id
            );
        }
        let alert = Alert::new(AlertKind::EnrollmentContested, enrollment.owner_id)
            .application(enrollment.application_id, &enrollment.application_name)
            .detail(detail);
        alerts::raise_or_log(&state.db, &alert).await;
        return Err(device_error(
            "access_denied",
            "The service received another key after this enrolment was approved",
        ));
    }
    let claimed = sqlx::query(
        "UPDATE application_enrollments SET status = 'DELIVERED', closed_at = $2, last_polled_at = $2 WHERE id = $1 AND status = 'APPROVED'",
    )
    .bind(enrollment.id)
    .bind(at)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if claimed != 1 {
        return Err(OAuthError::invalid_grant("This device code has already been answered").into());
    }
    let key = janus_registry::applications::reissue_key(&mut tx, state, enrollment.application_id).await?;
    sqlx::query("UPDATE applications SET enrolled_at = $2 WHERE id = $1")
        .bind(enrollment.application_id)
        .bind(at)
        .execute(&mut *tx)
        .await?;
    let principal = sqlx::query_as::<_, PrincipalRow>(
        "SELECT a.name, o.username AS owner_username, \
                ARRAY(SELECT origin FROM application_origins WHERE application_id = a.id ORDER BY origin) AS allowed_origins \
         FROM applications a JOIN accounts o ON o.id = a.owner_id WHERE a.id = $1",
    )
    .bind(enrollment.application_id)
    .fetch_one(&mut *tx)
    .await?;
    // Everything that can still fail happens before the commit: once the enrolment is recorded as
    // delivered, the device is never answered again, so a key that did not reach it is lost for
    // good and the service is stuck until a person re-keys it.
    let prepared = prepare_grant(state, &mut tx, enrollment.application_id, Uuid::new_v4()).await?;
    tx.commit().await?;
    // The previous key, its verified cache entry and every token it was exchanged for go now,
    // before the new access token exists, so the new one is not taken with them.
    janus_registry::applications::forget(state, enrollment.application_id);
    let principal = GatewayPrincipal {
        application_id: enrollment.application_id,
        application_name: principal.name,
        owner_id: enrollment.owner_id,
        owner_username: principal.owner_username,
        allowed_origins: principal.allowed_origins.into_iter().collect(),
    };
    let token = prepared.issue(state, principal).await;

    // Beside a delivery that has happened: logged when it cannot be written, never in its way.
    let detail = format!("Key delivered to {address}");
    let journalled = journal(
        state,
        AuditAction::EnrollmentDelivered,
        AuditOutcome::Success,
        (enrollment.application_id, enrollment.owner_id),
        TOKEN_PATH,
        200,
        detail.clone(),
    )
    .await;
    if let Err(err) = journalled {
        tracing::error!(
            correlation_id = %janus_core::context::correlation_id(),
            "Could not journal the key delivered to application {}: {err}",
            enrollment.application_id
        );
    }
    let alert = Alert::new(AlertKind::EnrollmentDelivered, enrollment.owner_id)
        .application(enrollment.application_id, &enrollment.application_name)
        .detail(detail);
    alerts::raise_or_log(&state.db, &alert).await;

    Ok(DeviceTokenResponse { token, client_id: enrollment.application_id.to_string(), client_secret: key })
}

/* ── Deciding ──────────────────────────────────────────────────────── */

/// Who decided, for the journal and the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Console,
    Mcp,
}

impl Via {
    fn as_str(self) -> &'static str {
        match self {
            Self::Console => "console",
            Self::Mcp => "mcp",
        }
    }
}

/// Why a decision was not recorded.
#[derive(Debug)]
pub enum Refusal {
    /// Already decided, delivered, or expired.
    NotPending,
    /// Others wait, or are approved, for the same service: which of them is the real one is not knowable here.
    Contested(i64),
    Failed(ApiError),
}

impl From<sqlx::Error> for Refusal {
    fn from(e: sqlx::Error) -> Self {
        Self::Failed(e.into())
    }
}

impl From<Refusal> for ApiError {
    fn from(r: Refusal) -> Self {
        match r {
            Refusal::NotPending => ApiError::new(
                StatusCode::CONFLICT,
                janus_core::error::ErrorCode::Conflict,
                "This enrolment is no longer waiting for a decision",
            ),
            Refusal::Contested(n) => ApiError::new(
                StatusCode::CONFLICT,
                janus_core::error::ErrorCode::Conflict,
                format!(
                    "{n} other enrolment(s) are waiting or approved for the same service; deny the ones you do not recognise first"
                ),
            ),
            Refusal::Failed(e) => e,
        }
    }
}

/// Records an approval refused, under the person (and assistant) who asked for it.
async fn journal_refused(
    state: &AppState,
    user: &ConsoleUser,
    enrollment: &Enrollment,
    why: &str,
) -> Result<(), sqlx::Error> {
    let mut record = AuditRecord::new(
        AuditActor::Admin,
        Some(user.id.to_string()),
        AuditAction::EnrollmentApproved,
        AuditOutcome::Denied,
    );
    record.owner_id = Some(user.owner_filter());
    record.actor_label = truncate(Some(user.username.clone()), 120);
    record.detail = truncate(user.audit_detail(Some(&format!("{} refused: {why}", enrollment.application_id))), 500);
    state.audit.write(&record).await
}

/// Approves a pending enrolment. Refused while another is waiting for the same service, and the
/// owner is told: two services asking at once for one identity is what a race to take it looks like.
///
/// The enrolment and then its service are locked for the decision, in the order a poll takes them,
/// so two approvals at once cannot each see the other as not yet approved.
pub async fn approve(state: &AppState, user: &ConsoleUser, enrollment: &Enrollment, via: Via) -> Result<(), Refusal> {
    if !enrollment.pending() {
        return Err(Refusal::NotPending);
    }
    let mut tx = state.db.begin().await?;
    let still: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM application_enrollments WHERE id = $1 AND status = 'PENDING' AND closed_at IS NULL \
         AND expires_at > $2 FOR UPDATE",
    )
    .bind(enrollment.id)
    .bind(Utc::now())
    .fetch_optional(&mut *tx)
    .await?;
    if still.is_none() {
        return Err(Refusal::NotPending);
    }
    sqlx::query("SELECT 1 FROM applications WHERE id = $1 FOR UPDATE")
        .bind(enrollment.application_id)
        .execute(&mut *tx)
        .await?;
    let others = contending(&mut *tx, enrollment).await?;
    if others > 0 {
        drop(tx);
        journal_refused(state, user, enrollment, &format!("{others} other enrolment(s) waiting or approved")).await?;
        let alert = Alert::new(AlertKind::EnrollmentContested, enrollment.owner_id)
            .application(enrollment.application_id, &enrollment.application_name)
            .detail(format!("{} enrolments were waiting or approved at once", others + 1));
        alerts::raise_or_log(&state.db, &alert).await;
        return Err(Refusal::Contested(others));
    }
    decide(&mut tx, user, enrollment, "APPROVED", via).await?;
    tx.commit().await?;
    state
        .audit
        .record_admin(Some(user), AuditAction::EnrollmentApproved, None, Some(&enrollment.application_id.to_string()))
        .await?;
    Ok(())
}

/// Denies an enrolment that has not been delivered: the device is told so on its next poll.
pub async fn deny(state: &AppState, user: &ConsoleUser, enrollment: &Enrollment) -> Result<(), Refusal> {
    if !matches!(enrollment.status(), Status::Pending | Status::Approved) || enrollment.expired_at(Utc::now()) {
        return Err(Refusal::NotPending);
    }
    decide(&mut *state.db.acquire().await?, user, enrollment, "DENIED", Via::Console).await?;
    state
        .audit
        .record_admin(Some(user), AuditAction::EnrollmentDenied, None, Some(&enrollment.application_id.to_string()))
        .await?;
    Ok(())
}

async fn decide(
    conn: &mut sqlx::PgConnection,
    user: &ConsoleUser,
    enrollment: &Enrollment,
    status: &str,
    via: Via,
) -> Result<(), Refusal> {
    let decided = sqlx::query(
        "UPDATE application_enrollments SET status = $2, decided_at = $3, decided_by = $4, decided_via = $5 \
         WHERE id = $1 AND status IN ('PENDING', 'APPROVED') AND closed_at IS NULL",
    )
    .bind(enrollment.id)
    .bind(status)
    .bind(now())
    .bind(user.id)
    .bind(via.as_str())
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if decided == 1 { Ok(()) } else { Err(Refusal::NotPending) }
}

/// Housekeeping: enrolments a week past their request, whatever became of them.
pub async fn sweep(db: &sqlx::PgPool) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM application_enrollments WHERE requested_at < $1")
        .bind(Utc::now() - chrono::Duration::days(RETENTION_DAYS))
        .execute(db)
        .await?
        .rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_codes_are_eight_consonants_read_in_two_halves() {
        for _ in 0..100 {
            let code = new_user_code();
            assert_eq!(code.len(), 8);
            assert_eq!(normalise_user_code(&code).as_deref(), Some(code.as_str()));
            let shown = display_user_code(&code);
            assert_eq!(shown.len(), 9);
            assert_eq!(normalise_user_code(&shown.to_ascii_lowercase()), Some(code));
        }
        for refused in ["", "BCDF-GHJ", "BCDF-GHJKL", "ABCD-EFGH", "bcdf ghj1"] {
            assert_eq!(normalise_user_code(refused), None, "{refused}");
        }
        assert_eq!(normalise_user_code(" bcdf-ghjk "), Some("BCDFGHJK".into()));
    }

    #[test]
    fn an_agent_is_kept_to_one_bounded_line() {
        assert_eq!(agent_of(Some("curl/8.0\r\nX-Evil: 1")).as_deref(), Some("curl/8.0X-Evil: 1"));
        assert_eq!(agent_of(Some("   ")), None);
        assert_eq!(agent_of(Some(&"a".repeat(400))).unwrap().len(), 255);
    }

    #[test]
    fn the_key_travels_beside_the_token_and_nowhere_else() {
        let response = DeviceTokenResponse {
            token: TokenResponse::bearer("jnt_a".into(), 900, None),
            client_id: "id".into(),
            client_secret: "jns_b".into(),
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"{"access_token":"jnt_a","token_type":"Bearer","expires_in":900,"client_id":"id","client_secret":"jns_b"}"#
        );
    }
}
