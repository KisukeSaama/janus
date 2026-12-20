//! Credentials that exist before their value does.
//!
//! An assistant connected over MCP may set up everything around a secret but never the secret
//! itself: it would have to read it to type it, and anything that enters its context can leave
//! again. So it *requests* the credential ([`request`]): the record is created with the API's
//! strategy and no value, and the owner provides the value in the console ([`provide`], behind the
//! console's session) or connects their account at the provider (the existing authorisation flow,
//! which answers the request when consent comes back).
//!
//! Until then the record is marked `awaiting_provision`, which the gateway reads before OpenBao and
//! refuses with `credential_not_provided`. A request nobody answers lapses after
//! `JANUS_CREDENTIAL_REQUEST_TTL` and is swept ([`sweep_expired`]), and its owner is told: an
//! assistant's half-finished setup should not linger as a record that looks like it might work.

use axum::Router;
use axum::extract::State;
use axum::routing::post;
use chrono::{DateTime, Utc};
use janus_core::alerts::{self, Alert, AlertKind};
use janus_core::prelude::*;
use serde::Deserialize;
use uuid::Uuid;

use super::model::{Credential, CredentialResponse, CredentialStatus};
use super::request::CredentialRequest;
use crate::support::{no_control, now};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/admin/credentials/{id}/secret", post(provide_route))
}

/// What an assistant may say about a credential it asks for: everything but the value.
#[derive(Debug, Clone, Default)]
pub struct CredentialAsk {
    pub provider_id: Uuid,
    /// Defaults to the API's slug, as the console names a credential it activates.
    pub name: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub enabled: bool,
}

/// Creates the credential without its value, waiting for the owner. An open API with no account
/// connection needs nothing, so it is created ready.
pub async fn request(state: &AppState, user: &ConsoleUser, ask: CredentialAsk) -> ApiResult<CredentialResponse> {
    let name = ask.name.map(|n| crate::grants::scope::java_trim(&n).to_string()).filter(|n| !n.is_empty());
    let mut v = Validator::new();
    v.size("name", name.as_deref(), 0, 120);
    no_control(&mut v, "name", name.as_deref());
    v.finish()?;

    // A request of the same API that lapsed is swept now rather than at the next sweep, so asking
    // again after "expired" works at once instead of being refused as already active.
    let lapsed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM credentials WHERE provider_id = $1 AND owner_id = $2 AND awaiting_provision \
         AND request_expires_at <= $3)",
    )
    .bind(ask.provider_id)
    .bind(user.owner_filter())
    .bind(Utc::now())
    .fetch_one(&state.db)
    .await?;
    if lapsed {
        sweep_expired(state).await?;
    }

    let mut tx = state.db.begin().await?;
    let provider = super::provider(&mut tx, ask.provider_id).await?;
    let active: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM credentials WHERE provider_id = $1 AND owner_id = $2)")
            .bind(provider.id)
            .bind(user.owner_filter())
            .fetch_one(&mut *tx)
            .await?;
    if active {
        return Err(ApiError::bad_request("This API is already active on your account"));
    }
    let strategy = provider.strategy().map_err(ApiError::bad_request)?;
    let name = name.unwrap_or_else(|| provider.slug.clone());
    let mut credential = Credential::new(user.owner_filter(), &provider, &name, strategy, ask.expires_at, ask.enabled);
    credential.apply_connection(&provider.connection());
    let at = now();
    credential.requested_at = Some(at);
    credential.requested_by = user.assistant.as_ref().map(|a| a.client_name.clone());
    if credential.needs_provision() {
        credential.awaiting_provision = true;
        credential.request_expires_at = Some(
            at + chrono::Duration::from_std(state.config.onboarding.credential_request_ttl)
                .unwrap_or(chrono::Duration::days(7)),
        );
    }
    // Two requests at once both find nothing above; the unique (owner, provider) decides, and the
    // second is told what it would have been told a moment later.
    if let Err(err) = super::insert(&mut tx, &credential).await {
        if janus_core::error::constraint_violation(&err).and_then(|(_, c)| c).as_deref()
            == Some("uq_credential_owner_provider")
        {
            return Err(ApiError::bad_request("This API is already active on your account"));
        }
        return Err(err.into());
    }
    state
        .audit
        .record_admin(Some(user), AuditAction::CredentialRequested, Some(provider.id), Some(&credential.id.to_string()))
        .await?;
    tx.commit().await?;
    Ok(credential.response())
}

/// The value, as the console's entry page sends it. Same format as the create form takes.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvidedSecret {
    pub secret: Option<String>,
    /// The OAuth client an account connection beside the key exchanges with, when it has its own.
    pub connection_secret: Option<String>,
}

async fn provide_route(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(body): ApiJson<ProvidedSecret>,
) -> ApiResult<ApiJson<CredentialResponse>> {
    Ok(ApiJson(provide(&state, &user, id, body).await?))
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::validation(std::collections::BTreeMap::from([("secret".to_string(), message.into())]))
}

