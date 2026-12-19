//! Machine identities and the keys they hold (`io.janus.applications`).
//!
//! Every change that could affect who may call the gateway publishes
//! [`RegistryEvent::ApplicationChanged`] once it has committed, which drops the verified-key cache
//! entry (core), the issued access tokens (oauth) and whatever streams the identity holds open
//! (gateway), so a rotation or a disabling is enforced on the next request.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use chrono::{DateTime, Utc};
use janus_core::auth::applications::issue_api_key;
use janus_core::prelude::*;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::support::{no_control, now};

const MAX_ORIGINS: usize = 10;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/applications", get(list_route).post(create_route))
        .route("/api/admin/applications/{id}", put(update_route).delete(delete_route))
        .route("/api/admin/applications/{id}/rotate-key", post(rotate_key_route))
}

/// What somebody may state about a machine identity (`ApplicationRequest.java`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub enabled: bool,
    pub allowed_origins: Option<Vec<Option<String>>>,
}

impl ApplicationRequest {
    /// Trims the name (names are compared and displayed, never parsed), then applies the Bean
    /// Validation constraints.
    fn validated(mut self) -> ApiResult<Self> {
        self.name = self.name.map(|n| crate::grants::scope::java_trim(&n).to_string());
        let mut v = Validator::new();
        v.not_blank("name", self.name.as_deref()).size("name", self.name.as_deref(), 0, 120);
        no_control(&mut v, "name", self.name.as_deref());
        v.size("description", self.description.as_deref(), 0, 500);
        if let Some(origins) = &self.allowed_origins {
            v.count("allowedOrigins", Some(origins.as_slice()), 0, 10);
            for (i, origin) in origins.iter().enumerate() {
                v.size(&format!("allowedOrigins[{i}]"), origin.as_deref(), 0, 255);
            }
        }
        v.finish()?;
        Ok(self)
    }

    fn origins(&self) -> &[Option<String>] {
        self.allowed_origins.as_deref().unwrap_or_default()
    }
}

/// A machine identity as the console sees it (`ApplicationResponse.java`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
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
    /// When the service last fetched its own key through an enrolment (RFC 8628); null until it
    /// has. Written as null rather than omitted, so "never" reads as a value.
    #[serde(default, with = "janus_core::json::instant_opt")]
    pub enrolled_at: Option<DateTime<Utc>>,
    /// `console` or `mcp`: where the record was made, which decides who may hand it a key.
    #[serde(default)]
    pub created_via: String,
}

/// A machine identity in the console's list: the record, and when the service last used it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedApplication {
    #[serde(flatten)]
    pub application: ApplicationResponse,
    /// The service's latest call through the gateway that the journal still holds; null when it
    /// holds none.
    #[serde(with = "janus_core::json::instant_opt")]
    pub last_call_at: Option<DateTime<Utc>>,
}

/// The only two responses that ever carry an API key (`IssuedApplication.java`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedApplication {
    pub application: ApplicationResponse,
    pub api_key: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct ApplicationRow {
    id: Uuid,
    name: String,
    description: Option<String>,
    enabled: bool,
    allowed_origins: Vec<String>,
    api_key_rotated_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    enrolled_at: Option<DateTime<Utc>>,
    created_via: String,
}

impl From<ApplicationRow> for ApplicationResponse {
    fn from(r: ApplicationRow) -> Self {
        Self {
            id: r.id,
            name: r.name,
            description: r.description,
            enabled: r.enabled,
            allowed_origins: r.allowed_origins,
            api_key_rotated_at: r.api_key_rotated_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
            enrolled_at: r.enrolled_at,
            created_via: r.created_via,
        }
    }
}

const SELECT: &str = "SELECT a.id, a.name, a.description, a.enabled, a.api_key_rotated_at, a.created_at, a.updated_at, \
     a.enrolled_at, a.created_via, \
     ARRAY(SELECT o.origin FROM application_origins o WHERE o.application_id = a.id) AS allowed_origins \
     FROM applications a";

