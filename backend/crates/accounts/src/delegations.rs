//! `/api/admin/delegations`: who may act in my workspace, and whose workspaces I may act in.
//!
//! - `GET /api/admin/delegations` — `{granted, received}`: the people I let in, and the people who
//!   let me in.
//! - `POST /api/admin/delegations` `{"username","level"}` — lets somebody in.
//! - `PUT /api/admin/delegations/{delegateId}` `{"level"}` — changes how far they may go.
//! - `DELETE /api/admin/delegations/{delegateId}` — ends it.
//! - `DELETE /api/admin/delegations/received/{ownerId}` — leaves somebody's workspace.
//!
//! Every route here is the person's own business: the delegated route table refuses all of them
//! while acting for somebody, so a delegate can neither hand the workspace on nor widen their own
//! access. Each change is journalled in the owner's activity, a departure included, and takes
//! effect on the delegate's next request (`janus_core::auth::delegation`).

use axum::extract::State;
use chrono::{DateTime, Utc};
use janus_core::auth::delegation::{self, Acting, DelegationLevel};
use janus_core::auth::normalise_username;
use janus_core::auth::routes::Workspace;
use janus_core::error::constraint_violation;
use janus_core::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Somebody I let into my workspace.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Delegate {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub level: DelegationLevel,
    #[serde(with = "janus_core::json::instant")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Delegations {
    pub granted: Vec<Delegate>,
    pub received: Vec<Workspace>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantRequest {
    pub username: Option<String>,
    pub level: Option<DelegationLevel>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelRequest {
    pub level: Option<DelegationLevel>,
}

const DELEGATE: &str = "SELECT a.id, a.username, a.display_name, d.level, d.created_at, d.updated_at \
                        FROM delegations d JOIN accounts a ON a.id = d.delegate_id";

pub async fn list(State(state): State<AppState>, user: ConsoleUser) -> ApiResult<ApiJson<Delegations>> {
    let granted = sqlx::query_as::<_, Delegate>(&format!(
        "{DELEGATE} WHERE d.owner_id = $1 ORDER BY lower(a.display_name), a.username"
    ))
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    let received = delegation::received(&state.db, user.id).await?.iter().filter_map(Workspace::of).collect();
    Ok(ApiJson(Delegations { granted, received }))
}

pub async fn grant(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiJson(request): ApiJson<GrantRequest>,
) -> ApiResult<ApiJson<Delegate>> {
    let mut v = Validator::new();
    v.not_blank("username", request.username.as_deref()).not_null("level", &request.level);
    v.finish()?;
    let username = normalise_username(request.username.as_deref().unwrap_or_default());
    let level = request.level.unwrap_or(DelegationLevel::Viewer);

    let mut tx = state.db.begin().await?;
    let delegate: Option<(Uuid, bool)> = sqlx::query_as("SELECT id, enabled FROM accounts WHERE username = $1")
        .bind(&username)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((delegate, true)) = delegate else {
        return Err(ApiError::not_found("No account can sign in under this username"));
    };
    if delegate == user.id {
        return Err(ApiError::bad_request("You already have every access to your own workspace"));
    }
    let inserted = sqlx::query("INSERT INTO delegations (owner_id, delegate_id, level) VALUES ($1, $2, $3)")
        .bind(user.id)
        .bind(delegate)
        .bind(level)
        .execute(&mut *tx)
        .await;
    if let Err(err) = inserted {
        if constraint_violation(&err).is_some_and(|(_, name)| name.as_deref() == Some("delegations_pkey")) {
            return Err(ApiError::new(
                axum::http::StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "This person already has delegated access; change its level instead",
            ));
        }
        return Err(err.into());
    }
    let row = require(&mut tx, user.id, delegate).await?;
    state
        .audit
        .record_admin(Some(&user), AuditAction::DelegationGranted, None, Some(&format!("{username} as {level}")))
        .await?;
    tx.commit().await?;
    Ok(ApiJson(row))
}

pub async fn update(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(delegate): ApiPath<Uuid>,
    ApiJson(request): ApiJson<LevelRequest>,
) -> ApiResult<ApiJson<Delegate>> {
    let mut v = Validator::new();
    v.not_null("level", &request.level);
    v.finish()?;
    let level = request.level.unwrap_or(DelegationLevel::Viewer);
    let mut tx = state.db.begin().await?;
    let before = require(&mut tx, user.id, delegate).await?;
    sqlx::query("UPDATE delegations SET level = $3, updated_at = now() WHERE owner_id = $1 AND delegate_id = $2")
        .bind(user.id)
        .bind(delegate)
        .bind(level)
        .execute(&mut *tx)
        .await?;
    let row = require(&mut tx, user.id, delegate).await?;
    if before.level != level {
        state
            .audit
            .record_admin(
                Some(&user),
                AuditAction::DelegationUpdated,
                None,
                Some(&format!("{}: {} to {level}", row.username, before.level)),
            )
            .await?;
    }
    tx.commit().await?;
    Ok(ApiJson(row))
}

pub async fn revoke(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(delegate): ApiPath<Uuid>,
) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    let row = require(&mut tx, user.id, delegate).await?;
    end(&mut tx, user.id, delegate).await?;
    state.audit.record_admin(Some(&user), AuditAction::DelegationRevoked, None, Some(&row.username)).await?;
    tx.commit().await?;
    Ok(())
}

/// The delegate's side: leaving a workspace. Journalled in the owner's activity, under the delegate.
pub async fn leave(State(state): State<AppState>, user: ConsoleUser, ApiPath(owner): ApiPath<Uuid>) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    let found: Option<(String, String, DelegationLevel)> = sqlx::query_as(
        "SELECT a.username, a.display_name, d.level FROM delegations d JOIN accounts a ON a.id = d.owner_id \
         WHERE d.owner_id = $1 AND d.delegate_id = $2",
    )
    .bind(owner)
    .bind(user.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((username, display_name, level)) = found else {
        return Err(ApiError::not_found("You have no delegated access to this account"));
    };
    end(&mut tx, owner, user.id).await?;
    let mut leaving = user.clone();
    leaving.acting = Some(Acting { owner_id: owner, username, display_name, level: Some(level) });
    let stated = format!("{} left", user.username);
    state.audit.record_admin(Some(&leaving), AuditAction::DelegationRevoked, None, Some(&stated)).await?;
    tx.commit().await?;
    Ok(())
}

/// Removes a delegation. Sessions and assistants of the delegate that were acting under it are told
/// at their next request (`delegation_ended`), rather than moved back to the delegate's own
/// workspace behind their back.
async fn end(tx: &mut sqlx::PgConnection, owner: Uuid, delegate: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM delegations WHERE owner_id = $1 AND delegate_id = $2")
        .bind(owner)
        .bind(delegate)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

async fn require(tx: &mut sqlx::PgConnection, owner: Uuid, delegate: Uuid) -> ApiResult<Delegate> {
    sqlx::query_as::<_, Delegate>(&format!("{DELEGATE} WHERE d.owner_id = $1 AND d.delegate_id = $2"))
        .bind(owner)
        .bind(delegate)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::not_found("This person has no delegated access to your workspace"))
}
