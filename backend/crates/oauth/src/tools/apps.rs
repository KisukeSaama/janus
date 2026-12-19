//! `ApplicationService` (list, create, update, delete) as the MCP tools call it, with
//! `ApplicationRequest`'s validation and `ApplicationResponse`'s shape.

use chrono::{DateTime, Utc};
use janus_core::audit::AuditAction;
use janus_core::auth::ConsoleUser;
use janus_core::auth::applications::issue_api_key;
use janus_core::events::RegistryEvent;
use janus_core::state::AppState;
use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;
use uuid::Uuid;

use super::ToolFailure;
use super::args::{Fields, Kind, NO_CONTROL, NO_CONTROL_MESSAGE, Spec, Violations, matches, refuse};

/// `ApplicationRequest`'s components, in declaration order.
pub const SPEC: Spec = &[
    ("name", Kind::Str),
    ("description", Kind::Str),
    ("enabled", Kind::Bool),
    ("allowedOrigins", Kind::StrList),
];

const MAX_ORIGINS: usize = 10;
static ORIGIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://[a-zA-Z0-9.-]+(:\d{1,5})?").unwrap());
static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(NO_CONTROL).unwrap());

/// `ApplicationRequest`, after its compact constructor.
pub struct ApplicationRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub enabled: bool,
    pub allowed_origins: Vec<String>,
}

impl ApplicationRequest {
    /// Converted, normalised and validated (`@Valid`).
    pub fn from_fields(f: &Fields) -> Result<Self, ToolFailure> {
        let request = Self {
            name: f.str("name").map(|n| n.trim().to_string()),
            description: f.str("description"),
            enabled: f.bool("enabled"),
            allowed_origins: f.list("allowedOrigins").unwrap_or_default(),
        };
        let mut v = Violations::default();
        v.not_blank("name", request.name.as_deref())
            .size("name", request.name.as_deref(), 120)
            .pattern("name", request.name.as_deref(), &NAME, NO_CONTROL_MESSAGE)
            .size("description", request.description.as_deref(), 500)
            .count("allowedOrigins", Some(&request.allowed_origins), 10)
            .each_size("allowedOrigins", Some(&request.allowed_origins), 255);
        v.finish()?;
        Ok(request)
    }
}

