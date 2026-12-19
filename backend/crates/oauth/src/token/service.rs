//! `OAuthTokenService`: an application's own credentials in, a short-lived bearer token out, and
//! refresh tokens that rotate, with a value presented twice costing its whole family.

use base64::Engine;
use chrono::{DateTime, Utc};
use janus_core::audit::{AuditAction, AuditActor, AuditOutcome, GatewayEvent};
use janus_core::auth::applications::{GatewayPrincipal, authenticate_application};
use janus_core::state::AppState;
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::store::AccessTokenStore;
use crate::support::{Failure, OAuthError, digest, random_value};

const PREFIX: &str = "jnr_";
const ENTROPY_BYTES: usize = 32;
const PATH: &str = "/oauth/token";

/// RFC 6749 §5.1 (`TokenResponse`). `refresh_token` is absent when refresh tokens are off.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TokenResponse {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
}

impl TokenResponse {
    pub fn bearer(access_token: String, expires_in: u64, refresh_token: Option<String>) -> Self {
        Self { access_token, token_type: "Bearer", expires_in, refresh_token }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct StoredRefreshToken {
    id: Uuid,
    application_id: Uuid,
    family_id: Uuid,
    expires_at: DateTime<Utc>,
    used_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct ApplicationRow {
    id: Uuid,
    name: String,
    enabled: bool,
    owner_id: Uuid,
    owner_username: String,
    owner_enabled: bool,
    allowed_origins: Vec<String>,
}

fn store(state: &AppState) -> std::sync::Arc<AccessTokenStore> {
    state.ext::<AccessTokenStore>()
}

/// `grant_type=client_credentials`.
pub async fn client_credentials(
    state: &AppState,
    client_id: Option<&str>,
    client_secret: Option<&str>,
) -> Result<TokenResponse, Failure> {
    let application_id = parse_client_id(client_id)?;
    let principal = authenticate_application(
        &state.db,
        &state.passwords,
        &state.api_keys,
        application_id,
        client_secret.unwrap_or(""),
    )
    .await?;
    let Some(principal) = principal else {
        // Never says which of the two was wrong, and never names the application.
        state
            .audit
            .record_authentication_denied(
                AuditActor::Application,
                AuditAction::OauthTokenIssued,
                "POST",
                PATH,
                401,
                "Client authentication failed",
            )
            .await?;
        return Err(OAuthError::invalid_client().into());
    };
    let mut conn = state.db.acquire().await?;
    let response = grant(state, &mut conn, principal, Uuid::new_v4()).await?;
    Ok(response)
}

/// `grant_type=refresh_token`. Every refusal commits what it revoked (`noRollbackFor`).
pub async fn refresh(state: &AppState, presented: Option<&str>) -> Result<TokenResponse, Failure> {
    let presented = presented.unwrap_or("");
    if presented.trim().is_empty() {
        return Err(OAuthError::invalid_request("A refresh_token is required for this grant type").into());
    }
    let mut tx = state.db.begin().await?;
    let outcome = refresh_in(state, &mut tx, presented).await;
    match outcome {
        Ok(response) => {
            tx.commit().await?;
            Ok(response)
        }
        Err(Failure::OAuth(refusal)) => {
            tx.commit().await?;
            Err(Failure::OAuth(refusal))
        }
        Err(other) => Err(other),
    }
}

async fn refresh_in(state: &AppState, tx: &mut PgConnection, presented: &str) -> Result<TokenResponse, Failure> {
    let stored = sqlx::query_as::<_, StoredRefreshToken>(
        "SELECT id, application_id, family_id, expires_at, used_at FROM application_refresh_tokens WHERE token_hash = $1",
    )
    .bind(digest(presented))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| OAuthError::invalid_grant("The refresh token is not valid"))?;

    // Presented twice. Whichever of the two holders is the thief, neither keeps the chain.
    if stored.used_at.is_some() {
        return Err(replayed(state, tx, &stored).await?.into());
    }
    if Utc::now() >= stored.expires_at {
        sqlx::query("DELETE FROM application_refresh_tokens WHERE id = $1").bind(stored.id).execute(&mut *tx).await?;
        return Err(OAuthError::invalid_grant("The refresh token has expired").into());
    }

    let application = sqlx::query_as::<_, ApplicationRow>(
        "SELECT a.id, a.name, a.enabled, a.owner_id, o.username AS owner_username, o.enabled AS owner_enabled, \
                ARRAY(SELECT origin FROM application_origins WHERE application_id = a.id ORDER BY origin) AS allowed_origins \
         FROM applications a JOIN accounts o ON o.id = a.owner_id WHERE a.id = $1",
    )
    .bind(stored.application_id)
    .fetch_optional(&mut *tx)
    .await?
    // A disabled account's services lose their chains with it, as a disabled service does.
    .filter(|a| a.enabled && a.owner_enabled);
    let Some(application) = application else {
        revoke_family(state, tx, &stored).await?;
        return Err(OAuthError::invalid_grant("The service this token was issued to is no longer available").into());
    };

    // Claimed, not marked: only one of two requests carrying the same value updates the row.
    let claimed = sqlx::query("UPDATE application_refresh_tokens SET used_at = $2 WHERE id = $1 AND used_at IS NULL")
        .bind(stored.id)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if claimed == 0 {
        return Err(replayed(state, tx, &stored).await?.into());
    }

    let principal = GatewayPrincipal {
        application_id: application.id,
        application_name: application.name,
        owner_id: application.owner_id,
        owner_username: application.owner_username,
        allowed_origins: application.allowed_origins.into_iter().collect(),
    };
    grant(state, tx, principal, stored.family_id).await
}

/// A whole chain, and the bearer tokens issued along it.
async fn revoke_family(
    state: &AppState,
    tx: &mut PgConnection,
    stored: &StoredRefreshToken,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM application_refresh_tokens WHERE family_id = $1")
        .bind(stored.family_id)
        .execute(&mut *tx)
        .await?;
    store(state).revoke_application(stored.application_id);
    Ok(())
}

/// A value presented twice: the chain goes, and the caller is refused. The journal entry is its
/// own statement on the pool, outside the transaction (`REQUIRES_NEW` in Java).
async fn replayed(
    state: &AppState,
    tx: &mut PgConnection,
    stored: &StoredRefreshToken,
) -> Result<OAuthError, sqlx::Error> {
    revoke_family(state, tx, stored).await?;
    state
        .audit
        .record_authentication_denied(
            AuditActor::Application,
            AuditAction::OauthTokenReplayed,
            "POST",
            PATH,
            400,
            "A refresh token was presented twice; its family was revoked",
        )
        .await?;
    Ok(OAuthError::invalid_grant("The refresh token has already been used"))
}

/// Drops a token, whichever of the two kinds it is. Revoking one link revokes the chain.
pub async fn revoke(state: &AppState, token: Option<&str>) -> Result<(), sqlx::Error> {
    let Some(token) = token.filter(|t| !t.trim().is_empty()) else { return Ok(()) };
    if store(state).revoke(token) {
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    let stored = sqlx::query_as::<_, StoredRefreshToken>(
        "SELECT id, application_id, family_id, expires_at, used_at FROM application_refresh_tokens WHERE token_hash = $1",
    )
    .bind(digest(token))
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(stored) = stored {
        revoke_family(state, &mut tx, &stored).await?;
    }
    tx.commit().await
}

pub(crate) async fn grant(
    state: &AppState,
    conn: &mut PgConnection,
    principal: GatewayPrincipal,
    family_id: Uuid,
) -> Result<TokenResponse, Failure> {
    let prepared = prepare_grant(state, conn, principal.application_id, family_id).await?;
    Ok(prepared.issue(state, principal).await)
}

/// What can fail in issuing a token, done first and inside the caller's transaction: the refresh
/// token's row. What is left, the access token itself, is held in memory and cannot fail, so a
/// caller that has to hand something over together with a token (a key) can commit knowing the
/// token will follow.
pub(crate) struct PreparedGrant {
    refresh_token: Option<String>,
}

pub(crate) async fn prepare_grant(
    state: &AppState,
    conn: &mut PgConnection,
    application_id: Uuid,
    family_id: Uuid,
) -> Result<PreparedGrant, Failure> {
    let config = &state.config.oauth;
    let mut refresh_token = None;
    if config.refresh_enabled {
        let value = format!("{PREFIX}{}", random_value(ENTROPY_BYTES));
        let now = Utc::now();
        let expires_at = now + chrono::Duration::from_std(config.refresh_token_ttl).map_err(anyhow::Error::from)?;
        sqlx::query(
            "INSERT INTO application_refresh_tokens (id, application_id, token_hash, family_id, issued_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(Uuid::new_v4())
        .bind(application_id)
        .bind(digest(&value))
        .bind(family_id)
        .bind(now)
        .bind(expires_at)
        .execute(&mut *conn)
        .await?;
        refresh_token = Some(value);
    }
    Ok(PreparedGrant { refresh_token })
}

impl PreparedGrant {
    /// Issues the access token beside the prepared refresh token. Infallible: the store is in memory
    /// and the journal line goes through the gateway's queue.
    pub(crate) async fn issue(self, state: &AppState, principal: GatewayPrincipal) -> TokenResponse {
        let ttl = state.config.oauth.access_token_ttl.as_secs();
        let application_id = principal.application_id;
        let owner_id = principal.owner_id;
        let access_token = store(state).issue(principal, ttl);
        state
            .audit
            .record_gateway(GatewayEvent {
                application_id: Some(application_id),
                owner_id: Some(owner_id),
                outcome: AuditOutcome::Success,
                provider_id: None,
                method: Some("POST".into()),
                path: Some(PATH.into()),
                status: Some(200),
                detail: Some(format!("Issued an access token valid for {ttl}s")),
                duration: None,
                correlation_id: janus_core::context::correlation_id(),
            })
            .await;
        TokenResponse::bearer(access_token, ttl, self.refresh_token)
    }
}

/// Drops the refresh tokens that have run out (hourly).
pub async fn sweep_expired(db: &PgPool) -> Result<u64, sqlx::Error> {
    let dropped = sqlx::query("DELETE FROM application_refresh_tokens WHERE expires_at < $1")
        .bind(Utc::now())
        .execute(db)
        .await?
        .rows_affected();
    if dropped > 0 {
        tracing::debug!("Swept {dropped} refresh token(s) that had expired");
    }
    Ok(dropped)
}

/// A client id that is not an identifier fails as a credential, not as a malformed request.
pub(crate) fn parse_client_id(client_id: Option<&str>) -> Result<Uuid, OAuthError> {
    let client_id = client_id.filter(|c| !c.trim().is_empty()).ok_or_else(|| {
        OAuthError::invalid_request("A client_id is required, in the body or via Basic authentication")
    })?;
    parse_java_uuid(client_id.trim()).ok_or_else(OAuthError::invalid_client)
}

/// `UUID.fromString`, which only insists on five dash-separated hex groups.
pub fn parse_java_uuid(value: &str) -> Option<Uuid> {
    if let Ok(id) = Uuid::try_parse(value)
        && value.len() == 36
    {
        return Some(id);
    }
    let parts: Vec<&str> = value.split('-').collect();
    if parts.len() != 5 || parts.iter().any(|p| p.is_empty() || p.len() > 16) {
        return None;
    }
    let numbers: Vec<u64> = parts.iter().map(|p| u64::from_str_radix(p, 16).ok()).collect::<Option<_>>()?;
    let widths = [32u32, 16, 16, 16, 48];
    if numbers.iter().zip(widths).any(|(n, w)| w < 64 && *n >> w != 0) {
        return None;
    }
    let high = (numbers[0] << 32) | (numbers[1] << 16) | numbers[2];
    let low = (numbers[3] << 48) | numbers[4];
    Some(Uuid::from_u64_pair(high, low))
}

/// RFC 6749 §2.3.1: `Basic base64(client_id:client_secret)`; only the first colon separates.
pub fn basic_credentials(authorization: Option<&str>) -> Option<(String, String)> {
    let authorization = authorization?;
    if authorization.len() < 6 || !authorization.as_bytes()[..6].eq_ignore_ascii_case(b"Basic ") {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD.decode(authorization[6..].trim()).ok()?;
    let decoded = String::from_utf8_lossy(&decoded).into_owned();
    let (id, secret) = decoded.split_once(':')?;
    Some((id.to_string(), secret.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_credentials_are_read_the_way_rfc_6749_describes_them() {
        let header = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("client:sec:ret"));
        assert_eq!(basic_credentials(Some(&header)), Some(("client".into(), "sec:ret".into())));
        assert_eq!(basic_credentials(Some("Bearer something")), None);
        assert_eq!(basic_credentials(None), None);
        assert_eq!(basic_credentials(Some("Basic not-base64!")), None);
    }

    #[test]
    fn client_ids_are_read_like_uuid_from_string() {
        let id = Uuid::new_v4();
        assert_eq!(parse_java_uuid(&id.to_string()), Some(id));
        assert_eq!(parse_java_uuid("0-0-0-0-1"), Some(Uuid::from_u128(1)));
        assert_eq!(parse_java_uuid("not-a-uuid"), None);
        assert_eq!(parse_client_id(Some("not-a-uuid")).unwrap_err().error, "invalid_client");
        assert_eq!(parse_client_id(None).unwrap_err().error, "invalid_request");
        assert_eq!(parse_client_id(Some("  ")).unwrap_err().error, "invalid_request");
    }

    #[test]
    fn a_token_response_omits_an_absent_refresh_token() {
        let json = serde_json::to_string(&TokenResponse::bearer("jnt_a".into(), 900, None)).unwrap();
        assert_eq!(json, r#"{"access_token":"jnt_a","token_type":"Bearer","expires_in":900}"#);
    }
}
