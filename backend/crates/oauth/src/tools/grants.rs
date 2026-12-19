//! `GrantService` (list, create, update, delete) as the MCP tools call it, with `GrantRequest`'s
//! validation, `GrantScope`'s normalisation and `GrantResponse`'s shape.

use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use janus_core::audit::AuditAction;
use janus_core::auth::ConsoleUser;
use janus_core::events::RegistryEvent;
use janus_core::state::AppState;
use regex::Regex;
use serde::Serialize;
use uuid::Uuid;

use super::ToolFailure;
use super::args::{Fields, Kind, Spec, Violations, matches, refuse};

/// `GrantRequest`'s components, in declaration order.
pub const SPEC: Spec = &[
    ("applicationId", Kind::Uuid),
    ("providerId", Kind::Uuid),
    ("credentialId", Kind::Uuid),
    ("enabled", Kind::Bool),
    ("rateLimitPerMinute", Kind::Int),
    ("rateLimitBurst", Kind::Int),
    ("pathPrefix", Kind::Str),
    ("methods", Kind::StrList),
    ("allowAccountIdentity", Kind::OptBool),
    ("graphqlOperations", Kind::StrList),
    ("graphqlRootFields", Kind::StrList),
];

const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
const OPERATIONS: &[&str] = &["QUERY", "MUTATION", "SUBSCRIPTION"];
static FIELD_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("[_A-Za-z][_0-9A-Za-z]*").unwrap());

/// `GrantRequest`, validated.
pub struct GrantRequest {
    application_id: Uuid,
    provider_id: Uuid,
    credential_id: Uuid,
    enabled: bool,
    rate_limit_per_minute: i32,
    rate_limit_burst: i32,
    path_prefix: Option<String>,
    methods: Option<Vec<String>>,
    allow_account_identity: bool,
    graphql_operations: Option<Vec<String>>,
    graphql_root_fields: Option<Vec<String>>,
}

impl GrantRequest {
    pub fn from_fields(f: &Fields) -> Result<Self, ToolFailure> {
        let methods = f.list("methods");
        let operations = f.list("graphqlOperations");
        let fields = f.list("graphqlRootFields");
        let mut v = Violations::default();
        v.not_null("applicationId", &f.uuid("applicationId"))
            .not_null("providerId", &f.uuid("providerId"))
            .not_null("credentialId", &f.uuid("credentialId"))
            .range("rateLimitPerMinute", f.int("rateLimitPerMinute"), 0, 1_000_000)
            .range("rateLimitBurst", f.int("rateLimitBurst"), 0, 100_000)
            .size("pathPrefix", f.str("pathPrefix").as_deref(), 512)
            .each_size("methods", methods.as_deref(), 10)
            .count("graphqlOperations", operations.as_deref(), 3)
            .each_size("graphqlOperations", operations.as_deref(), 20)
            .count("graphqlRootFields", fields.as_deref(), 50)
            .each_size("graphqlRootFields", fields.as_deref(), 100);
        v.finish()?;
        Ok(Self {
            application_id: f.uuid("applicationId").unwrap_or_default(),
            provider_id: f.uuid("providerId").unwrap_or_default(),
            credential_id: f.uuid("credentialId").unwrap_or_default(),
            enabled: f.bool("enabled"),
            rate_limit_per_minute: f.int("rateLimitPerMinute").unwrap_or(0) as i32,
            rate_limit_burst: f.int("rateLimitBurst").unwrap_or(0) as i32,
            path_prefix: f.str("pathPrefix"),
            methods,
            allow_account_identity: f.opt_bool("allowAccountIdentity").unwrap_or(true),
            graphql_operations: operations,
            graphql_root_fields: fields,
        })
    }
}

/// `GrantScope`, as stored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scope {
    pub path_prefix: Option<String>,
    /// In `KNOWN` order.
    pub methods: Vec<String>,
    pub allow_account_identity: bool,
    /// In enum order.
    pub operations: Vec<String>,
    /// Sorted.
    pub root_fields: Vec<String>,
    /// The methods as named, for `validate()` to refuse the ones the gateway does not forward.
    named: Vec<String>,
}

fn split(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or("")
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .map(|p| p.trim().to_string())
        .collect()
}

fn joined(values: &Option<Vec<String>>) -> Option<String> {
    values.as_ref().map(|v| v.join(","))
}

