//! `ProviderService`: the destinations Janus is allowed to forward to.
//!
//! Any write here tells the gateway (through [`RegistryEvent`]) to drop what it holds for that
//! destination: the address, the reuse policy and the allowance can all have changed, and nothing
//! kept under the old policy may answer under the new one.

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use janus_core::prelude::*;
use janus_core::provider_cache::ProviderCachePurger;

use crate::Providers;
use crate::credentials;
use crate::destinations::DestinationValidator;
use crate::model::*;
use crate::ping::ProviderPing;

const NOT_FOUND: &str = "Provider not found";
const SLUG_TAKEN: &str = "An API with that slug already exists";
/// `AccessDeniedException`'s message in `ProviderService.requireAdministrator`.
pub const ADMINISTRATORS_ONLY: &str = "Only administrators manage APIs";

/// Instants as PostgreSQL keeps them, so a create answers what a later read returns.
fn now() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

async fn find(db: impl sqlx::PgExecutor<'_>, id: Uuid, lock: bool) -> Result<Option<ProviderRow>, sqlx::Error> {
    let lock = if lock { " FOR UPDATE" } else { "" };
    sqlx::query_as(&format!("SELECT {PROVIDER_COLUMNS} FROM providers WHERE id = $1{lock}"))
        .bind(id)
        .fetch_optional(db)
        .await
}

async fn require(db: impl sqlx::PgExecutor<'_>, id: Uuid) -> ApiResult<ProviderRow> {
    // Not found rather than not allowed: a 403 would confirm that the identifier exists.
    find(db, id, false).await?.ok_or_else(|| ApiError::not_found(NOT_FOUND))
}

/// `ProviderService.requireAdministrator`: an ordinary account reads the catalogue and never
/// changes it. Answered over HTTP as the generic 403; the reason is kept for the MCP tools, which
/// quote it ("Not permitted for this account: Only administrators manage APIs").
fn require_administrator(user: &ConsoleUser) -> ApiResult<()> {
    if user.administers() {
        Ok(())
    } else {
        Err(ApiError::forbidden().with_cause(anyhow::anyhow!(ADMINISTRATORS_ONLY)))
    }
}

async fn slug_exists(db: impl sqlx::PgExecutor<'_>, slug: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM providers WHERE slug = $1)").bind(slug).fetch_one(db).await
}

pub async fn catalog(
    state: &AppState,
    user: &ConsoleUser,
    query: &str,
    page: i32,
    size: i32,
) -> ApiResult<ProviderPage> {
    let size = size.clamp(1, 100);
    let page = page.max(0);
    let query = java_trim(query);
    let filter = "lower(name) LIKE lower('%' || $1 || '%') OR lower(slug) LIKE lower('%' || $1 || '%')";
    let rows: Vec<ProviderRow> = sqlx::query_as(&format!(
        "SELECT {PROVIDER_COLUMNS} FROM providers WHERE {filter} ORDER BY name, id LIMIT $2 OFFSET $3"
    ))
    .bind(query)
    .bind(i64::from(size))
    .bind(i64::from(page) * i64::from(size))
    .fetch_all(&state.db)
    .await?;
    let total: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM providers WHERE {filter}"))
        .bind(query)
        .fetch_one(&state.db)
        .await?;
    let ids: Vec<Uuid> = rows.iter().map(|p| p.id).collect();
    let active: Vec<Uuid> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar("SELECT provider_id FROM credentials WHERE owner_id = $1 AND provider_id = ANY($2)")
            .bind(user.owner_filter())
            .bind(&ids)
            .fetch_all(&state.db)
            .await?
    };
    let content = rows.iter().map(|p| ProviderResponse::of(p, active.contains(&p.id))).collect();
    let total_pages = i32::try_from((total + i64::from(size) - 1) / i64::from(size)).unwrap_or(i32::MAX);
    Ok(ProviderPage { content, page, size, total_elements: total, total_pages })
}

/// One catalogue entry, by identifier. Readable by everyone, like the catalogue it belongs to.
pub async fn get(state: &AppState, id: Uuid) -> ApiResult<ProviderResponse> {
    Ok(ProviderResponse::of(&require(&state.db, id).await?, false))
}

/// One catalogue entry, by slug.
pub async fn get_by_slug(state: &AppState, slug: &str) -> ApiResult<ProviderResponse> {
    let row: ProviderRow = sqlx::query_as(&format!("SELECT {PROVIDER_COLUMNS} FROM providers WHERE slug = $1"))
        .bind(slug)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
    Ok(ProviderResponse::of(&row, false))
}

