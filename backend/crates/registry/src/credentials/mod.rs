//! Stored secrets (`io.janus.credentials`, administrative side): the metadata half of a secret,
//! and the account-connection flow ([`authorization`]). The value itself only ever travels from a
//! request straight to OpenBao, and nothing here can read it back out to a caller.

pub mod authorization;
pub mod model;
pub mod provision;
pub mod request;
pub mod types;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use janus_core::prelude::*;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::support::now;
use model::{CREDENTIAL_COLUMNS, Credential, CredentialResponse, PROVIDER_COLUMNS, ProviderContract};
use request::CredentialRequest;
use types::AuthType;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/credentials", get(list_route).post(create))
        .route("/api/admin/credentials/{id}", get(get_route).put(update).delete(delete))
        .merge(provision::routes())
        .merge(authorization::routes())
}

async fn list_route(State(state): State<AppState>, user: ConsoleUser) -> ApiResult<ApiJson<Vec<CredentialResponse>>> {
    Ok(ApiJson(list(&state, &user).await?))
}

/// `CredentialService.list`: the caller's own credentials, metadata only.
pub async fn list(state: &AppState, user: &ConsoleUser) -> ApiResult<Vec<CredentialResponse>> {
    let rows: Vec<Credential> = sqlx::query_as(&format!(
        "SELECT {CREDENTIAL_COLUMNS} FROM credentials c JOIN providers p ON p.id = c.provider_id \
         WHERE c.owner_id = $1 ORDER BY c.name"
    ))
    .bind(user.owner_filter())
    .fetch_all(&state.db)
    .await?;
    Ok(rows.iter().map(Credential::response).collect())
}

async fn get_route(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<ApiJson<CredentialResponse>> {
    Ok(ApiJson(find_owned(&state, &user, id).await?))
}

/// One of the caller's own credentials, metadata only.
pub async fn find_owned(state: &AppState, user: &ConsoleUser, id: Uuid) -> ApiResult<CredentialResponse> {
    let mut conn = state.db.acquire().await?;
    Ok(require(&mut conn, id, user.owner_filter()).await?.response())
}

async fn create(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiJson(request): ApiJson<CredentialRequest>,
) -> ApiResult<ApiJson<CredentialResponse>> {
    let request = request.validated()?;
    let mut tx = state.db.begin().await?;
    let provider = provider(&mut tx, request.provider_id.unwrap_or_default()).await?;
    let active: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM credentials WHERE provider_id = $1 AND owner_id = $2)")
            .bind(provider.id)
            .bind(user.owner_filter())
            .fetch_one(&mut *tx)
            .await?;
    if active {
        return Err(ApiError::bad_request("This API is already active on your account"));
    }
    validate_secret(&provider, &request)?;
    if !request.carries_secret() && !provider.auth_type.anonymous() {
        return Err(ApiError::bad_request("Credentials are required to activate this API"));
    }
    let strategy = provider.strategy().map_err(ApiError::bad_request)?;
    let mut credential =
        Credential::new(user.owner_filter(), &provider, &provider.slug, strategy, request.expires_at, request.enabled);
    credential.apply_connection(&provider.connection());
    // An anonymous destination reserves its path and stores nothing at it.
    if request.carries_secret() {
        state.openbao.write(&credential.secret_path, request.secret.as_deref().unwrap_or_default()).await?;
    }
    store_connection_secret(&state, &mut credential, &request).await?;
    insert(&mut tx, &credential).await?;
    state
        .audit
        .record_admin(Some(&user), AuditAction::CredentialCreated, Some(provider.id), Some(&credential.id.to_string()))
        .await?;
    tx.commit().await?;
    Ok(ApiJson(credential.response()))
}