impl Scope {
    /// `GrantScope.of`: refusing what it cannot read, then `validate()` refusing what it must not store.
    pub fn of(
        path_prefix: Option<&str>,
        methods: Option<&str>,
        allow_account_identity: bool,
        operations: Option<&str>,
        root_fields: Option<&str>,
    ) -> Result<Self, ToolFailure> {
        let path_prefix = normalise_prefix(path_prefix)?;
        let mut named: Vec<String> = Vec::new();
        for m in split(methods) {
            let m = m.to_uppercase();
            if !named.contains(&m) {
                named.push(m);
            }
        }
        let mut ops: Vec<&str> = Vec::new();
        for o in split(operations) {
            let upper = o.trim().to_uppercase();
            let Some(op) = OPERATIONS.iter().find(|k| **k == upper) else {
                return Err(refuse(format!("'{}' is not a GraphQL operation type", o.trim())));
            };
            if !ops.contains(op) {
                ops.push(op);
            }
        }
        let mut fields: Vec<String> = Vec::new();
        for f in split(root_fields) {
            if !fields.contains(&f) {
                fields.push(f);
            }
        }
        fields.sort();
        let scope = Self {
            path_prefix,
            methods: METHODS.iter().filter(|k| named.iter().any(|m| m == *k)).map(|s| s.to_string()).collect(),
            allow_account_identity,
            operations: OPERATIONS.iter().filter(|k| ops.contains(k)).map(|s| s.to_string()).collect(),
            root_fields: fields,
            named,
        };
        Ok(scope)
    }

    /// `GrantScope.validate()`.
    fn validate(&self) -> Result<(), ToolFailure> {
        if let Some(m) = self.named.iter().find(|m| !METHODS.contains(&m.as_str())) {
            return Err(refuse(format!("'{m}' is not a method the gateway forwards")));
        }
        if self.root_fields.len() > 50 {
            return Err(refuse("A grant names at most 50 root fields"));
        }
        if let Some(f) = self.root_fields.iter().find(|f| !matches(&FIELD_NAME, f)) {
            return Err(refuse(format!("'{f}' is not a GraphQL field name")));
        }
        if self.stored_root_fields().is_some_and(|s| s.encode_utf16().count() > 1000) {
            return Err(refuse("The root fields are longer than 1000 characters"));
        }
        Ok(())
    }

    pub fn narrows_graphql(&self) -> bool {
        !self.operations.is_empty() || !self.root_fields.is_empty()
    }
    fn stored_methods(&self) -> Option<String> {
        (!self.methods.is_empty()).then(|| self.methods.join(","))
    }
    fn stored_operations(&self) -> Option<String> {
        (!self.operations.is_empty()).then(|| self.operations.join(","))
    }
    fn stored_root_fields(&self) -> Option<String> {
        (!self.root_fields.is_empty()).then(|| self.root_fields.join(","))
    }
}

fn normalise_prefix(value: Option<&str>) -> Result<Option<String>, ToolFailure> {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else { return Ok(None) };
    let mut prefix = value.trim().to_string();
    if !prefix.starts_with('/') {
        prefix.insert(0, '/');
    }
    if prefix.encode_utf16().count() > 512 {
        return Err(refuse("Path prefix is longer than 512 characters"));
    }
    if prefix.contains('?') || prefix.contains('#') {
        return Err(refuse("Path prefix is a path: it carries no query and no fragment"));
    }
    if prefix.contains("//") || prefix.contains("..") {
        return Err(refuse("Path prefix must not contain empty or traversal segments"));
    }
    while prefix.len() > 1 && prefix.ends_with('/') {
        prefix.pop();
    }
    Ok(if prefix == "/" { None } else { Some(prefix) })
}

/// `GrantResponse`.
#[derive(Debug, Clone, Serialize)]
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