/// `ApplicationResponse`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationResponse {
    pub id: Uuid,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub enabled: bool,
    pub allowed_origins: Vec<String>,
    #[serde(with = "janus_core::json::instant")]
    pub api_key_rotated_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    pub updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    name: String,
    description: Option<String>,
    enabled: bool,
    allowed_origins: Vec<String>,
    api_key_rotated_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<Row> for ApplicationResponse {
    fn from(r: Row) -> Self {
        Self {
            id: r.id,
            name: r.name,
            description: r.description,
            enabled: r.enabled,
            allowed_origins: r.allowed_origins,
            api_key_rotated_at: r.api_key_rotated_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

const SELECT: &str = "SELECT a.id, a.name, a.description, a.enabled, \
     ARRAY(SELECT origin FROM application_origins o WHERE o.application_id = a.id ORDER BY origin) AS allowed_origins, \
     a.api_key_rotated_at, a.created_at, a.updated_at FROM applications a";

/// `ApplicationService.list`: the caller's own, by name.
pub async fn list(state: &AppState, user: &ConsoleUser) -> Result<Vec<ApplicationResponse>, ToolFailure> {
    let rows = sqlx::query_as::<_, Row>(&format!("{SELECT} WHERE a.owner_id = $1 ORDER BY a.name"))
        .bind(user.owner_filter())
        .fetch_all(&state.db)
        .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// `Application.allowOrigins`: trimmed, checked, de-duplicated in order.
fn origins(requested: &[String]) -> Result<Vec<String>, ToolFailure> {
    let mut replacement: Vec<String> = Vec::new();
    for origin in requested {
        let value = origin.trim().to_string();
        if !matches(&ORIGIN, &value) {
            return Err(refuse(format!(
                "'{value}' is not an origin; state a scheme and a host, as in https://example.com"
            )));
        }
        if !replacement.contains(&value) {
            replacement.push(value);
        }
    }
    if replacement.len() > MAX_ORIGINS {
        return Err(refuse(format!("A service may declare at most {MAX_ORIGINS} origins")));
    }
    Ok(replacement)
}

async fn replace_origins(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    origins: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM application_origins WHERE application_id = $1").bind(id).execute(&mut *tx).await?;
    for origin in origins {
        sqlx::query("INSERT INTO application_origins (application_id, origin) VALUES ($1, $2)")
            .bind(id)
            .bind(origin)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

fn now() -> DateTime<Utc> {
    // Postgres keeps microseconds; answer what will be read back.
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

/// `ApplicationService.create`. The key is issued and only its hash kept.
pub async fn create(
    state: &AppState,
    user: &ConsoleUser,
    request: ApplicationRequest,
) -> Result<ApplicationResponse, ToolFailure> {
    let owner = user.owner_filter();
    let name = request.name.unwrap_or_default();
    let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM applications WHERE owner_id = $1 AND name = $2)")
        .bind(owner)
        .bind(&name)
        .fetch_one(&state.db)
        .await?;
    if taken {
        return Err(refuse("You already have a service with that name"));
    }
    let key = issue_api_key(&state.passwords).await.map_err(ToolFailure::Internal)?;
    let origins = origins(&request.allowed_origins)?;
    let id = Uuid::new_v4();
    let at = now();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO applications (id, owner_id, name, description, api_key_hash, enabled, api_key_rotated_at, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $7, $7)",
    )
    .bind(id)
    .bind(owner)
    .bind(&name)
    .bind(&request.description)
    .bind(&key.hash)
    .bind(request.enabled)
    .bind(at)
    .execute(&mut *tx)
    .await?;
    replace_origins(&mut tx, id, &origins).await?;
    tx.commit().await?;
    state.audit.record_admin(Some(user), AuditAction::ApplicationCreated, None, Some(&id.to_string())).await?;
    Ok(ApplicationResponse {
        id,
        name,
        description: request.description,
        enabled: request.enabled,
        allowed_origins: origins,
        api_key_rotated_at: at,
        created_at: at,
        updated_at: at,
    })
}

async fn require(state: &AppState, user: &ConsoleUser, id: Uuid) -> Result<Row, ToolFailure> {
    sqlx::query_as::<_, Row>(&format!("{SELECT} WHERE a.id = $1 AND a.owner_id = $2"))
        .bind(id)
        .bind(user.owner_filter())
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| refuse("Application not found"))
}

/// `ApplicationService.update`: describe, origins, forget what is held about it.
pub async fn update(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: ApplicationRequest,
) -> Result<ApplicationResponse, ToolFailure> {
    let current = require(state, user, id).await?;
    let origins = origins(&request.allowed_origins)?;
    let name = request.name.unwrap_or_default();
    // Hibernate writes (and stamps updated_at) only when a column changed.
    let dirty = current.name != name || current.description != request.description || current.enabled != request.enabled;
    let updated_at = if dirty { now() } else { current.updated_at };
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE applications SET name = $2, description = $3, enabled = $4, updated_at = $5 WHERE id = $1")
        .bind(id)
        .bind(&name)
        .bind(&request.description)
        .bind(request.enabled)
        .bind(updated_at)
        .execute(&mut *tx)
        .await?;
    replace_origins(&mut tx, id, &origins).await?;
    tx.commit().await?;
    state.events.publish(RegistryEvent::ApplicationChanged { application_id: id });
    state.audit.record_admin(Some(user), AuditAction::ApplicationUpdated, None, Some(&id.to_string())).await?;
    Ok(ApplicationResponse {
        id,
        name,
        description: request.description,
        enabled: request.enabled,
        allowed_origins: origins,
        api_key_rotated_at: current.api_key_rotated_at,
        created_at: current.created_at,
        updated_at,
    })
}

/// `ApplicationService.delete`. Its grants, origins and refresh tokens go with it (cascade).
pub async fn delete(state: &AppState, user: &ConsoleUser, id: Uuid) -> Result<(), ToolFailure> {
    require(state, user, id).await?;
    sqlx::query("DELETE FROM applications WHERE id = $1").bind(id).execute(&state.db).await?;
    state.events.publish(RegistryEvent::ApplicationChanged { application_id: id });
    state.audit.record_admin(Some(user), AuditAction::ApplicationDeleted, None, Some(&id.to_string())).await?;
    Ok(())
}