pub fn capabilities(module: &Providers) -> ProviderCapabilities {
    ProviderCapabilities { private_destinations: module.destinations.offers_private_destinations() }
}

/// Validated and normalised: the stored form is what the gateway builds every target URI on.
async fn destination(v: &DestinationValidator, request: &ProviderRequest) -> ApiResult<String> {
    let url = v.validate(request.base_url.as_deref().unwrap_or_default(), request.private_destination()).await?.text;
    Ok(url.strip_suffix('/').map(str::to_string).unwrap_or(url))
}

async fn checked_auth(v: &DestinationValidator, request: &ProviderRequest) -> ApiResult<Auth> {
    let mut auth = request.auth().map_err(ApiError::bad_request)?;
    match auth.auth_type {
        AuthType::ApiKeyHeader => {
            if !auth.header_name.as_deref().is_some_and(|h| HEADER_NAME.is_match(h)) {
                return Err(ApiError::bad_request("A valid header name is required for a header API key"));
            }
        }
        AuthType::ApiKeyQuery => {
            if !auth.query_parameter.as_deref().is_some_and(|p| PARAMETER_NAME.is_match(p)) {
                return Err(ApiError::bad_request("A valid query parameter name is required"));
            }
        }
        AuthType::Oauth2ClientCredentials => {
            if !has_text(auth.token_url.as_deref()) {
                return Err(ApiError::bad_request("A token endpoint is required"));
            }
            // Checked like any other header name, because that is what it becomes.
            if has_text(auth.client_id_header.as_deref())
                && !auth.client_id_header.as_deref().is_some_and(|h| HEADER_NAME.is_match(h))
            {
                return Err(ApiError::bad_request("A valid header name is required for the client id"));
            }
            let token_url = v.validate(auth.token_url.as_deref().unwrap_or_default(), false).await?.text;
            auth =
                Auth { header_name: None, query_parameter: None, token_url: Some(token_url), signature: None, ..auth };
        }
        AuthType::HmacSignature => {
            if auth.header_name.as_deref().is_some_and(|h| !HEADER_NAME.is_match(h)) {
                return Err(ApiError::bad_request("A valid header name is required for the key"));
            }
            let Some(signature) = auth.signature.as_ref().filter(|s| s.template.is_some()) else {
                return Err(ApiError::bad_request("A signing recipe is required"));
            };
            signature.validate().map_err(ApiError::bad_request)?;
        }
        AuthType::None | AuthType::Bearer | AuthType::Basic => {}
    }
    Ok(auth)
}

/// Half a connection is refused rather than quietly dropped.
async fn checked_connection(v: &DestinationValidator, request: &ProviderRequest) -> ApiResult<Connection> {
    let connection = request.connection();
    let authorization = has_text(connection.authorization_url.as_deref());
    let token = has_text(connection.token_url.as_deref());
    if !authorization && !token {
        return Ok(Connection::default());
    }
    if !authorization {
        return Err(ApiError::bad_request(
            "An authorisation page is required, where the account holder agrees \u{2014} such as https://accounts.spotify.com/authorize",
        ));
    }
    if !token {
        return Err(ApiError::bad_request("A token endpoint is required for an account connection"));
    }
    Ok(Connection {
        authorization_url: Some(
            v.validate(connection.authorization_url.as_deref().unwrap_or_default(), false).await?.text,
        ),
        token_url: Some(v.validate(connection.token_url.as_deref().unwrap_or_default(), false).await?.text),
        scopes: connection.scopes,
        client_auth: connection.client_auth,
    })
}

fn graphql(request: &ProviderRequest) -> ApiResult<Option<String>> {
    normalise_graphql_path(request.graphql_path.as_deref()).map_err(ApiError::bad_request)
}