#[derive(sqlx::FromRow)]
struct Row {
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

impl Row {
    fn response(self) -> GrantResponse {
        // A stored scope reads back as it was written; anything unreadable is shown as stored.
        let scope = Scope::of(
            self.path_prefix.as_deref(),
            self.allowed_methods.as_deref(),
            self.allow_account_identity,
            self.graphql_operations.as_deref(),
            self.graphql_root_fields.as_deref(),
        )
        .unwrap_or_default();
        GrantResponse {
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
            path_prefix: scope.path_prefix,
            methods: scope.methods,
            allow_account_identity: self.allow_account_identity,
            graphql_operations: scope.operations,
            graphql_root_fields: scope.root_fields,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

const SELECT: &str = "SELECT g.id, g.application_id, a.name AS application_name, g.provider_id, p.name AS provider_name, \
     g.credential_id, c.name AS credential_name, g.enabled, g.rate_limit_per_minute, g.rate_limit_burst, g.path_prefix, \
     g.allowed_methods, g.allow_account_identity, g.graphql_operations, g.graphql_root_fields, g.created_at, g.updated_at \
     FROM grants g JOIN applications a ON a.id = g.application_id JOIN providers p ON p.id = g.provider_id \
     JOIN credentials c ON c.id = g.credential_id";

/// `GrantService.list`: grants of the caller's own applications.
pub async fn list(state: &AppState, user: &ConsoleUser) -> Result<Vec<GrantResponse>, ToolFailure> {
    let rows = sqlx::query_as::<_, Row>(&format!("{SELECT} WHERE a.owner_id = $1"))
        .bind(user.owner_filter())
        .fetch_all(&state.db)
        .await?;
    Ok(rows.into_iter().map(Row::response).collect())
}

async fn find(state: &AppState, user: &ConsoleUser, id: Uuid) -> Result<Option<GrantResponse>, sqlx::Error> {
    Ok(sqlx::query_as::<_, Row>(&format!("{SELECT} WHERE g.id = $1 AND a.owner_id = $2"))
        .bind(id)
        .bind(user.owner_filter())
        .fetch_optional(&state.db)
        .await?
        .map(Row::response))
}

/// What a grant binds, checked as `GrantService` and `Grant.bind` check it, in their order.
struct Bound {
    provider_is_graphql: bool,
}

async fn bind(state: &AppState, user: &ConsoleUser, request: &GrantRequest) -> Result<Bound, ToolFailure> {
    let owner = user.owner_filter();
    let provider: Option<Option<String>> = sqlx::query_scalar("SELECT graphql_path FROM providers WHERE id = $1")
        .bind(request.provider_id)
        .fetch_optional(&state.db)
        .await?;
    let Some(graphql_path) = provider else { return Err(refuse("Provider not found")) };
    let application: Option<Uuid> = sqlx::query_scalar("SELECT owner_id FROM applications WHERE id = $1 AND owner_id = $2")
        .bind(request.application_id)
        .bind(owner)
        .fetch_optional(&state.db)
        .await?;
    let Some(application_owner) = application else { return Err(refuse("Application not found")) };
    let credential: Option<(Uuid, Uuid)> =
        sqlx::query_as("SELECT provider_id, owner_id FROM credentials WHERE id = $1 AND owner_id = $2")
            .bind(request.credential_id)
            .bind(owner)
            .fetch_optional(&state.db)
            .await?;
    let Some((credential_provider, credential_owner)) = credential else {
        return Err(refuse("Credential not found"));
    };
    if credential_provider != request.provider_id {
        return Err(refuse("Credential belongs to a different provider"));
    }
    if application_owner != credential_owner {
        return Err(refuse("Service and API activation belong to different owners"));
    }
    Ok(Bound { provider_is_graphql: graphql_path.is_some() })
}

/// `applyQuota` then `scopeFor` then `applyScope`.
fn quota_and_scope(request: &GrantRequest, bound: &Bound) -> Result<Scope, ToolFailure> {
    if request.rate_limit_burst > 0 && request.rate_limit_per_minute == 0 {
        return Err(refuse("A burst is only meaningful with a per-minute rate limit"));
    }
    let scope = Scope::of(
        request.path_prefix.as_deref(),
        joined(&request.methods).as_deref(),
        request.allow_account_identity,
        joined(&request.graphql_operations).as_deref(),
        joined(&request.graphql_root_fields).as_deref(),
    )?;
    if scope.narrows_graphql() && !bound.provider_is_graphql {
        return Err(refuse(
            "This API declares no GraphQL endpoint, so there is no operation for a GraphQL scope to narrow",
        ));
    }
    scope.validate()?;
    Ok(scope)
}

fn now() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

/// `GrantService.create`.
pub async fn create(state: &AppState, user: &ConsoleUser, request: GrantRequest) -> Result<GrantResponse, ToolFailure> {
    let bound = bind(state, user, &request).await?;
    let scope = quota_and_scope(&request, &bound)?;
    let id = Uuid::new_v4();
    let at = now();
    sqlx::query(
        "INSERT INTO grants (id, application_id, provider_id, credential_id, enabled, rate_limit_per_minute, \
         rate_limit_burst, path_prefix, allowed_methods, allow_account_identity, graphql_operations, graphql_root_fields, \
         created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)",
    )
    .bind(id)
    .bind(request.application_id)
    .bind(request.provider_id)
    .bind(request.credential_id)
    .bind(request.enabled)
    .bind(request.rate_limit_per_minute)
    .bind(request.rate_limit_burst)
    .bind(&scope.path_prefix)
    .bind(scope.stored_methods())
    .bind(scope.allow_account_identity)
    .bind(scope.stored_operations())
    .bind(scope.stored_root_fields())
    .bind(at)
    .execute(&state.db)
    .await?;
    state.events.publish(RegistryEvent::GrantChanged {
        grant_id: id,
        application_id: request.application_id,
        provider_id: request.provider_id,
    });
    state.audit.record_admin(Some(user), AuditAction::GrantCreated, Some(request.provider_id), Some(&id.to_string())).await?;
    find(state, user, id).await?.ok_or_else(|| ToolFailure::Internal(anyhow::anyhow!("grant {id} vanished")))
}

/// `GrantService.update`.
pub async fn update(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: GrantRequest,
) -> Result<GrantResponse, ToolFailure> {
    let current = find(state, user, id).await?.ok_or_else(|| refuse("Grant not found"))?;
    let bound = bind(state, user, &request).await?;
    let scope = quota_and_scope(&request, &bound)?;
    let unchanged = current.application_id == request.application_id
        && current.provider_id == request.provider_id
        && current.credential_id == request.credential_id
        && current.enabled == request.enabled
        && current.rate_limit_per_minute == request.rate_limit_per_minute
        && current.rate_limit_burst == request.rate_limit_burst
        && current.path_prefix == scope.path_prefix
        && current.methods == scope.methods
        && current.allow_account_identity == scope.allow_account_identity
        && current.graphql_operations == scope.operations
        && current.graphql_root_fields == scope.root_fields;
    let updated_at = if unchanged { current.updated_at } else { now() };
    sqlx::query(
        "UPDATE grants SET application_id = $2, provider_id = $3, credential_id = $4, enabled = $5, \
         rate_limit_per_minute = $6, rate_limit_burst = $7, path_prefix = $8, allowed_methods = $9, \
         allow_account_identity = $10, graphql_operations = $11, graphql_root_fields = $12, updated_at = $13 WHERE id = $1",
    )
    .bind(id)
    .bind(request.application_id)
    .bind(request.provider_id)
    .bind(request.credential_id)
    .bind(request.enabled)
    .bind(request.rate_limit_per_minute)
    .bind(request.rate_limit_burst)
    .bind(&scope.path_prefix)
    .bind(scope.stored_methods())
    .bind(scope.allow_account_identity)
    .bind(scope.stored_operations())
    .bind(scope.stored_root_fields())
    .bind(updated_at)
    .execute(&state.db)
    .await?;
    state.events.publish(RegistryEvent::GrantChanged {
        grant_id: id,
        application_id: current.application_id,
        provider_id: current.provider_id,
    });
    if current.application_id != request.application_id || current.provider_id != request.provider_id {
        state.events.publish(RegistryEvent::GrantChanged {
            grant_id: id,
            application_id: request.application_id,
            provider_id: request.provider_id,
        });
    }
    state.audit.record_admin(Some(user), AuditAction::GrantUpdated, Some(request.provider_id), Some(&id.to_string())).await?;
    find(state, user, id).await?.ok_or_else(|| refuse("Grant not found"))
}

/// `GrantService.delete`.
pub async fn delete(state: &AppState, user: &ConsoleUser, id: Uuid) -> Result<(), ToolFailure> {
    let current = find(state, user, id).await?.ok_or_else(|| refuse("Grant not found"))?;
    sqlx::query("DELETE FROM grants WHERE id = $1").bind(id).execute(&state.db).await?;
    state.events.publish(RegistryEvent::GrantChanged {
        grant_id: id,
        application_id: current.application_id,
        provider_id: current.provider_id,
    });
    state.audit.record_admin(Some(user), AuditAction::GrantDeleted, Some(current.provider_id), Some(&id.to_string())).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_normalise_like_grant_scope() {
        let s = Scope::of(Some("v1/albums/"), Some("get,HEAD,get"), true, Some("query"), Some("b,a")).unwrap();
        assert_eq!(s.path_prefix.as_deref(), Some("/v1/albums"));
        assert_eq!(s.methods, ["GET", "HEAD"]);
        assert_eq!(s.operations, ["QUERY"]);
        assert_eq!(s.root_fields, ["a", "b"]);
        assert_eq!(Scope::of(Some("/"), None, true, None, None).unwrap().path_prefix, None);
        assert!(matches!(Scope::of(None, Some("TRACE"), true, None, None).unwrap().validate(), Err(ToolFailure::Message(m)) if m == "'TRACE' is not a method the gateway forwards"));
        assert!(matches!(Scope::of(None, None, true, Some("fetch"), None), Err(ToolFailure::Message(m)) if m == "'fetch' is not a GraphQL operation type"));
    }
}
