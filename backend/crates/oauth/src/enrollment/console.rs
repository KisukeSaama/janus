//! The console's half of an enrolment: the `/enroll` page reads what is waiting under a code and
//! approves or denies it, and the console can say that something is waiting at all (never under
//! which code). Behind the console's session and CSRF protection (admin chain, signed in),
//! and scoped to the caller's own services: somebody else's enrolment is not found.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use janus_core::prelude::*;
use serde::Serialize;
use uuid::Uuid;

use super::{Enrollment, Via};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/enrollments", get(waiting))
        .route("/api/admin/enrollments/{code}", get(describe))
        .route("/api/admin/enrollments/{code}/approve", post(approve))
        .route("/api/admin/enrollments/{code}/deny", post(deny))
}

/// What a person sees before deciding.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollmentView {
    pub id: Uuid,
    pub application_id: Uuid,
    pub application_name: String,
    pub status: &'static str,
    #[serde(with = "janus_core::json::instant")]
    pub requested_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    pub expires_at: DateTime<Utc>,
    pub requester_address: Option<String>,
    pub requester_agent: Option<String>,
    /// Others waiting for the same service. Above zero, approval is refused until they are denied.
    pub other_pending: i64,
    /// The service already received a key once: approving hands it a new one and retires the old.
    pub already_enrolled: bool,
}

pub async fn view(state: &AppState, enrollment: &Enrollment) -> Result<EnrollmentView, sqlx::Error> {
    Ok(EnrollmentView {
        id: enrollment.id,
        application_id: enrollment.application_id,
        application_name: enrollment.application_name.clone(),
        status: enrollment.status_word(),
        requested_at: enrollment.requested_at,
        expires_at: enrollment.expires_at,
        requester_address: enrollment.requester_address.clone(),
        requester_agent: enrollment.requester_agent.clone(),
        other_pending: super::others_pending(state, enrollment).await?,
        already_enrolled: enrollment.enrolled_at.is_some(),
    })
}

/// An enrolment that is still open, as the console lists it: enough to say that a service is
/// asking for its key and from where. It names no code and no identifier of the enrolment, so
/// nothing here can approve it: the person must still type the code their service printed, which
/// is the check that the request is theirs.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct WaitingEnrollment {
    pub application_id: Uuid,
    pub application_name: String,
    /// `pending` (waiting for a decision) or `approved` (decided, not yet collected).
    pub status: String,
    #[serde(with = "janus_core::json::instant")]
    pub requested_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    pub expires_at: DateTime<Utc>,
    pub requester_address: Option<String>,
}

/// The caller's own services' enrolments that are neither closed nor expired, newest first. The
/// columns are named one by one: the code hashes are never read.
pub async fn list_waiting(state: &AppState, owner: Uuid) -> Result<Vec<WaitingEnrollment>, sqlx::Error> {
    sqlx::query_as(
        "SELECT e.application_id, a.name AS application_name, lower(e.status) AS status, e.requested_at, e.expires_at, \
         e.requester_address FROM application_enrollments e JOIN applications a ON a.id = e.application_id \
         WHERE a.owner_id = $1 AND e.status IN ('PENDING', 'APPROVED') AND e.closed_at IS NULL AND e.expires_at > $2 \
         ORDER BY e.requested_at DESC, e.id",
    )
    .bind(owner)
    .bind(Utc::now())
    .fetch_all(&state.db)
    .await
}

async fn waiting(State(state): State<AppState>, user: ConsoleUser) -> ApiResult<ApiJson<Vec<WaitingEnrollment>>> {
    Ok(ApiJson(list_waiting(&state, user.owner_filter()).await?))
}

fn not_found() -> ApiError {
    ApiError::not_found("No enrolment of yours waits under this code")
}

async fn require(state: &AppState, user: &ConsoleUser, code: &str) -> ApiResult<Enrollment> {
    super::find(state, user.owner_filter(), code).await?.ok_or_else(not_found)
}

async fn describe(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(code): ApiPath<String>,
) -> ApiResult<ApiJson<EnrollmentView>> {
    let enrollment = require(&state, &user, &code).await?;
    Ok(ApiJson(view(&state, &enrollment).await?))
}

async fn approve(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(code): ApiPath<String>,
) -> ApiResult<StatusCode> {
    let enrollment = require(&state, &user, &code).await?;
    super::approve(&state, &user, &enrollment, Via::Console).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn deny(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(code): ApiPath<String>,
) -> ApiResult<StatusCode> {
    let enrollment = require(&state, &user, &code).await?;
    super::deny(&state, &user, &enrollment).await?;
    Ok(StatusCode::NO_CONTENT)
}
