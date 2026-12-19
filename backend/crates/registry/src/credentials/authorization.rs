//! The half of an authorisation-code connection that a person has to be present for
//! (`CredentialAuthorizationController`, `CredentialAuthorizationService`, `AuthorizationState*`).
//!
//! Janus holds the whole exchange around one moment at the provider's site: the redirect out, the
//! state, the PKCE verifier, the code coming back, the swap for a refresh token. The refresh token
//! is written to OpenBao beside the client secret and never returned; what the console learns is
//! that consent exists, when it was given, and whom the provider says it belongs to.
//!
//! The return leg (`GET /oauth/callback`) is a browser arriving from another site with no session
//! cookie, so it is trusted on the state it quotes and nothing else: random, single-use, fifteen
//! minutes.

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use janus_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::model::Credential;
use super::types::TokenClientAuth;
use crate::support::now;

/// Where a provider sends the browser back to. One path, for every destination Janus knows.
pub const CALLBACK_PATH: &str = "/oauth/callback";
/// How long somebody has to read a consent screen and decide.
pub const LIFETIME_MINUTES: i64 = 15;
const MAX_TOKEN_RESPONSE: usize = 1024 * 1024;
const NO_LONGER_VALID: &str = "This authorisation is no longer valid. Start it again from the console.";
/// Hosts that mean "nobody has said where this deployment lives yet".
const LOOPBACK: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/credentials/{id}/authorization", post(start_handler).delete(revoke_handler))
        .route("/api/admin/oauth/callback", get(callback_address))
        .route(CALLBACK_PATH, get(callback))
}

/// Where to send somebody, and what it is they are about to agree to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    pub authorization_url: String,
    pub provider_name: String,
}

/// What came back, named so the console can say which connection is now live.
#[derive(Debug, Clone, PartialEq)]
pub struct Completed {
    pub credential_id: Uuid,
    pub provider_name: String,
    pub subject: Option<String>,
}

/// `GET /api/admin/oauth/callback`: the address every provider has to be told about.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Callback {
    pub url: String,
    /// False while the deployment still answers on the built-in localhost default.
    pub configured: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct PendingState {
    credential_id: Uuid,
    code_verifier: String,
    redirect_uri: String,
    expires_at: DateTime<Utc>,
}

fn trim_slash(url: &str) -> &str {
    url.strip_suffix('/').unwrap_or(url)
}

/// `janus.public-url` + [`CALLBACK_PATH`].
pub fn callback_uri(state: &AppState) -> String {
    format!("{}{CALLBACK_PATH}", trim_slash(&state.config.public_url))
}

/// Said once, at startup: otherwise the symptom appears much later, as a provider refusing a
/// redirect nobody registered.
pub(crate) fn warn_if_unconfigured(state: &AppState) {
    let public = trim_slash(&state.config.public_url);
    if public.contains("localhost") || public.contains("127.0.0.1") {
        tracing::warn!(
            "janus.public-url is still {public}, so connected accounts will send people back to {public}{CALLBACK_PATH} — \
             set it to this deployment's public address before authorising any connection"
        );
    }
}

async fn start_handler(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<ApiJson<Started>> {
    start(&state, &user, id).await.map(ApiJson)
}

async fn revoke_handler(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<StatusCode> {
    revoke(&state, &user, id).await?;
    Ok(StatusCode::OK)
}

async fn callback_address(State(state): State<AppState>, _user: ConsoleUser) -> ApiJson<Callback> {
    let url = callback_uri(&state);
    let configured = url::Url::parse(&url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|host| !LOOPBACK.contains(&host.as_str()));
    ApiJson(Callback { url, configured })
}

#[derive(Debug, Deserialize)]
struct CallbackParams {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// Where providers send the browser back. Always a redirect to the console, because the audience
/// is a person looking at a tab, and nothing the provider said travels into the address.
async fn callback(State(state): State<AppState>, ApiQuery(params): ApiQuery<CallbackParams>) -> Response {
    let console = trim_slash(&state.config.console_url).to_string();
    if params.error.is_some() {
        return back(&console, None, Some("declined"));
    }
    let (Some(code), Some(pending)) = (params.code, params.state) else {
        return back(&console, None, Some("incomplete"));
    };
    match complete(&state, &pending, &code).await {
        Ok(done) => back(&console, Some(&done.provider_name), None),
        Err(err) => {
            let message = err.detail().unwrap_or("The authorisation could not be completed").to_string();
            tracing::warn!("An authorisation could not be completed: {message}");
            back(&console, None, Some(&message))
        }
    }
}

/// Back to the console, with just enough for it to say what happened.
pub fn callback_location(console_url: &str, authorized: Option<&str>, failed: Option<&str>) -> String {
    let mut url = format!("{}/connections", trim_slash(console_url));
    let mut separator = '?';
    if let Some(name) = authorized {
        url.push_str(&format!("{separator}authorized={}", encode_unreserved(name)));
        separator = '&';
    }
    if let Some(reason) = failed {
        url.push_str(&format!("{separator}authorizationFailed={}", encode_unreserved(reason)));
    }
    url
}

fn back(console_url: &str, authorized: Option<&str>, failed: Option<&str>) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, callback_location(console_url, authorized, failed))]).into_response()
}

