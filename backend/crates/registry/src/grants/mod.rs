//! Who may call what (`io.janus.grants`). Everything the gateway authorises comes from a grant
//! written here.
//!
//! A grant has no owner column of its own: both sides belong to the same person ([`bind`] refuses
//! to tie together two owners), so scoping through the application is enough.

pub mod scope;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, put};
use chrono::{DateTime, Utc};
use janus_core::prelude::*;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::support::now;
use scope::GrantScope;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/grants", get(list_route).post(create_route))
        .route("/api/admin/grants/{id}", put(update_route).delete(delete_route))
}

/// What an administrator may state about one application's access to one provider
/// (`GrantRequest.java`).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantRequest {
    pub application_id: Option<Uuid>,
    pub provider_id: Option<Uuid>,
    pub credential_id: Option<Uuid>,
    pub enabled: bool,
    pub rate_limit_per_minute: Option<i32>,
    pub rate_limit_burst: Option<i32>,
    pub path_prefix: Option<String>,
    pub methods: Option<Vec<Option<String>>>,
    /// Absent is yes, which is what every grant written before the question was asked does.
    pub allow_account_identity: Option<bool>,
    pub graphql_operations: Option<Vec<Option<String>>>,
    pub graphql_root_fields: Option<Vec<Option<String>>>,
}

impl GrantRequest {
    fn validate(&self) -> ApiResult<()> {
        let mut v = Validator::new();
        v.not_null("applicationId", &self.application_id)
            .not_null("providerId", &self.provider_id)
            .not_null("credentialId", &self.credential_id)
            .min("rateLimitPerMinute", self.rate_limit_per_minute.map(i64::from), 0)
            .max("rateLimitPerMinute", self.rate_limit_per_minute.map(i64::from), 1_000_000)
            .min("rateLimitBurst", self.rate_limit_burst.map(i64::from), 0)
            .max("rateLimitBurst", self.rate_limit_burst.map(i64::from), 100_000)
            .size("pathPrefix", self.path_prefix.as_deref(), 0, 512);
        elements(&mut v, "methods", self.methods.as_deref(), 10);
        v.count("graphqlOperations", self.graphql_operations.as_deref(), 0, 3);
        elements(&mut v, "graphqlOperations", self.graphql_operations.as_deref(), 20);
        v.count("graphqlRootFields", self.graphql_root_fields.as_deref(), 0, 50);
        elements(&mut v, "graphqlRootFields", self.graphql_root_fields.as_deref(), 100);
        v.finish()
    }

    /// `Grant.Quota`: a burst with nothing to burst against is a mistake, not a default.
    pub fn quota(&self) -> ApiResult<(i32, i32)> {
        let per_minute = self.rate_limit_per_minute.unwrap_or(0);
        let burst = self.rate_limit_burst.unwrap_or(0);
        if burst > 0 && per_minute == 0 {
            return Err(ApiError::bad_request("A burst is only meaningful with a per-minute rate limit"));
        }
        Ok((per_minute, burst))
    }

    /// Absent means the whole destination; the parts are read together.
    pub fn scope(&self) -> ApiResult<GrantScope> {
        GrantScope::of(
            self.path_prefix.as_deref(),
            joined(&self.methods).as_deref(),
            self.allow_account_identity.unwrap_or(true),
            joined(&self.graphql_operations).as_deref(),
            joined(&self.graphql_root_fields).as_deref(),
        )
        .map_err(ApiError::bad_request)
    }
}

fn elements(v: &mut Validator, field: &str, values: Option<&[Option<String>]>, max: usize) {
    for (i, value) in values.unwrap_or_default().iter().enumerate() {
        v.size(&format!("{field}[{i}]"), value.as_deref(), 0, max);
    }
}

/// `String.join(",", values)`, which spells a null element `null`.
fn joined(values: &Option<Vec<Option<String>>>) -> Option<String> {
    values.as_ref().map(|list| list.iter().map(|v| v.as_deref().unwrap_or("null")).collect::<Vec<_>>().join(","))
}