pub async fn create(state: &AppState, user: &ConsoleUser, request: ProviderRequest) -> ApiResult<ProviderResponse> {
    let request = request.normalised();
    request.validate()?;
    require_administrator(user)?;
    let module = state.ext::<Providers>();
    let v = &module.destinations;
    let slug = request.slug.clone().unwrap_or_default();
    if slug_exists(&state.db, &slug).await? {
        return Err(ApiError::bad_request(SLUG_TAKEN));
    }
    // The order the Java constructor evaluated its arguments in, so the first refusal is the same.
    let base_url = destination(v, &request).await?;
    let traffic = request.traffic_policy().map_err(ApiError::bad_request)?;
    let auth = checked_auth(v, &request).await?;
    let connection = checked_connection(v, &request).await?;
    let mut row = ProviderRow::blank(now());
    row.describe(
        request.name.as_deref().unwrap_or_default(),
        &slug,
        base_url,
        request.enabled,
        request.private_destination(),
    );
    row.apply_traffic_policy(traffic);
    row.apply_auth(&auth);
    row.apply_connection(&connection);
    row.apply_normalization(request.normalize_json.unwrap_or(false), request.json_array_paths.as_deref());
    let graphql_path = graphql(&request)?;
    row.apply_graphql(graphql_path, request.graphql_max_depth.unwrap_or(0), request.graphql_max_aliases.unwrap_or(0));

    insert(&state.db, &row).await?;
    state.events.publish(RegistryEvent::ProviderChanged { provider_id: row.id });
    state.audit.record_admin(Some(user), AuditAction::ProviderCreated, Some(row.id), Some(&row.slug)).await?;
    Ok(ProviderResponse::of(&row, false))
}

/// Why a checked change was not made.
#[derive(Debug)]
pub enum Checked<E> {
    /// The caller's check refused it; nothing was written.
    Refused(E),
    Failed(ApiError),
}

impl<E> From<ApiError> for Checked<E> {
    fn from(err: ApiError) -> Self {
        Self::Failed(err)
    }
}

pub async fn update(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: ProviderRequest,
) -> ApiResult<ProviderResponse> {
    update_inner(state, user, id, request, |_, _, _| true).await
}

/// [`update`], for a caller allowed less than the console: `check` is shown the API as stored and
/// as it would be stored, and whether any credential is held for it, all read under the locks the
/// update itself takes. A change it refuses is not written, so nothing can slip in between the
/// check and the write (a credential stored meanwhile waits on the same lock).
pub async fn update_checked<E>(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: ProviderRequest,
    check: impl FnOnce(&ProviderResponse, &ProviderResponse, bool) -> Result<(), E> + Send,
) -> Result<ProviderResponse, Checked<E>>
where
    E: Send,
{
    let mut refused = None;
    let result = update_inner(state, user, id, request, |before, after, held| match check(before, after, held) {
        Ok(()) => true,
        Err(e) => {
            refused = Some(e);
            false
        }
    })
    .await;
    match (result, refused) {
        (_, Some(e)) => Err(Checked::Refused(e)),
        (result, None) => result.map_err(Checked::Failed),
    }
}

async fn update_inner(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: ProviderRequest,
    check: impl FnOnce(&ProviderResponse, &ProviderResponse, bool) -> bool + Send,
) -> ApiResult<ProviderResponse> {
    let request = request.normalised();
    request.validate()?;
    require_administrator(user)?;
    let module = state.ext::<Providers>();
    let v = &module.destinations;
    let current = require(&state.db, id).await?;
    let slug = request.slug.clone().unwrap_or_default();
    if current.slug != slug && slug_exists(&state.db, &slug).await? {
        return Err(ApiError::bad_request(SLUG_TAKEN));
    }
    // Everything that may resolve a name is decided before a row is locked.
    let base_url = destination(v, &request).await?;
    let traffic = request.traffic_policy().map_err(ApiError::bad_request)?;
    let graphql_path = graphql(&request)?;
    let auth = checked_auth(v, &request).await?;
    let connection = checked_connection(v, &request).await?;

    let mut tx = state.db.begin().await?;
    let Some(previous) = find(&mut *tx, id, true).await? else {
        return Err(ApiError::not_found(NOT_FOUND));
    };
    let previous_auth = previous.auth_type;
    let previous_connection = previous.connection();
    let mut provider = previous.clone();
    provider.describe(
        request.name.as_deref().unwrap_or_default(),
        &slug,
        base_url,
        request.enabled,
        request.private_destination(),
    );
    provider.apply_traffic_policy(traffic);
    provider.apply_normalization(request.normalize_json.unwrap_or(false), request.json_array_paths.as_deref());
    provider.apply_graphql(
        graphql_path,
        request.graphql_max_depth.unwrap_or(0),
        request.graphql_max_aliases.unwrap_or(0),
    );
    provider.apply_auth(&auth);
    provider.apply_connection(&connection);
    let held = credentials::for_provider(&mut tx, id).await?;
    if !check(&ProviderResponse::of(&previous, false), &ProviderResponse::of(&provider, false), !held.is_empty()) {
        return Err(ApiError::forbidden());
    }
    if provider != previous {
        provider.updated_at = now();
        save(&mut tx, &provider).await?;
    }

    let mut orphaned = Vec::new();
    // An anonymous destination that still offers a connection keeps its stored value: that is the
    // very path the connection's OAuth client uses.
    if !previous_auth.anonymous() && provider.auth_type.anonymous() && !provider.offers_connection() {
        orphaned.extend(held.iter().map(|c| c.secret_path.clone()));
    }
    // A connection withdrawn leaves its own client secret behind when it had one of its own.
    if previous_connection.offered() && !provider.offers_connection() {
        orphaned.extend(
            held.iter().filter(|c| !c.connection_shares_application_secret()).map(|c| c.connection_secret_path()),
        );
        // And the account it connected: nothing will refresh with that token again.
        orphaned.extend(held.iter().map(|c| format!("{}/refresh", c.secret_path)));
    }
    let mut changed = Vec::new();
    for credential in &held {
        let mut adopted = credential.clone();
        adopted.adopt_provider_strategy(previous_auth, &previous_connection, &provider);
        if adopted != *credential {
            credentials::save(&mut tx, &adopted).await?;
            changed.push(adopted.id);
        }
    }
    let pending = state.secret_deletions.enqueue(&mut tx, &orphaned).await?;
    tx.commit().await?;
    state.secret_deletions.destroy_after_commit(pending);

    state.events.publish(RegistryEvent::ProviderChanged { provider_id: id });
    for credential_id in changed {
        state.events.publish(RegistryEvent::CredentialChanged { credential_id, provider_id: Some(id) });
    }
    state.audit.record_admin(Some(user), AuditAction::ProviderUpdated, Some(id), Some(&provider.slug)).await?;
    Ok(ProviderResponse::of(&provider, false))
}