/// Begins an authorisation and returns the address the browser must be sent to. Nothing is
/// granted here: a person may equally close the tab, in which case the row expires and is swept.
pub async fn start(state: &AppState, user: &ConsoleUser, credential_id: Uuid) -> ApiResult<Started> {
    let mut conn = state.db.acquire().await?;
    let credential = super::require(&mut conn, credential_id, user.owner_filter()).await?;
    drop(conn);
    if !credential.offers_connection() {
        return Err(ApiError::bad_request("This API does not offer an account connection"));
    }
    if credential.status() == super::model::CredentialStatus::Expired {
        return Err(ApiError::bad_request("This request has expired. Ask for the credential again."));
    }
    if !credential.connection_usable() {
        return Err(ApiError::bad_request(
            "This connection has no OAuth client yet. Supply its client id and secret first.",
        ));
    }
    let stored = state
        .openbao
        .read(&credential.connection_secret_path())
        .await
        .map_err(|_| ApiError::bad_request("This connection has no client id and secret stored yet"))?;
    let (client_id, _) = split_pair(&stored)?;

    let pending = random_token(32);
    let verifier = random_token(64);
    let redirect = callback_uri(state);
    let at = now();
    sqlx::query(
        "INSERT INTO oauth_authorization_states (state, credential_id, account_id, code_verifier, redirect_uri, created_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&pending)
    .bind(credential.id)
    .bind(user.id)
    .bind(&verifier)
    .bind(&redirect)
    .bind(at)
    .bind(at + Duration::minutes(LIFETIME_MINUTES))
    .execute(&state.db)
    .await?;

    let mut params = vec![
        ("response_type", "code".to_string()),
        ("client_id", client_id.to_string()),
        ("redirect_uri", redirect),
        ("state", pending),
        // PKCE is not optional: it costs one hash and closes the window where an intercepted code
        // is worth having.
        ("code_challenge", challenge(&verifier)),
        ("code_challenge_method", "S256".to_string()),
    ];
    if let Some(scopes) = &credential.connection_scopes {
        params.push(("scope", scopes.clone()));
    }
    let url = with_query(credential.connection_authorization_url.as_deref().unwrap_or_default(), &params);

    state
        .audit
        .record_admin(
            Some(user),
            AuditAction::CredentialAuthorizationStarted,
            Some(credential.provider_id),
            Some(&credential.name),
        )
        .await?;
    Ok(Started { authorization_url: url, provider_name: credential.provider_name })
}

/// Completes an authorisation from what the provider sent the browser back with. Deliberately
/// not scoped to a signed-in account: the state is what this is trusted on.
pub async fn complete(state: &AppState, pending_state: &str, code: &str) -> ApiResult<Completed> {
    let pending: PendingState = sqlx::query_as(
        "SELECT credential_id, code_verifier, redirect_uri, expires_at FROM oauth_authorization_states WHERE state = $1",
    )
    .bind(pending_state)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::bad_request(NO_LONGER_VALID))?;
    // Single use, whatever happens next, and committed on its own before anything can fail: a
    // code that fails to exchange must not be retryable against the same state.
    let consumed = sqlx::query("DELETE FROM oauth_authorization_states WHERE state = $1")
        .bind(pending_state)
        .execute(&state.db)
        .await?
        .rows_affected();
    if consumed != 1 {
        return Err(ApiError::bad_request(NO_LONGER_VALID));
    }
    if Utc::now() > pending.expires_at {
        return Err(ApiError::bad_request("This authorisation took too long. Start it again from the console."));
    }

    let mut conn = state.db.acquire().await?;
    let mut credential = super::find(&mut conn, pending.credential_id).await?;
    drop(conn);

    let response = redeem(state, &credential, code, &pending).await?;
    let refresh = text(&response, "refresh_token").filter(|r| !r.trim().is_empty()).ok_or_else(|| {
        ApiError::bad_request(
            "The provider did not return a refresh token, so this connection could not be kept alive. \
             Check that offline access is requested in the scopes.",
        )
    })?;
    state.openbao.write(&credential.refresh_token_path(), &refresh).await?;

    let subject = subject_of(&response);
    credential.authorized(subject.as_deref());
    super::provision::connected(state, &mut credential).await?;
    credential.updated_at = now();
    let mut conn = state.db.acquire().await?;
    super::save(&mut conn, &credential).await?;
    drop(conn);
    // Endpoints learned while nobody was connected, held tokens and stored responses fetched as
    // somebody else all go.
    super::changed(state, &credential);
    // After the invalidation above, so the fresh token is not dropped with the stale ones.
    if let (Some(seeder), Some(access_token)) = (
        state.extensions.get::<janus_core::upstream_tokens::UpstreamTokenSeeder>(),
        text(&response, "access_token").filter(|t| !t.trim().is_empty()),
    ) {
        seeder.seed(janus_core::upstream_tokens::UpstreamTokenSeed {
            credential_id: credential.id,
            access_token,
            expires_in: response
                .get("expires_in")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
                .map(std::time::Duration::from_secs),
            token_type: text(&response, "token_type"),
        });
    }

    let detail = match &subject {
        None => credential.name.clone(),
        Some(s) => format!("{} ({s})", credential.name),
    };
    state
        .audit
        .record_admin(None, AuditAction::CredentialAuthorized, Some(credential.provider_id), Some(&detail))
        .await?;
    Ok(Completed { credential_id: credential.id, provider_name: credential.provider_name, subject })
}