/// One application's access to one provider, as the console sees it (`GrantResponse.java`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GrantResponse {
    pub id: Uuid,
    pub application_id: Uuid,
    pub application_name: String,
    pub provider_id: Uuid,
    pub provider_name: String,
    pub credential_id: Uuid,
    pub credential_name: String,
    pub enabled: bool,
    pub rate_limit_per_minute: i32,
    pub rate_limit_burst: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_prefix: Option<String>,
    pub methods: Vec<String>,
    pub allow_account_identity: bool,
    pub graphql_operations: Vec<String>,
    pub graphql_root_fields: Vec<String>,
    #[serde(with = "janus_core::json::instant")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    pub updated_at: DateTime<Utc>,
}

/// A grant in the console's list: the record, and when it was last used.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedGrant {
    #[serde(flatten)]
    pub grant: GrantResponse,
    /// The service's latest call to this API that the journal still holds; null when it holds
    /// none.
    #[serde(with = "janus_core::json::instant_opt")]
    pub last_call_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct GrantRow {
    id: Uuid,
    application_id: Uuid,
    application_name: String,
    provider_id: Uuid,
    provider_name: String,
    credential_id: Uuid,
    credential_name: String,
    enabled: bool,
    rate_limit_per_minute: i32,
    rate_limit_burst: i32,
    path_prefix: Option<String>,
    allowed_methods: Option<String>,
    allow_account_identity: bool,
    graphql_operations: Option<String>,
    graphql_root_fields: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl GrantRow {
    fn response(self) -> ApiResult<GrantResponse> {
        let scope = GrantScope::of(
            self.path_prefix.as_deref(),
            self.allowed_methods.as_deref(),
            self.allow_account_identity,
            self.graphql_operations.as_deref(),
            self.graphql_root_fields.as_deref(),
        )
        .map_err(|e| ApiError::internal(anyhow::anyhow!("grant {} holds an unreadable scope: {e}", self.id)))?;
        Ok(GrantResponse {
            id: self.id,
            application_id: self.application_id,
            application_name: self.application_name,
            provider_id: self.provider_id,
            provider_name: self.provider_name,
            credential_id: self.credential_id,
            credential_name: self.credential_name,
            enabled: self.enabled,
            rate_limit_per_minute: self.rate_limit_per_minute,
            rate_limit_burst: self.rate_limit_burst,
            path_prefix: scope.stored_prefix(),
            methods: scope.ordered_methods(),
            allow_account_identity: scope.admits_account_identity(),
            graphql_operations: scope.ordered_operations().iter().map(|o| o.as_str().to_string()).collect(),
            graphql_root_fields: scope.ordered_root_fields(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

const SELECT: &str = "SELECT g.id, g.application_id, a.name AS application_name, g.provider_id, p.name AS provider_name, \
     g.credential_id, c.name AS credential_name, g.enabled, g.rate_limit_per_minute, g.rate_limit_burst, \
     g.path_prefix, g.allowed_methods, g.allow_account_identity, g.graphql_operations, g.graphql_root_fields, \
     g.created_at, g.updated_at \
     FROM grants g JOIN applications a ON a.id = g.application_id JOIN providers p ON p.id = g.provider_id \
     JOIN credentials c ON c.id = g.credential_id";

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct BoundApplication {
    pub id: Uuid,
    pub owner_id: Uuid,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct BoundProvider {
    pub id: Uuid,
    pub graphql_path: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct BoundCredential {
    pub provider_id: Uuid,
    pub owner_id: Uuid,
}

/// `Grant.bind`: refuses the two combinations that would make a grant mean something nobody
/// stated. The owner check is the load-bearing one for the separation between people.
pub(crate) fn bind(
    application: &BoundApplication,
    provider: &BoundProvider,
    credential: &BoundCredential,
) -> ApiResult<()> {
    if credential.provider_id != provider.id {
        return Err(ApiError::bad_request("Credential belongs to a different provider"));
    }
    if application.owner_id != credential.owner_id {
        return Err(ApiError::bad_request("Service and API activation belong to different owners"));
    }
    Ok(())
}

/// The three records a request names, looked up in Java's order and scoped to the caller, then
/// everything the request states checked against them.
struct Resolved {
    application: BoundApplication,
    provider: BoundProvider,
    per_minute: i32,
    burst: i32,
    scope: GrantScope,
}

async fn resolve(conn: &mut PgConnection, owner: Uuid, request: &GrantRequest) -> ApiResult<Resolved> {
    let provider: BoundProvider = sqlx::query_as("SELECT id, graphql_path FROM providers WHERE id = $1")
        .bind(request.provider_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| ApiError::not_found("Provider not found"))?;
    let application: BoundApplication =
        sqlx::query_as("SELECT id, owner_id FROM applications WHERE id = $1 AND owner_id = $2")
            .bind(request.application_id)
            .bind(owner)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| ApiError::not_found("Application not found"))?;
    let credential: BoundCredential =
        sqlx::query_as("SELECT provider_id, owner_id FROM credentials WHERE id = $1 AND owner_id = $2")
            .bind(request.credential_id)
            .bind(owner)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| ApiError::not_found("Credential not found"))?;
    bind(&application, &provider, &credential)?;
    let (per_minute, burst) = request.quota()?;
    let scope = request.scope()?;
    // A GraphQL ceiling on an API with no GraphQL endpoint would be a rule with nowhere to apply.
    if scope.narrows_graphql() && provider.graphql_path.is_none() {
        return Err(ApiError::bad_request(
            "This API declares no GraphQL endpoint, so there is no operation for a GraphQL scope to narrow",
        ));
    }
    scope.validate().map_err(ApiError::bad_request)?;
    Ok(Resolved { application, provider, per_minute, burst, scope })
}

async fn list_route(State(state): State<AppState>, user: ConsoleUser) -> ApiResult<ApiJson<Vec<ListedGrant>>> {
    Ok(ApiJson(list_with_last_calls(&state, &user).await?))
}

async fn create_route(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiJson(request): ApiJson<GrantRequest>,
) -> ApiResult<ApiJson<GrantResponse>> {
    Ok(ApiJson(create(&state, &user, request).await?))
}

async fn update_route(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<GrantRequest>,
) -> ApiResult<ApiJson<GrantResponse>> {
    Ok(ApiJson(update(&state, &user, id, request).await?))
}

async fn delete_route(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<StatusCode> {
    delete(&state, &user, id).await?;
    Ok(StatusCode::OK)
}

/// `GrantService.list`: every grant on the caller's own services.
pub async fn list(state: &AppState, user: &ConsoleUser) -> ApiResult<Vec<GrantResponse>> {
    let rows: Vec<GrantRow> = sqlx::query_as(&format!("{SELECT} WHERE a.owner_id = $1"))
        .bind(user.owner_filter())
        .fetch_all(&state.db)
        .await?;
    rows.into_iter().map(GrantRow::response).collect()
}

/// The latest gateway event of each service and API an owner's grants tie together, from the
/// owner's own events: one index probe per grant, never a read of the service's history.
const LAST_CALLS: &str = "SELECT g.id, \
     (SELECT e.occurred_at FROM audit_events e \
       WHERE e.owner_id = a.owner_id AND e.actor_id = g.application_id::text AND e.provider_id = g.provider_id \
         AND e.action = 'GATEWAY_REQUEST' \
       ORDER BY e.occurred_at DESC LIMIT 1) AS last_call_at \
     FROM grants g JOIN applications a ON a.id = g.application_id WHERE a.owner_id = $1";

/// The caller's own grants as the console lists them: each with its latest call. Kept apart from
/// [`list`], which other callers (the MCP tools) answer from as it is.
pub async fn list_with_last_calls(state: &AppState, user: &ConsoleUser) -> ApiResult<Vec<ListedGrant>> {
    let grants = list(state, user).await?;
    let last_calls: std::collections::HashMap<Uuid, Option<DateTime<Utc>>> =
        sqlx::query_as::<_, (Uuid, Option<DateTime<Utc>>)>(LAST_CALLS)
            .bind(user.owner_filter())
            .fetch_all(&state.db)
            .await?
            .into_iter()
            .collect();
    Ok(grants
        .into_iter()
        .map(|grant| ListedGrant { last_call_at: last_calls.get(&grant.id).copied().flatten(), grant })
        .collect())
}

/// `GrantService.create`: validated here, as the controller's `@Valid` did.
pub async fn create(state: &AppState, user: &ConsoleUser, request: GrantRequest) -> ApiResult<GrantResponse> {
    request.validate()?;
    let mut tx = state.db.begin().await?;
    let r = resolve(&mut tx, user.owner_filter(), &request).await?;
    let id = Uuid::new_v4();
    let at = now();
    sqlx::query(
        "INSERT INTO grants (id, application_id, provider_id, credential_id, enabled, rate_limit_per_minute, rate_limit_burst, \
         path_prefix, allowed_methods, allow_account_identity, graphql_operations, graphql_root_fields, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)",
    )
    .bind(id)
    .bind(r.application.id)
    .bind(r.provider.id)
    .bind(request.credential_id)
    .bind(request.enabled)
    .bind(r.per_minute)
    .bind(r.burst)
    .bind(r.scope.stored_prefix())
    .bind(r.scope.stored_methods())
    .bind(r.scope.admits_account_identity())
    .bind(r.scope.stored_operations())
    .bind(r.scope.stored_root_fields())
    .bind(at)
    .execute(&mut *tx)
    .await?;
    state.audit.record_admin(Some(user), AuditAction::GrantCreated, Some(r.provider.id), Some(&id.to_string())).await?;
    let response = require(&mut tx, id, user.owner_filter()).await?.response()?;
    tx.commit().await?;
    state.events.publish(RegistryEvent::GrantChanged {
        grant_id: id,
        application_id: r.application.id,
        provider_id: r.provider.id,
    });
    Ok(response)
}

/// `GrantService.update`.
pub async fn update(state: &AppState, user: &ConsoleUser, id: Uuid, request: GrantRequest) -> ApiResult<GrantResponse> {
    update_grant(state, user, id, request, false).await
}

/// [`update`] for a caller who may change what a grant allows but not what it binds: the
/// application, API and credential must be the ones stored, read under the row's lock, so a
/// re-binding made meanwhile in the console is not quietly undone either.
pub async fn update_scope(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: GrantRequest,
) -> ApiResult<GrantResponse> {
    update_grant(state, user, id, request, true).await
}

async fn update_grant(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: GrantRequest,
    keep_binding: bool,
) -> ApiResult<GrantResponse> {
    request.validate()?;
    let mut tx = state.db.begin().await?;
    let before = require(&mut tx, id, user.owner_filter()).await?;
    if keep_binding {
        let bound: (Uuid, Uuid, Uuid) =
            sqlx::query_as("SELECT application_id, provider_id, credential_id FROM grants WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        if (request.application_id, request.provider_id, request.credential_id)
            != (Some(bound.0), Some(bound.1), Some(bound.2))
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "A grant's application, API and credential are changed only in the console",
            ));
        }
    }
    let r = resolve(&mut tx, user.owner_filter(), &request).await?;
    sqlx::query(
        "UPDATE grants SET application_id = $2, provider_id = $3, credential_id = $4, enabled = $5, rate_limit_per_minute = $6, \
         rate_limit_burst = $7, path_prefix = $8, allowed_methods = $9, allow_account_identity = $10, graphql_operations = $11, \
         graphql_root_fields = $12, updated_at = $13 WHERE id = $1",
    )
    .bind(id)
    .bind(r.application.id)
    .bind(r.provider.id)
    .bind(request.credential_id)
    .bind(request.enabled)
    .bind(r.per_minute)
    .bind(r.burst)
    .bind(r.scope.stored_prefix())
    .bind(r.scope.stored_methods())
    .bind(r.scope.admits_account_identity())
    .bind(r.scope.stored_operations())
    .bind(r.scope.stored_root_fields())
    .bind(now())
    .execute(&mut *tx)
    .await?;
    state.audit.record_admin(Some(user), AuditAction::GrantUpdated, Some(r.provider.id), Some(&id.to_string())).await?;
    let response = require(&mut tx, id, user.owner_filter()).await?.response()?;
    tx.commit().await?;
    // A new allowance must not inherit the tokens the old one had left, and a narrowed grant must
    // not go on being authorised by the copy the gateway is holding — under either binding.
    state.events.publish(RegistryEvent::GrantChanged {
        grant_id: id,
        application_id: before.application_id,
        provider_id: before.provider_id,
    });
    if (before.application_id, before.provider_id) != (r.application.id, r.provider.id) {
        state.events.publish(RegistryEvent::GrantChanged {
            grant_id: id,
            application_id: r.application.id,
            provider_id: r.provider.id,
        });
    }
    Ok(response)
}

/// `GrantService.delete`.
pub async fn delete(state: &AppState, user: &ConsoleUser, id: Uuid) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    let grant = require(&mut tx, id, user.owner_filter()).await?;
    sqlx::query("DELETE FROM grants WHERE id = $1").bind(id).execute(&mut *tx).await?;
    state
        .audit
        .record_admin(Some(user), AuditAction::GrantDeleted, Some(grant.provider_id), Some(&id.to_string()))
        .await?;
    tx.commit().await?;
    state.events.publish(RegistryEvent::GrantChanged {
        grant_id: id,
        application_id: grant.application_id,
        provider_id: grant.provider_id,
    });
    Ok(())
}

async fn require(conn: &mut PgConnection, id: Uuid, owner: Uuid) -> ApiResult<GrantRow> {
    sqlx::query_as(&format!("{SELECT} WHERE g.id = $1 AND a.owner_id = $2"))
        .bind(id)
        .bind(owner)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| ApiError::not_found("Grant not found"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_to_bind_a_service_and_an_api_that_belong_to_different_owners() {
        let provider = BoundProvider { id: Uuid::new_v4(), graphql_path: None };
        let application = BoundApplication { id: Uuid::new_v4(), owner_id: Uuid::new_v4() };
        let theirs = BoundCredential { provider_id: provider.id, owner_id: Uuid::new_v4() };
        let err = bind(&application, &provider, &theirs).unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(err.detail(), Some("Service and API activation belong to different owners"));
    }

    #[test]
    fn a_credential_from_another_provider_is_refused() {
        let provider = BoundProvider { id: Uuid::new_v4(), graphql_path: None };
        let owner = Uuid::new_v4();
        let application = BoundApplication { id: Uuid::new_v4(), owner_id: owner };
        let other = BoundCredential { provider_id: Uuid::new_v4(), owner_id: owner };
        assert_eq!(
            bind(&application, &provider, &other).unwrap_err().detail(),
            Some("Credential belongs to a different provider")
        );
        let mine = BoundCredential { provider_id: provider.id, owner_id: owner };
        assert!(bind(&application, &provider, &mine).is_ok());
    }

    #[test]
    fn refuses_a_burst_without_an_allowance() {
        let request = GrantRequest { rate_limit_per_minute: Some(0), rate_limit_burst: Some(10), ..Default::default() };
        assert_eq!(request.quota().unwrap_err().code(), Some(ErrorCode::BadRequest));
        let request =
            GrantRequest { rate_limit_per_minute: Some(60), rate_limit_burst: Some(10), ..Default::default() };
        assert_eq!(request.quota().unwrap(), (60, 10));
    }

    #[test]
    fn the_request_is_validated_like_bean_validation() {
        let request = GrantRequest {
            rate_limit_per_minute: Some(-1),
            rate_limit_burst: Some(100_001),
            methods: Some(vec![Some("X".repeat(11))]),
            graphql_operations: Some(vec![None, None, None, None]),
            ..Default::default()
        };
        let err = request.validate().unwrap_err();
        let errors = err.errors().unwrap();
        assert_eq!(errors["applicationId"], "must not be null");
        assert_eq!(errors["rateLimitPerMinute"], "must be greater than or equal to 0");
        assert_eq!(errors["rateLimitBurst"], "must be less than or equal to 100000");
        assert_eq!(errors["methods[0]"], "size must be between 0 and 10");
        assert_eq!(errors["graphqlOperations"], "size must be between 0 and 3");
    }

    #[test]
    fn absent_scope_fields_are_the_whole_destination() {
        let request = GrantRequest::default();
        assert_eq!(request.scope().unwrap(), GrantScope::everything());
        let request = GrantRequest {
            methods: Some(vec![Some("get".into()), Some("post".into())]),
            allow_account_identity: Some(false),
            ..Default::default()
        };
        let scope = request.scope().unwrap();
        assert_eq!(scope.ordered_methods(), vec!["GET", "POST"]);
        assert!(!scope.admits_account_identity());
    }
}