/// `Application.allowOrigins`: each entry a scheme and a host, optionally a port, and nothing else.
pub fn allowed_origins(origins: &[Option<String>]) -> ApiResult<Vec<String>> {
    let mut replacement: Vec<String> = Vec::new();
    for origin in origins {
        let value = origin.as_deref().map(crate::grants::scope::java_trim).unwrap_or("");
        if !is_origin(value) {
            return Err(ApiError::bad_request(format!(
                "'{value}' is not an origin; state a scheme and a host, as in https://example.com"
            )));
        }
        if !replacement.iter().any(|o| o == value) {
            replacement.push(value.to_string());
        }
    }
    if replacement.len() > MAX_ORIGINS {
        return Err(ApiError::bad_request(format!("A service may declare at most {MAX_ORIGINS} origins")));
    }
    Ok(replacement)
}

/// `https?://[a-zA-Z0-9.-]+(:\d{1,5})?`.
fn is_origin(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://").or_else(|| value.strip_prefix("http://")) else {
        return false;
    };
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    let host_ok = !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    let port_ok = port.is_none_or(|p| (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()));
    host_ok && port_ok
}

async fn list_route(State(state): State<AppState>, user: ConsoleUser) -> ApiResult<ApiJson<Vec<ListedApplication>>> {
    Ok(ApiJson(list_with_last_calls(&state, &user).await?))
}

async fn create_route(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiJson(request): ApiJson<ApplicationRequest>,
) -> ApiResult<ApiJson<IssuedApplication>> {
    Ok(ApiJson(create(&state, &user, request).await?))
}

async fn update_route(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<ApplicationRequest>,
) -> ApiResult<ApiJson<ApplicationResponse>> {
    Ok(ApiJson(update(&state, &user, id, request).await?))
}