/// Forgets a stored consent, so the connection stops working until somebody agrees again.
pub async fn revoke(state: &AppState, user: &ConsoleUser, credential_id: Uuid) -> ApiResult<()> {
    let mut conn = state.db.acquire().await?;
    let mut credential = super::require(&mut conn, credential_id, user.owner_filter()).await?;
    if !credential.offers_connection() {
        return Err(ApiError::bad_request("This connection carries no authorisation"));
    }
    credential.forget_authorization();
    credential.updated_at = now();
    super::save(&mut conn, &credential).await?;
    drop(conn);
    super::changed(state, &credential);
    if state.openbao.delete(&credential.refresh_token_path()).await.is_err() {
        // The record already says nobody has agreed, which is what every later decision reads.
        tracing::warn!("Could not delete the refresh token for credential {}", credential.id);
    }
    state
        .audit
        .record_admin(
            Some(user),
            AuditAction::CredentialAuthorizationRevoked,
            Some(credential.provider_id),
            Some(&credential.name),
        )
        .await?;
    Ok(())
}

/// Drops the authorisations nobody came back from.
pub async fn sweep_expired(state: &AppState) -> Result<u64, sqlx::Error> {
    let dropped = sqlx::query("DELETE FROM oauth_authorization_states WHERE expires_at < $1")
        .bind(Utc::now())
        .execute(&state.db)
        .await?
        .rows_affected();
    if dropped > 0 {
        tracing::debug!("Swept {dropped} authorisations that were never completed");
    }
    Ok(dropped)
}

/// Swaps the code for tokens. Failures never carry the provider's body, which quotes what it was
/// sent.
async fn redeem(state: &AppState, credential: &Credential, code: &str, pending: &PendingState) -> ApiResult<Value> {
    let stored = state.openbao.read(&credential.connection_secret_path()).await?;
    let (client_id, client_secret) = split_pair(&stored)?;
    let post_auth = credential.connection_client_auth == Some(TokenClientAuth::Post);
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", pending.redirect_uri.as_str()),
        ("code_verifier", pending.code_verifier.as_str()),
    ];
    if post_auth {
        form.push(("client_id", client_id));
        form.push(("client_secret", client_secret));
    }
    let mut request = state
        .http
        .post(credential.connection_token_url.as_deref().unwrap_or_default())
        .header(header::ACCEPT, "application/json")
        .form(&form);
    if !post_auth {
        request = request.header(
            header::AUTHORIZATION,
            format!("Basic {}", TokenClientAuth::basic_credentials(client_id, client_secret)),
        );
    }
    let refused = || {
        tracing::warn!("The token endpoint refused an authorisation for credential {}", credential.id);
        ApiError::bad_request(
            "The provider refused this authorisation. Check the client id and secret, and that the redirect below is registered with them.",
        )
    };
    let mut response = request.send().await.map_err(|_| refused())?;
    if !response.status().is_success() {
        return Err(refused());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| refused())? {
        if body.len() + chunk.len() > MAX_TOKEN_RESPONSE {
            return Err(ApiError::bad_request("The provider's answer was not the one RFC 6749 describes"));
        }
        body.extend_from_slice(&chunk);
    }
    if body.is_empty() {
        return Err(ApiError::bad_request("The provider returned nothing in exchange for the authorisation"));
    }
    serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("The provider's answer was not the one RFC 6749 describes"))
}

