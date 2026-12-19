//! `GET`/`PUT /api/admin/settings` (`io.janus.settings`): the deployment's console-edited settings,
//! one row written by migration V28. Everybody reads them; who may write them is the route table's
//! decision (`PUT /api/admin/settings` is administrators only in `janus_core::http::admin`).

use axum::extract::State;
use chrono::{DateTime, Utc};
use janus_core::prelude::*;
use serde::{Deserialize, Serialize};

const ID: i16 = 1;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SettingsResponse {
    pub key_rotation_days: i32,
    #[serde(with = "janus_core::json::instant")]
    pub updated_at: DateTime<Utc>,
}

/// Stated in full on every write. `keyRotationDays`: age past which an application's key is
/// flagged for rotation; zero never flags.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsRequest {
    pub key_rotation_days: i32,
}

pub async fn current(
    State(state): State<AppState>,
    _user: ConsoleUser,
) -> ApiResult<ApiJson<SettingsResponse>> {
    let row = sqlx::query_as::<_, SettingsResponse>(
        "SELECT key_rotation_days, updated_at FROM settings WHERE id = $1",
    )
    .bind(ID)
    .fetch_optional(&state.db)
    .await?;
    Ok(ApiJson(row.ok_or_else(missing)?))
}

pub async fn update(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiJson(request): ApiJson<SettingsRequest>,
) -> ApiResult<ApiJson<SettingsResponse>> {
    let days = i64::from(request.key_rotation_days);
    let mut v = Validator::new();
    v.min("keyRotationDays", Some(days), 0)
        .max("keyRotationDays", Some(days), 3650);
    v.finish()?;

    let mut tx = state.db.begin().await?;
    let row = sqlx::query_as::<_, SettingsResponse>(
        "UPDATE settings SET key_rotation_days = $2, updated_at = now() WHERE id = $1 \
         RETURNING key_rotation_days, updated_at",
    )
    .bind(ID)
    .bind(request.key_rotation_days)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing)?;
    state
        .audit
        .record_admin(
            Some(&user),
            AuditAction::SettingsUpdated,
            None,
            Some(&format!("keyRotationDays={}", request.key_rotation_days)),
        )
        .await?;
    tx.commit().await?;
    state.events.publish(RegistryEvent::SettingsChanged);
    Ok(ApiJson(row))
}

/// The migration writes the row, so its absence is a broken database rather than a missing record.
fn missing() -> ApiError {
    ApiError::internal(anyhow::anyhow!(
        "The settings row is missing; migration V28 did not run"
    ))
}