/// Answers a request with its value. The value goes to OpenBao and nowhere else; the answer is the
/// credential's metadata, now `ready`.
pub async fn provide(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    body: ProvidedSecret,
) -> ApiResult<CredentialResponse> {
    // Belt and braces: an assistant's bearer never reaches the admin chain, and if it ever did,
    // this is the one door a value must not come through.
    if user.assistant.is_some() {
        return Err(ApiError::forbidden());
    }
    let mut tx = state.db.begin().await?;
    // Locked, and its status read once the lock is held: a request swept in the meantime is gone by
    // then (and answered not found), and one locked here is skipped by the sweep until this ends.
    let mut credential = super::require_locked(&mut tx, id, user.owner_filter()).await?;
    if credential.status() != CredentialStatus::AwaitingSecret {
        return Err(ApiError::new(
            axum::http::StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "This credential is not waiting for a secret",
        ));
    }
    let provider = super::provider(&mut tx, credential.provider_id).await?;
    let request = CredentialRequest {
        name: Some(credential.name.clone()),
        provider_id: Some(credential.provider_id),
        auth_type: Some(provider.auth_type),
        header_name: provider.header_name.clone(),
        query_parameter: provider.query_parameter.clone(),
        token_url: provider.token_url.clone(),
        secret: body.secret,
        connection_secret: body.connection_secret,
        enabled: credential.enabled,
        ..Default::default()
    };
    let request = request.validated()?;
    if !request.carries_secret() {
        return Err(invalid("must not be blank"));
    }
    super::validate_secret(&provider, &request).map_err(|e| invalid(e.detail().unwrap_or("has an unusable value")))?;
    state.openbao.write(&credential.secret_path, request.secret.as_deref().unwrap_or_default()).await?;
    super::store_connection_secret(state, &mut credential, &request).await?;
    credential.provided();
    credential.requires_reprovision = false;
    credential.updated_at = now();
    if super::save(&mut tx, &credential).await? != 1 {
        // The row went away after the value reached OpenBao, which the lock should make impossible:
        // the value is not left behind with nothing pointing at it.
        drop(tx);
        let paths = janus_core::openbao::credential_secret_paths(&credential.secret_path);
        let mut cleanup = state.db.begin().await?;
        let pending = state.secret_deletions.enqueue(&mut cleanup, &paths).await?;
        cleanup.commit().await?;
        state.secret_deletions.destroy_after_commit(pending);
        return Err(ApiError::not_found("Credential not found"));
    }
    state
        .audit
        .record_admin(
            Some(user),
            AuditAction::CredentialProvided,
            Some(credential.provider_id),
            Some(&credential.id.to_string()),
        )
        .await?;
    tx.commit().await?;
    super::changed(state, &credential);
    Ok(credential.response())
}

/// Consent came back for a credential that was waiting for it: the request is answered.
pub(crate) async fn connected(state: &AppState, credential: &mut Credential) -> ApiResult<()> {
    if !credential.awaiting_provision {
        return Ok(());
    }
    credential.provided();
    state
        .audit
        .record_admin(
            None,
            AuditAction::CredentialProvided,
            Some(credential.provider_id),
            Some(&credential.id.to_string()),
        )
        .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Lapsed {
    id: Uuid,
    owner_id: Uuid,
    name: String,
    provider_id: Uuid,
    provider_name: String,
}

/// Removes the requests nobody answered in time, with whatever grants were already pointed at them,
/// and tells each owner. Nothing was ever written to OpenBao for them, so nothing is destroyed there.
pub async fn sweep_expired(state: &AppState) -> anyhow::Result<u64> {
    let mut tx = state.db.begin().await?;
    let lapsed: Vec<Lapsed> = sqlx::query_as(
        "SELECT c.id, c.owner_id, c.name, c.provider_id, p.name AS provider_name \
         FROM credentials c JOIN providers p ON p.id = c.provider_id \
         WHERE c.awaiting_provision AND c.request_expires_at <= $1 ORDER BY c.request_expires_at FOR UPDATE OF c SKIP LOCKED",
    )
    .bind(Utc::now())
    .fetch_all(&mut *tx)
    .await?;
    if lapsed.is_empty() {
        return Ok(0);
    }
    let ids: Vec<Uuid> = lapsed.iter().map(|l| l.id).collect();
    let grants: Vec<(Uuid, Uuid, Uuid)> =
        sqlx::query_as("DELETE FROM grants WHERE credential_id = ANY($1) RETURNING id, application_id, provider_id")
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
    sqlx::query("DELETE FROM credentials WHERE id = ANY($1)").bind(&ids).execute(&mut *tx).await?;
    for l in &lapsed {
        let alert = Alert::new(AlertKind::CredentialRequestExpired, l.owner_id).credential(&l.name, &l.provider_name);
        alerts::raise(&mut *tx, &alert).await?;
    }
    tx.commit().await?;
    for l in &lapsed {
        state
            .audit
            .record_system(AuditAction::CredentialRequestExpired, Some(l.provider_id), Some(&l.id.to_string()))
            .await?;
        state
            .events
            .publish(RegistryEvent::CredentialChanged { credential_id: l.id, provider_id: Some(l.provider_id) });
    }
    for (grant_id, application_id, provider_id) in grants {
        state.events.publish(RegistryEvent::GrantChanged { grant_id, application_id, provider_id });
    }
    tracing::info!("Swept {} credential request(s) nobody answered", lapsed.len());
    Ok(lapsed.len() as u64)
}