async fn rotate_key_route(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<ApiJson<IssuedApplication>> {
    Ok(ApiJson(rotate_key(&state, &user, id).await?))
}

async fn delete_route(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<StatusCode> {
    delete(&state, &user, id).await?;
    Ok(StatusCode::OK)
}

/// `ApplicationService.list`: the caller's own services, by name.
pub async fn list(state: &AppState, user: &ConsoleUser) -> ApiResult<Vec<ApplicationResponse>> {
    let rows: Vec<ApplicationRow> = sqlx::query_as(&format!("{SELECT} WHERE a.owner_id = $1 ORDER BY a.name"))
        .bind(user.owner_filter())
        .fetch_all(&state.db)
        .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// The latest gateway event of each of an owner's services, from the owner's own events.
///
/// The journal is indexed by owner, service, API and time, so the latest call of a service is the
/// latest of its latest calls per API. Read backwards, that index gives the calls that reached no
/// API first, then each API in turn, newest call first: the first row is one probe, and each step
/// jumps to the next API with another. A service's history is never read, however long it is.
///
/// Every `ORDER BY` names the API before the time, which only that index can answer: ordered by
/// time alone, the planner may walk the whole journal backwards hoping to meet the service soon,
/// and never meets one that has not called.
const LAST_CALLS: &str = "SELECT a.id, ( \
       WITH RECURSIVE latest AS ( \
         (SELECT e.provider_id, e.occurred_at FROM audit_events e \
           WHERE e.owner_id = a.owner_id AND e.actor_id = a.id::text AND e.action = 'GATEWAY_REQUEST' \
           ORDER BY e.provider_id DESC NULLS FIRST, e.occurred_at DESC LIMIT 1) \
         UNION ALL \
         SELECT next.provider_id, next.occurred_at FROM latest CROSS JOIN LATERAL ( \
           (SELECT e.provider_id, e.occurred_at FROM audit_events e \
             WHERE latest.provider_id IS NULL AND e.provider_id IS NOT NULL \
               AND e.owner_id = a.owner_id AND e.actor_id = a.id::text AND e.action = 'GATEWAY_REQUEST' \
             ORDER BY e.provider_id DESC NULLS FIRST, e.occurred_at DESC LIMIT 1) \
           UNION ALL \
           (SELECT e.provider_id, e.occurred_at FROM audit_events e \
             WHERE e.provider_id < latest.provider_id \
               AND e.owner_id = a.owner_id AND e.actor_id = a.id::text AND e.action = 'GATEWAY_REQUEST' \
             ORDER BY e.provider_id DESC NULLS FIRST, e.occurred_at DESC LIMIT 1) \
         ) next \
       ) \
       SELECT max(latest.occurred_at) FROM latest \
     ) AS last_call_at \
     FROM applications a WHERE a.owner_id = $1";

/// The caller's own services as the console lists them: each with its latest call. Kept apart
/// from [`list`], which other callers (the MCP tools) answer from as it is.
pub async fn list_with_last_calls(state: &AppState, user: &ConsoleUser) -> ApiResult<Vec<ListedApplication>> {
    let applications = list(state, user).await?;
    let last_calls: std::collections::HashMap<Uuid, Option<DateTime<Utc>>> =
        sqlx::query_as::<_, (Uuid, Option<DateTime<Utc>>)>(LAST_CALLS)
            .bind(user.owner_filter())
            .fetch_all(&state.db)
            .await?
            .into_iter()
            .collect();
    Ok(applications
        .into_iter()
        .map(|application| ListedApplication {
            last_call_at: last_calls.get(&application.id).copied().flatten(),
            application,
        })
        .collect())
}

/// `ApplicationService.create`: validated here, as the controller's `@Valid` did. The issued key
/// is in the answer and nowhere else.
pub async fn create(state: &AppState, user: &ConsoleUser, request: ApplicationRequest) -> ApiResult<IssuedApplication> {
    let request = request.validated()?;
    let owner = user.owner_filter();
    let name = request.name.clone().unwrap_or_default();
    let taken: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM applications WHERE owner_id = $1 AND name = $2)")
            .bind(owner)
            .bind(&name)
            .fetch_one(&state.db)
            .await?;
    if taken {
        return Err(ApiError::bad_request("You already have a service with that name"));
    }
    let key = issue_api_key(&state.passwords).await?;
    let origins = allowed_origins(request.origins())?;
    let at = now();
    // An assistant's record remembers which connection made it: that, and nothing an assistant
    // can say, is what lets the same connection later approve the service's first enrolment.
    let via_connection = user.assistant.as_ref().map(|a| a.connection_id);
    let application = ApplicationResponse {
        id: Uuid::new_v4(),
        name,
        description: request.description,
        enabled: request.enabled,
        allowed_origins: origins,
        api_key_rotated_at: at,
        created_at: at,
        updated_at: at,
        enrolled_at: None,
        created_via: if via_connection.is_some() { "mcp" } else { "console" }.to_string(),
    };
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO applications (id, owner_id, name, description, api_key_hash, enabled, api_key_rotated_at, created_at, updated_at, \
         created_via, created_by_mcp_connection) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(application.id)
    .bind(owner)
    .bind(&application.name)
    .bind(&application.description)
    .bind(&key.hash)
    .bind(application.enabled)
    .bind(at)
    .bind(at)
    .bind(at)
    .bind(&application.created_via)
    .bind(via_connection)
    .execute(&mut *tx)
    .await?;
    write_origins(&mut tx, application.id, &application.allowed_origins).await?;
    state
        .audit
        .record_admin(Some(user), AuditAction::ApplicationCreated, None, Some(&application.id.to_string()))
        .await?;
    tx.commit().await?;
    Ok(IssuedApplication { application, api_key: key.value })
}

/// `ApplicationService.update`.
pub async fn update(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: ApplicationRequest,
) -> ApiResult<ApplicationResponse> {
    let request = request.validated()?;
    let mut tx = state.db.begin().await?;
    require(&mut tx, id, user.owner_filter()).await?;
    let origins = allowed_origins(request.origins())?;
    sqlx::query("UPDATE applications SET name = $2, description = $3, enabled = $4, updated_at = $5 WHERE id = $1")
        .bind(id)
        .bind(request.name.as_deref().unwrap_or_default())
        .bind(&request.description)
        .bind(request.enabled)
        .bind(now())
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM application_origins WHERE application_id = $1").bind(id).execute(&mut *tx).await?;
    write_origins(&mut tx, id, &origins).await?;
    state.audit.record_admin(Some(user), AuditAction::ApplicationUpdated, None, Some(&id.to_string())).await?;
    let mut response: ApplicationResponse = require(&mut tx, id, user.owner_filter()).await?.into();
    tx.commit().await?;
    forget(state, id);
    // The stored set has no order of its own; answer in the order it was stated.
    response.allowed_origins = origins;
    Ok(response)
}

/// `ApplicationService.rotateKey`: issues a new key and invalidates the previous one at once.
pub async fn rotate_key(state: &AppState, user: &ConsoleUser, id: Uuid) -> ApiResult<IssuedApplication> {
    let mut tx = state.db.begin().await?;
    require(&mut tx, id, user.owner_filter()).await?;
    let key = reissue_key(&mut tx, state, id).await?;
    state.audit.record_admin(Some(user), AuditAction::ApplicationKeyRotated, None, Some(&id.to_string())).await?;
    let application = require(&mut tx, id, user.owner_filter()).await?.into();
    tx.commit().await?;
    forget(state, id);
    Ok(IssuedApplication { application, api_key: key })
}

/// Replaces an application's key inside the caller's transaction and answers the new one, which
/// exists nowhere else. Shared by rotation and by an enrolment's delivery, so a key handed to a
/// service takes back everything the previous one had exactly as a rotation does. The caller
/// commits, then calls [`forget`].
pub async fn reissue_key(conn: &mut PgConnection, state: &AppState, id: Uuid) -> ApiResult<String> {
    let key = issue_api_key(&state.passwords).await?;
    sqlx::query("UPDATE applications SET api_key_hash = $2, api_key_rotated_at = $3, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(&key.hash)
        .bind(now())
        .execute(&mut *conn)
        .await?;
    // A rotation is how a leaked key is taken back, so it takes back what the old key was
    // exchanged for as well.
    sqlx::query("DELETE FROM application_refresh_tokens WHERE application_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(key.value)
}

/// `ApplicationService.delete`.
pub async fn delete(state: &AppState, user: &ConsoleUser, id: Uuid) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    require(&mut tx, id, user.owner_filter()).await?;
    sqlx::query("DELETE FROM applications WHERE id = $1").bind(id).execute(&mut *tx).await?;
    state.audit.record_admin(Some(user), AuditAction::ApplicationDeleted, None, Some(&id.to_string())).await?;
    tx.commit().await?;
    forget(state, id);
    Ok(())
}

/// Drops everything held in memory about this identity: the verified key here, and through the
/// event the issued tokens and open streams in the modules that hold them.
pub fn forget(state: &AppState, id: Uuid) {
    state.api_keys.invalidate(id);
    state.events.publish(RegistryEvent::ApplicationChanged { application_id: id });
}

/// Scoped, always: somebody else's record answers "not found" rather than "not allowed".
async fn require(conn: &mut PgConnection, id: Uuid, owner: Uuid) -> ApiResult<ApplicationRow> {
    sqlx::query_as(&format!("{SELECT} WHERE a.id = $1 AND a.owner_id = $2"))
        .bind(id)
        .bind(owner)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| ApiError::not_found("Application not found"))
}

async fn write_origins(conn: &mut PgConnection, id: Uuid, origins: &[String]) -> Result<(), sqlx::Error> {
    for origin in origins {
        sqlx::query("INSERT INTO application_origins (application_id, origin) VALUES ($1, $2)")
            .bind(id)
            .bind(origin)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some(values: &[&str]) -> Vec<Option<String>> {
        values.iter().map(|v| Some(v.to_string())).collect()
    }

    #[test]
    fn origins_are_a_scheme_and_a_host_and_nothing_else() {
        assert_eq!(
            allowed_origins(&some(&[" https://app.example.com ", "http://localhost:5173", "https://app.example.com"]))
                .unwrap(),
            vec!["https://app.example.com", "http://localhost:5173"]
        );
        for bad in ["https://example.com/path", "*", "https://*.example.com", "ftp://x", "https://x:123456", ""] {
            let err = allowed_origins(&some(&[bad])).unwrap_err();
            assert_eq!(err.code(), Some(ErrorCode::BadRequest), "{bad}");
        }
        assert!(allowed_origins(&[None]).is_err());
    }

    #[test]
    fn the_request_is_validated_like_the_record() {
        let request = ApplicationRequest {
            name: Some("  ".into()),
            description: Some("x".repeat(501)),
            enabled: true,
            allowed_origins: Some(vec![Some("x".repeat(256))]),
        };
        let err = request.validated().unwrap_err();
        let errors = err.errors().unwrap();
        assert_eq!(errors["name"], "must not be blank");
        assert_eq!(errors["description"], "size must be between 0 and 500");
        assert_eq!(errors["allowedOrigins[0]"], "size must be between 0 and 255");
        let control = ApplicationRequest {
            name: Some("a\u{7}b".into()),
            description: None,
            enabled: true,
            allowed_origins: None,
        };
        assert_eq!(control.validated().unwrap_err().errors().unwrap()["name"], "must not contain control characters");
    }
}