async fn update(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<CredentialRequest>,
) -> ApiResult<ApiJson<CredentialResponse>> {
    let request = request.validated()?;
    let mut tx = state.db.begin().await?;
    let mut credential = require(&mut tx, id, user.owner_filter()).await?;
    if Some(credential.provider_id) != request.provider_id {
        return Err(ApiError::bad_request("Credential provider cannot be changed; create a separate credential"));
    }
    let provider = provider(&mut tx, credential.provider_id).await?;
    validate_secret(&provider, &request)?;
    if credential.requires_reprovision && !request.carries_secret() {
        return Err(ApiError::bad_request("New credentials are required because the API authentication changed"));
    }
    let strategy = provider.strategy().map_err(ApiError::bad_request)?;
    credential.describe(&provider.slug, strategy, request.expires_at, request.enabled);
    credential.apply_connection(&provider.connection());
    let answered = credential.awaiting_provision && request.carries_secret();
    if request.carries_secret() {
        state.openbao.write(&credential.secret_path, request.secret.as_deref().unwrap_or_default()).await?;
        credential.requires_reprovision = false;
        // The edit form is a way of answering a request as well as the page made for it.
        credential.provided();
    }
    store_connection_secret(&state, &mut credential, &request).await?;
    credential.updated_at = now();
    save(&mut tx, &credential).await?;
    if answered {
        state
            .audit
            .record_admin(
                Some(&user),
                AuditAction::CredentialProvided,
                Some(credential.provider_id),
                Some(&credential.id.to_string()),
            )
            .await?;
    }
    state
        .audit
        .record_admin(
            Some(&user),
            AuditAction::CredentialUpdated,
            Some(credential.provider_id),
            Some(&credential.id.to_string()),
        )
        .await?;
    tx.commit().await?;
    // Stored responses are addressed by credential, and a rotated secret can mean a different
    // identity upstream: nothing fetched with the old one may be served after it.
    changed(&state, &credential);
    Ok(ApiJson(credential.response()))
}

async fn delete(State(state): State<AppState>, user: ConsoleUser, ApiPath(id): ApiPath<Uuid>) -> ApiResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    let credential = require(&mut tx, id, user.owner_filter()).await?;
    let grants: Vec<(Uuid, Uuid, Uuid)> =
        sqlx::query_as("DELETE FROM grants WHERE credential_id = $1 RETURNING id, application_id, provider_id")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    sqlx::query("DELETE FROM credentials WHERE id = $1").bind(id).execute(&mut *tx).await?;
    // Anonymous credentials too: an open API's connection keeps its client and refresh token there.
    let pending = state
        .secret_deletions
        .enqueue(&mut tx, &janus_core::openbao::credential_secret_paths(&credential.secret_path))
        .await?;
    state
        .audit
        .record_admin(Some(&user), AuditAction::CredentialDeleted, Some(credential.provider_id), Some(&id.to_string()))
        .await?;
    tx.commit().await?;
    state.secret_deletions.destroy_after_commit(pending);
    for (grant_id, application_id, provider_id) in grants {
        state.events.publish(RegistryEvent::GrantChanged { grant_id, application_id, provider_id });
    }
    changed(&state, &credential);
    Ok(StatusCode::OK)
}

/// `traffic.forgetCredential`: held tokens, stored responses and what was learned about which
/// endpoints answer to whom.
pub(crate) fn changed(state: &AppState, credential: &Credential) {
    state.events.publish(RegistryEvent::CredentialChanged {
        credential_id: credential.id,
        provider_id: Some(credential.provider_id),
    });
}

/// The shape of the value itself, against the strategy the destination was registered with.
pub(crate) fn validate_secret(provider: &ProviderContract, request: &CredentialRequest) -> ApiResult<()> {
    if !request.carries_secret() {
        return Ok(());
    }
    match provider.auth_type {
        AuthType::None => Err(ApiError::bad_request("This API does not accept credentials")),
        AuthType::Basic | AuthType::Oauth2ClientCredentials
            if !request.secret.as_deref().unwrap_or_default().contains(':') =>
        {
            Err(ApiError::bad_request("Credentials must be supplied as identifier:secret"))
        }
        _ => Ok(()),
    }
}

/// Writes the OAuth client an account connection exchanges with, when it needs one of its own.
pub(crate) async fn store_connection_secret(
    state: &AppState,
    credential: &mut Credential,
    request: &CredentialRequest,
) -> ApiResult<()> {
    if !request.carries_connection_secret() {
        return Ok(());
    }
    if !credential.offers_connection() {
        return Err(ApiError::bad_request("This API does not offer an account connection"));
    }
    if credential.connection_shares_application_secret() {
        return Err(ApiError::bad_request("This API's account connection uses the credentials already stored for it"));
    }
    state
        .openbao
        .write(&credential.connection_secret_path(), request.connection_secret.as_deref().unwrap_or_default())
        .await?;
    credential.connection_provisioned = true;
    Ok(())
}

pub(crate) async fn provider(conn: &mut PgConnection, id: Uuid) -> ApiResult<ProviderContract> {
    sqlx::query_as(&format!("SELECT {PROVIDER_COLUMNS} FROM providers WHERE id = $1"))
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| ApiError::not_found("Provider not found"))
}