fn text(value: &Value, field: &str) -> Option<String> {
    match value.get(field)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Whom the consent belongs to, when the provider happened to say: the `id_token`'s `email`, else
/// its `sub`, read without verifying the signature. Displayed only, never decided on.
pub fn subject_of(response: &Value) -> Option<String> {
    let id_token = response.get("id_token")?.as_str()?;
    let payload = id_token.split('.').nth(1)?;
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let claims: Value = serde_json::from_slice(&engine.decode(payload).ok()?).ok()?;
    text(&claims, "email").or_else(|| text(&claims, "sub"))
}

fn split_pair(stored: &str) -> ApiResult<(&str, &str)> {
    stored
        .split_once(':')
        .ok_or_else(|| ApiError::bad_request("The stored secret is not in the form client_id:client_secret"))
}

fn random_token(bytes: usize) -> String {
    let value: Vec<u8> = (0..bytes).map(|_| rand::random::<u8>()).collect();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value)
}

/// RFC 7636 §4.2: the base64url of the verifier's SHA-256, ASCII in.
pub fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Appends query parameters to an address that may already carry some, encoding only what a
/// query value cannot hold as it is (the `/`, `:` of a redirect stay readable, as Spring left them).
pub fn with_query(base: &str, params: &[(&str, String)]) -> String {
    let mut url = base.to_string();
    for (name, value) in params {
        if !url.contains('?') {
            url.push('?');
        } else if !url.ends_with('?') && !url.ends_with('&') {
            url.push('&');
        }
        url.push_str(&encode_query_value(name));
        url.push('=');
        url.push_str(&encode_query_value(value));
    }
    url
}

fn encode_query_value(value: &str) -> String {
    encode(value, |b| b.is_ascii_alphanumeric() || b"-._~!$'()*,;:@/?".contains(&b))
}

/// `UriUtils.encode`: everything outside the unreserved set is percent-encoded.
pub fn encode_unreserved(value: &str) -> String {
    encode(value, |b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
}

fn encode(value: &str, keep: impl Fn(u8) -> bool) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if keep(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    //! The parts of `CredentialAuthorizationControllerTest` and `CredentialAuthorizationServiceTest`
    //! that need neither a database nor a provider.
    use super::*;

    #[test]
    fn sends_the_reader_back_naming_the_connection_that_is_now_live() {
        assert_eq!(
            callback_location("https://console.example.com/", Some("Spotify"), None),
            "https://console.example.com/connections?authorized=Spotify"
        );
    }

    #[test]
    fn carries_a_refusal_back_as_something_the_reader_can_act_on() {
        let location =
            callback_location("https://console.example.com", None, Some("This authorisation is no longer valid."));
        assert!(location.starts_with("https://console.example.com/connections?authorizationFailed="));
        assert!(location.contains("no%20longer%20valid"));
    }

    #[test]
    fn the_challenge_is_the_hash_of_the_verifier() {
        // RFC 7636 appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(random_token(32).len(), 43);
        assert_eq!(random_token(64).len(), 86);
    }

    #[test]
    fn the_subject_is_read_from_the_id_token() {
        let response = serde_json::json!({"id_token": "x.eyJlbWFpbCI6InNvbWVvbmVAZXhhbXBsZS5jb20ifQ.y"});
        assert_eq!(subject_of(&response).as_deref(), Some("someone@example.com"));
        // {"sub":"42"} padded, and an id_token that is not one.
        assert_eq!(subject_of(&serde_json::json!({"id_token": "a.eyJzdWIiOiI0MiJ9.b"})).as_deref(), Some("42"));
        assert_eq!(subject_of(&serde_json::json!({"id_token": "nonsense"})), None);
        assert_eq!(subject_of(&serde_json::json!({})), None);
    }

    #[test]
    fn query_values_keep_a_redirect_readable() {
        let url = with_query(
            "https://accounts.spotify.com/authorize",
            &[("redirect_uri", "https://janus.example.com/oauth/callback".into()), ("scope", "a b&c".into())],
        );
        assert_eq!(
            url,
            "https://accounts.spotify.com/authorize?redirect_uri=https://janus.example.com/oauth/callback&scope=a%20b%26c"
        );
        assert_eq!(with_query("https://x/a?p=1", &[("q", "2".into())]), "https://x/a?p=1&q=2");
    }
}