/// Removes the aggregate an operator sees as one API: its grants, its credentials (queuing every
/// stored value for destruction in the same transaction), then the provider.
pub async fn delete(state: &AppState, user: &ConsoleUser, id: Uuid) -> ApiResult<()> {
    delete_inner(state, user, id, |_| true).await
}

/// [`delete`], for a caller allowed less than the console: `check` is told, under the provider's
/// lock, whether any credential is held for it, and what it refuses is not deleted.
pub async fn delete_checked<E>(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    check: impl FnOnce(bool) -> Result<(), E> + Send,
) -> Result<(), Checked<E>>
where
    E: Send,
{
    let mut refused = None;
    let result = delete_inner(state, user, id, |held| match check(held) {
        Ok(()) => true,
        Err(e) => {
            refused = Some(e);
            false
        }
    })
    .await;
    match (result, refused) {
        (_, Some(e)) => Err(Checked::Refused(e)),
        (result, None) => result.map_err(Checked::Failed),
    }
}

async fn delete_inner(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    check: impl FnOnce(bool) -> bool + Send,
) -> ApiResult<()> {
    require_administrator(user)?;
    let mut tx = state.db.begin().await?;
    let Some(provider) = find(&mut *tx, id, true).await? else {
        return Err(ApiError::not_found(NOT_FOUND));
    };
    // The provider's lock holds back a credential being stored for it, so this answer stands
    // until the deletion commits.
    let held: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM credentials WHERE provider_id = $1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if !check(held) {
        return Err(ApiError::forbidden());
    }
    let grants: Vec<(Uuid, Uuid)> =
        sqlx::query_as("DELETE FROM grants WHERE provider_id = $1 RETURNING id, application_id")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    let held: Vec<(Uuid, AuthType, String)> =
        sqlx::query_as("DELETE FROM credentials WHERE provider_id = $1 RETURNING id, auth_type, secret_path")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    sqlx::query("DELETE FROM providers WHERE id = $1").bind(id).execute(&mut *tx).await?;
    // Every path, anonymous strategies included: an open API may still have held a connection's
    // client secret and the account's refresh token.
    let stored: Vec<String> =
        held.iter().flat_map(|(_, _, path)| janus_core::openbao::credential_secret_paths(path)).collect();
    let pending = state.secret_deletions.enqueue(&mut tx, &stored).await?;
    tx.commit().await?;
    state.secret_deletions.destroy_after_commit(pending);

    for (grant_id, application_id) in grants {
        state.events.publish(RegistryEvent::GrantChanged { grant_id, application_id, provider_id: id });
    }
    for (credential_id, _, _) in held {
        state.events.publish(RegistryEvent::CredentialChanged { credential_id, provider_id: Some(id) });
    }
    state.events.publish(RegistryEvent::ProviderChanged { provider_id: id });
    state.audit.record_admin(Some(user), AuditAction::ProviderDeleted, Some(id), Some(&provider.slug)).await?;
    Ok(())
}