/// Scoped through the owner: somebody else's secret answers "not found" rather than "not
/// allowed", so an identifier cannot be confirmed by probing.
pub(crate) async fn require(conn: &mut PgConnection, id: Uuid, owner: Uuid) -> ApiResult<Credential> {
    sqlx::query_as(&format!(
        "SELECT {CREDENTIAL_COLUMNS} FROM credentials c JOIN providers p ON p.id = c.provider_id \
         WHERE c.id = $1 AND c.owner_id = $2"
    ))
    .bind(id)
    .bind(owner)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| ApiError::not_found("Credential not found"))
}

/// [`require`], with the credential's row locked until the transaction ends: what a change decided
/// on its status needs, so the request sweep (which skips locked rows) cannot remove it meanwhile.
pub(crate) async fn require_locked(conn: &mut PgConnection, id: Uuid, owner: Uuid) -> ApiResult<Credential> {
    sqlx::query_as(&format!(
        "SELECT {CREDENTIAL_COLUMNS} FROM credentials c JOIN providers p ON p.id = c.provider_id \
         WHERE c.id = $1 AND c.owner_id = $2 FOR UPDATE OF c"
    ))
    .bind(id)
    .bind(owner)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| ApiError::not_found("Credential not found"))
}

/// Unscoped: the callback has no signed-in person, and is trusted on the state it quotes.
pub(crate) async fn find(conn: &mut PgConnection, id: Uuid) -> ApiResult<Credential> {
    sqlx::query_as(&format!(
        "SELECT {CREDENTIAL_COLUMNS} FROM credentials c JOIN providers p ON p.id = c.provider_id WHERE c.id = $1"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| ApiError::not_found("Credential not found"))
}

const WRITABLE: &str = "owner_id, name, provider_id, auth_type, header_name, query_parameter, token_url, token_scopes, \
     token_client_auth, client_id_header, connection_authorization_url, connection_token_url, connection_scopes, \
     connection_client_auth, connection_provisioned, signature_algorithm, signature_template, signature_encoding, \
     signature_header, signature_parameter, timestamp_header, timestamp_parameter, authorized_at, authorized_subject, \
     secret_path, enabled, requires_reprovision, expires_at, expiry_stage_notified, created_at, updated_at, \
     awaiting_provision, requested_at, request_expires_at, requested_by";

type PgQuery<'q> = sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>;

fn bind_all<'q>(query: PgQuery<'q>, c: &'q Credential) -> PgQuery<'q> {
    query
        .bind(c.id)
        .bind(c.owner_id)
        .bind(&c.name)
        .bind(c.provider_id)
        .bind(c.auth_type)
        .bind(&c.header_name)
        .bind(&c.query_parameter)
        .bind(&c.token_url)
        .bind(&c.token_scopes)
        .bind(c.token_client_auth)
        .bind(&c.client_id_header)
        .bind(&c.connection_authorization_url)
        .bind(&c.connection_token_url)
        .bind(&c.connection_scopes)
        .bind(c.connection_client_auth)
        .bind(c.connection_provisioned)
        .bind(c.signature_algorithm)
        .bind(&c.signature_template)
        .bind(c.signature_encoding)
        .bind(&c.signature_header)
        .bind(&c.signature_parameter)
        .bind(&c.timestamp_header)
        .bind(&c.timestamp_parameter)
        .bind(c.authorized_at)
        .bind(&c.authorized_subject)
        .bind(&c.secret_path)
        .bind(c.enabled)
        .bind(c.requires_reprovision)
        .bind(c.expires_at)
        .bind(c.expiry_stage_notified)
        .bind(c.created_at)
        .bind(c.updated_at)
        .bind(c.awaiting_provision)
        .bind(c.requested_at)
        .bind(c.request_expires_at)
        .bind(&c.requested_by)
}

pub(crate) async fn insert(conn: &mut PgConnection, credential: &Credential) -> Result<(), sqlx::Error> {
    let count = WRITABLE.split(',').count() + 1;
    let values = (1..=count).map(|i| format!("${i}")).collect::<Vec<_>>().join(", ");
    let sql = format!("INSERT INTO credentials (id, {WRITABLE}) VALUES ({values})");
    bind_all(sqlx::query(&sql), credential).execute(conn).await?;
    Ok(())
}

/// Writes every column back, as a flush of the entity would.
/// Writes the record back: how many rows that touched, which is none when it was removed meanwhile.
pub(crate) async fn save(conn: &mut PgConnection, credential: &Credential) -> Result<u64, sqlx::Error> {
    let assignments = WRITABLE
        .split(',')
        .map(str::trim)
        .enumerate()
        .map(|(i, column)| format!("{column} = ${}", i + 2))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("UPDATE credentials SET {assignments} WHERE id = $1");
    Ok(bind_all(sqlx::query(&sql), credential).execute(conn).await?.rows_affected())
}