/// Drops every response Janus is holding for this destination, without changing its policy.
pub async fn purge_cache(state: &AppState, user: &ConsoleUser, id: Uuid) -> ApiResult<usize> {
    require_administrator(user)?;
    let provider = require(&state.db, id).await?;
    let dropped = state.extensions.get::<ProviderCachePurger>().map_or(0, |p| p.purge(id));
    state.events.publish(RegistryEvent::ProviderCachePurged { provider_id: id });
    let detail = format!("{} ({dropped} entries)", provider.slug);
    state.audit.record_admin(Some(user), AuditAction::ProviderCachePurged, Some(id), Some(&detail)).await?;
    Ok(dropped)
}

/// Whether this destination is answering, right now. No transaction or connection is held while
/// waiting on somebody else's network.
pub async fn ping(state: &AppState, user: &ConsoleUser, id: Uuid) -> ApiResult<ProviderPing> {
    require_administrator(user)?;
    let provider = require(&state.db, id).await?;
    let module = state.ext::<Providers>();
    Ok(module.ping.reach(&provider.base_url, provider.allow_private_destination).await)
}

const WRITE_COLUMNS: &str = "name = $2, slug = $3, base_url = $4, enabled = $5, allow_private_destination = $6, \
    cache_enabled = $7, cache_ttl_seconds = $8, normalize_json = $9, json_array_paths = $10, graphql_path = $11, \
    graphql_max_depth = $12, graphql_max_aliases = $13, rate_limit_per_minute = $14, rate_limit_burst = $15, \
    auth_type = $16, header_name = $17, query_parameter = $18, token_url = $19, token_scopes = $20, \
    token_client_auth = $21, client_id_header = $22, connection_authorization_url = $23, \
    connection_token_url = $24, connection_scopes = $25, connection_client_auth = $26, \
    signature_algorithm = $27, signature_template = $28, signature_encoding = $29, signature_header = $30, \
    signature_parameter = $31, timestamp_header = $32, timestamp_parameter = $33, created_at = $34, \
    updated_at = $35";

fn bind_row<'q>(
    query: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    p: &'q ProviderRow,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    query
        .bind(p.id)
        .bind(&p.name)
        .bind(&p.slug)
        .bind(&p.base_url)
        .bind(p.enabled)
        .bind(p.allow_private_destination)
        .bind(p.cache_enabled)
        .bind(p.cache_ttl_seconds)
        .bind(p.normalize_json)
        .bind(&p.json_array_paths)
        .bind(&p.graphql_path)
        .bind(p.graphql_max_depth)
        .bind(p.graphql_max_aliases)
        .bind(p.rate_limit_per_minute)
        .bind(p.rate_limit_burst)
        .bind(p.auth_type)
        .bind(&p.header_name)
        .bind(&p.query_parameter)
        .bind(&p.token_url)
        .bind(&p.token_scopes)
        .bind(p.token_client_auth)
        .bind(&p.client_id_header)
        .bind(&p.connection_authorization_url)
        .bind(&p.connection_token_url)
        .bind(&p.connection_scopes)
        .bind(p.connection_client_auth)
        .bind(p.signature_algorithm)
        .bind(&p.signature_template)
        .bind(p.signature_encoding)
        .bind(&p.signature_header)
        .bind(&p.signature_parameter)
        .bind(&p.timestamp_header)
        .bind(&p.timestamp_parameter)
        .bind(p.created_at)
        .bind(p.updated_at)
}

async fn insert(db: impl sqlx::PgExecutor<'_>, p: &ProviderRow) -> Result<(), sqlx::Error> {
    let placeholders: Vec<String> = (1..=35).map(|i| format!("${i}")).collect();
    let sql = format!("INSERT INTO providers ({PROVIDER_COLUMNS}) VALUES ({})", placeholders.join(", "));
    bind_row(sqlx::query(&sql), p).execute(db).await?;
    Ok(())
}

async fn save(tx: &mut PgConnection, p: &ProviderRow) -> Result<(), sqlx::Error> {
    let sql = format!("UPDATE providers SET {WRITE_COLUMNS} WHERE id = $1");
    bind_row(sqlx::query(&sql), p).execute(tx).await?;
    Ok(())
}
