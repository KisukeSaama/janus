//! `McpOAuthService`: the authorisation server an MCP client meets before it may call `/mcp`.
//!
//! OAuth 2.1, authorisation code with PKCE (S256 only), public clients that register themselves
//! (RFC 7591), tokens bound to this one resource (RFC 8707). The consent is given in the console by
//! a signed-in person, and the assistant then acts as that person, with that person's role.

use std::time::Duration;

use axum::http::StatusCode;
use base64::Engine;
use chrono::{DateTime, Utc};
use janus_core::audit::AuditAction;
use janus_core::auth::{AccountRole, ActingAssistant, ConsoleUser};
use janus_core::error::ApiError;
use janus_core::state::AppState;
use serde::Serialize;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;

use crate::support::{OAuthError, digest, random_value, trim_slash};
use crate::token::service::{TokenResponse, parse_java_uuid};

pub const SCOPE: &str = "janus";
const ACCESS_PREFIX: &str = "jma_";
const REFRESH_PREFIX: &str = "jmr_";
const CODE_PREFIX: &str = "jmc_";
const MAX_REDIRECT_URIS: usize = 5;
const MAX_REDIRECT_LENGTH: usize = 500;
const LOOPBACK: [&str; 4] = ["localhost", "127.0.0.1", "[::1]", "::1"];
const FORBIDDEN_SCHEMES: [&str; 5] = ["javascript", "data", "file", "vbscript", "blob"];
/// How long somebody has to sign in and decide.
const REQUEST_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// How long the client has to redeem a code.
const CODE_LIFETIME: Duration = Duration::from_secs(2 * 60);
/// What a person may grant an assistant beyond acting as them, on the consent screen. Each is
/// unticked by default.
pub const ENROLL: &str = "enroll";
pub const CAPABILITIES: [&str; 1] = [ENROLL];

/// Where the service answers and how long its tokens live.
#[derive(Debug, Clone)]
pub struct McpOAuth {
    issuer: String,
    console_url: String,
    access_ttl: Duration,
    refresh_ttl: Duration,
}

impl McpOAuth {
    pub fn new(public_url: &str, console_url: &str, access_ttl: Duration, refresh_ttl: Duration) -> Self {
        Self {
            issuer: trim_slash(public_url).to_string(),
            console_url: trim_slash(console_url).to_string(),
            access_ttl,
            refresh_ttl,
        }
    }

    pub fn from_state(state: &AppState) -> Self {
        let c = &state.config;
        Self::new(&c.public_url, &c.console_url, c.mcp.access_token_ttl, c.mcp.refresh_token_ttl)
    }

    /// Where this deployment answers, which is also the authorisation server's identifier.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The one resource these tokens are good for.
    pub fn resource(&self) -> String {
        format!("{}/mcp", self.issuer)
    }
}

fn now() -> DateTime<Utc> {
    // Postgres keeps microseconds; comparing what was stored with what is computed must agree.
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

fn after(at: DateTime<Utc>, d: Duration) -> DateTime<Utc> {
    at + chrono::Duration::from_std(d).unwrap_or(chrono::Duration::MAX)
}

fn redirect_error(description: impl Into<String>) -> OAuthError {
    OAuthError::new("invalid_redirect_uri", StatusCode::BAD_REQUEST, description)
}

/* ── Registration (RFC 7591) ───────────────────────────────────────── */

#[derive(Debug, Clone)]
pub struct Registration {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub issued_at: DateTime<Utc>,
}

/// What failed in a registration: the OAuth refusal, or the database.
#[derive(Debug)]
pub enum Refusal {
    OAuth(OAuthError),
    Db(sqlx::Error),
}

impl From<OAuthError> for Refusal {
    fn from(e: OAuthError) -> Self {
        Self::OAuth(e)
    }
}

impl From<sqlx::Error> for Refusal {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e)
    }
}

impl From<Refusal> for crate::support::Failure {
    fn from(r: Refusal) -> Self {
        match r {
            Refusal::OAuth(e) => Self::OAuth(e),
            Refusal::Db(e) => Self::Api(e.into()),
        }
    }
}

/// `String.strip().replaceAll("\\p{Cntrl}", "")`, cut to 120 UTF-16 units.
fn client_name(name: Option<&str>) -> String {
    let name = match name {
        Some(n) if !n.trim().is_empty() => n.trim().chars().filter(|c| !(c.is_ascii_control())).collect::<String>(),
        _ => return "Unnamed MCP client".into(),
    };
    janus_core::audit::truncate(Some(name), 120).unwrap_or_default()
}

/// Registers a client. Open to anyone; a registration grants nothing.
pub async fn register(
    state: &AppState,
    client_name_given: Option<&str>,
    redirect_uris: Option<&[String]>,
) -> Result<Registration, Refusal> {
    let redirect_uris = redirect_uris.unwrap_or(&[]);
    if redirect_uris.is_empty() {
        return Err(redirect_error("At least one redirect_uri is required").into());
    }
    if redirect_uris.len() > MAX_REDIRECT_URIS {
        return Err(redirect_error(format!("At most {MAX_REDIRECT_URIS} redirect_uris are accepted")).into());
    }
    for uri in redirect_uris {
        check_redirect(uri)?;
    }
    let name = client_name(client_name_given);
    let id = Uuid::new_v4();
    let created_at = now();
    sqlx::query("INSERT INTO mcp_clients (id, client_name, redirect_uris, created_at) VALUES ($1, $2, $3, $4)")
        .bind(id)
        .bind(&name)
        .bind(redirect_uris.join("\n"))
        .bind(created_at)
        .execute(&state.db)
        .await?;
    Ok(Registration {
        client_id: id.to_string(),
        client_name: name,
        // What `McpClient.redirectUris()` reads back: the stored lines.
        redirect_uris: redirect_uris.join("\n").split('\n').map(str::to_string).collect(),
        issued_at: created_at,
    })
}

/// Characters `java.net.URI` refuses anywhere in a URI.
fn has_illegal_characters(value: &str) -> bool {
    value.chars().any(|c| c.is_ascii_control() || c.is_whitespace() || "\"<>\\^`{|}".contains(c))
}

/// A parsed redirect address, with what `java.net.URI` would report.
struct Address {
    scheme: String,
    host: Option<String>,
    path: String,
    query: Option<String>,
    fragment: bool,
}

fn address(value: &str) -> Option<Address> {
    if has_illegal_characters(value) || value.matches('#').count() > 1 {
        return None;
    }
    let url = match Url::parse(value) {
        Ok(url) => url,
        Err(url::ParseError::RelativeUrlWithoutBase) => {
            return Some(Address {
                scheme: String::new(),
                host: None,
                path: value.into(),
                query: None,
                fragment: value.contains('#'),
            });
        }
        Err(_) => return None,
    };
    Some(Address {
        scheme: url.scheme().to_ascii_lowercase(),
        host: url.host_str().filter(|h| !h.is_empty()).map(str::to_string),
        path: url.path().to_string(),
        query: url.query().map(str::to_string),
        fragment: url.fragment().is_some(),
    })
}

fn is_loopback_host(host: Option<&str>) -> bool {
    host.is_some_and(|h| LOOPBACK.contains(&h.to_ascii_lowercase().as_str()))
}

/// Refuses an address a code must never be sent to.
pub fn check_redirect(value: &str) -> Result<(), OAuthError> {
    if value.trim().is_empty() || value.encode_utf16().count() > MAX_REDIRECT_LENGTH {
        return Err(redirect_error("A redirect_uri is not a URI"));
    }
    let uri = address(value).ok_or_else(|| redirect_error("A redirect_uri is not a URI"))?;
    if uri.scheme.is_empty() || FORBIDDEN_SCHEMES.contains(&uri.scheme.as_str()) || uri.fragment {
        return Err(redirect_error(format!("A redirect_uri cannot be used: {value}")));
    }
    if uri.scheme == "http" && !is_loopback_host(uri.host.as_deref()) {
        return Err(redirect_error(format!("Plain http is accepted only for a loopback redirect_uri: {value}")));
    }
    if (uri.scheme == "http" || uri.scheme == "https") && uri.host.is_none() {
        return Err(redirect_error(format!("A redirect_uri needs a host: {value}")));
    }
    Ok(())
}

/// Exact, except that a loopback address may name any port (RFC 8252 §7.3).
pub fn redirect_matches(registered_uris: &[String], presented: Option<&str>) -> bool {
    let Some(presented) = presented else { return false };
    for registered in registered_uris {
        if registered == presented {
            return true;
        }
        let (Some(a), Some(b)) = (address(registered), address(presented)) else { continue };
        if a.scheme == "http"
            && b.scheme == "http"
            && is_loopback_host(a.host.as_deref())
            && a.host.as_deref().map(str::to_ascii_lowercase) == b.host.as_deref().map(str::to_ascii_lowercase)
            && a.path == b.path
            && a.query == b.query
        {
            return true;
        }
    }
    false
}

/* ── URLs ──────────────────────────────────────────────────────────── */

/// `UriComponentsBuilder…queryParam(…).encode()`: a query parameter keeps what a query may hold,
/// except `=` and `&`, and everything else is percent-encoded as UTF-8.
fn encode_query_param(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        let c = b as char;
        let allowed = c.is_ascii_alphanumeric() || "-._~!$'()*+,;:@/?".contains(c);
        if allowed {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Appends parameters to an address, before any fragment.
pub fn with_query(base: &str, params: &[(&str, &str)]) -> String {
    let (head, fragment) = match base.split_once('#') {
        Some((h, f)) => (h, Some(f)),
        None => (base, None),
    };
    let mut url = head.to_string();
    for (name, value) in params {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str(&encode_query_param(name));
        url.push('=');
        url.push_str(&encode_query_param(value));
    }
    if let Some(f) = fragment {
        url.push('#');
        url.push_str(f);
    }
    url
}

impl McpOAuth {
    fn console(&self, params: &[(&str, &str)]) -> String {
        with_query(&format!("{}/mcp/authorize", self.console_url), params)
    }

    fn back(&self, redirect: &str, state: Option<&str>, error: &str, description: Option<&str>) -> String {
        let mut params = vec![("error", error)];
        if let Some(d) = description {
            params.push(("error_description", d));
        }
        if let Some(s) = state {
            params.push(("state", s));
        }
        params.push(("iss", &self.issuer));
        with_query(redirect, &params)
    }

    /// A trailing slash names the same resource.
    fn same_resource(&self, presented: &str) -> bool {
        let p = trim_slash(presented);
        p == self.resource() || p == self.issuer
    }

    fn check_resource(&self, resource: Option<&str>) -> Result<(), OAuthError> {
        match resource {
            Some(r) if !self.same_resource(r) => Err(OAuthError::new(
                "invalid_target",
                StatusCode::BAD_REQUEST,
                format!("This server issues tokens for {} only", self.resource()),
            )),
            _ => Ok(()),
        }
    }
}

/* ── Authorisation ─────────────────────────────────────────────────── */

/// What the client asked for at the authorisation endpoint, unread.
#[derive(Debug, Clone, Default)]
pub struct AuthorizeRequest {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub state: Option<String>,
    pub resource: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ClientRow {
    id: Uuid,
    redirect_uris: String,
}

impl ClientRow {
    fn redirect_uris(&self) -> Vec<String> {
        self.redirect_uris.split('\n').map(str::to_string).collect()
    }
}

async fn find_client(state: &AppState, client_id: Option<&str>) -> Result<Option<ClientRow>, sqlx::Error> {
    let Some(id) = client_id.and_then(|c| parse_java_uuid(c.trim())) else { return Ok(None) };
    sqlx::query_as::<_, ClientRow>("SELECT id, redirect_uris FROM mcp_clients WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await
}

fn challenge_is_valid(challenge: &str) -> bool {
    (43..=128).contains(&challenge.len())
        && challenge.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Records a request and answers where to send the browser.
pub async fn authorize(state: &AppState, oauth: &McpOAuth, request: &AuthorizeRequest) -> Result<String, sqlx::Error> {
    let Some(client) = find_client(state, request.client_id.as_deref()).await? else {
        return Ok(oauth.console(&[("error", "invalid_client")]));
    };
    if !redirect_matches(&client.redirect_uris(), request.redirect_uri.as_deref()) {
        return Ok(oauth.console(&[("error", "invalid_redirect_uri")]));
    }
    let redirect = request.redirect_uri.as_deref().unwrap_or_default();
    let st = request.state.as_deref();
    if request.response_type.as_deref() != Some("code") {
        return Ok(oauth.back(redirect, st, "unsupported_response_type", Some("Only response_type=code is offered")));
    }
    let challenge = request.code_challenge.as_deref().filter(|c| challenge_is_valid(c));
    let Some(challenge) = challenge.filter(|_| request.code_challenge_method.as_deref() == Some("S256")) else {
        return Ok(oauth.back(
            redirect,
            st,
            "invalid_request",
            Some("PKCE with code_challenge_method=S256 is required"),
        ));
    };
    if let Some(resource) = request.resource.as_deref()
        && !oauth.same_resource(resource)
    {
        let description = format!("This server issues tokens for {} only", oauth.resource());
        return Ok(oauth.back(redirect, st, "invalid_target", Some(&description)));
    }
    if st.is_some_and(|s| s.encode_utf16().count() > 500) {
        return Ok(oauth.back(redirect, st, "invalid_request", Some("The state is too long")));
    }
    let id = random_value(32);
    let created_at = now();
    sqlx::query(
        "INSERT INTO mcp_authorizations (id, client_id, redirect_uri, code_challenge, state, created_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&id)
    .bind(client.id)
    .bind(redirect)
    .bind(challenge)
    .bind(st)
    .bind(created_at)
    .bind(after(created_at, REQUEST_LIFETIME))
    .execute(&state.db)
    .await?;
    Ok(oauth.console(&[("request", &id)]))
}

/// A pending request as the consent screen shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub client_name: String,
    pub redirect_uri: String,
    pub redirect_host: String,
    pub loopback: bool,
    #[serde(with = "janus_core::json::instant")]
    pub expires_at: DateTime<Utc>,
    /// What may be granted on top, each to be ticked by the person or not at all.
    pub capabilities: Vec<CapabilityOffer>,
}

/// One capability, as the consent screen offers it and the list of connections shows it granted.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CapabilityOffer {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub redirect_url: String,
}

#[derive(sqlx::FromRow)]
struct AuthorizationRow {
    id: String,
    client_id: Uuid,
    client_name: String,
    redirect_uri: String,
    code_challenge: String,
    state: Option<String>,
    account_id: Option<Uuid>,
    code_hash: Option<String>,
    expires_at: DateTime<Utc>,
    capabilities: Vec<String>,
}

impl AuthorizationRow {
    fn decided(&self) -> bool {
        self.code_hash.is_some()
    }

    fn expired(&self) -> bool {
        Utc::now() >= self.expires_at
    }
}

const AUTHORIZATION_COLUMNS: &str = "a.id, a.client_id, c.client_name, a.redirect_uri, a.code_challenge, a.state, \
     a.account_id, a.code_hash, a.expires_at, a.capabilities FROM mcp_authorizations a JOIN mcp_clients c ON c.id = a.client_id";

async fn pending(state: &AppState, request_id: &str) -> Result<AuthorizationRow, ApiError> {
    sqlx::query_as::<_, AuthorizationRow>(&format!("SELECT {AUTHORIZATION_COLUMNS} WHERE a.id = $1"))
        .bind(request_id)
        .fetch_optional(&state.db)
        .await?
        .filter(|row| !row.decided() && !row.expired())
        .ok_or_else(|| ApiError::not_found("This authorisation request has expired or was already used"))
}

pub async fn describe(state: &AppState, request_id: &str) -> Result<Pending, ApiError> {
    let pending = pending(state, request_id).await?;
    let uri = address(&pending.redirect_uri);
    let host = match &uri {
        Some(Address { host: Some(h), .. }) => h.clone(),
        Some(a) => format!("{}:", a.scheme),
        None => String::new(),
    };
    let loopback = is_loopback_host(uri.as_ref().and_then(|a| a.host.as_deref()));
    Ok(Pending {
        client_name: pending.client_name,
        redirect_uri: pending.redirect_uri,
        redirect_host: host,
        loopback,
        expires_at: pending.expires_at,
        capabilities: CAPABILITIES.iter().map(|name| CapabilityOffer { name: (*name).to_string() }).collect(),
    })
}

/// The capabilities a person ticked, refused when one is not on offer: a client cannot be granted
/// something the screen never showed.
pub fn chosen_capabilities(requested: &[String]) -> Result<Vec<String>, ApiError> {
    let mut chosen = Vec::new();
    for name in requested {
        let Some(known) = CAPABILITIES.iter().find(|c| **c == name.as_str()) else {
            return Err(ApiError::bad_request(format!("'{name}' is not a capability this consent offers")));
        };
        if !chosen.iter().any(|c: &String| c == known) {
            chosen.push((*known).to_string());
        }
    }
    Ok(chosen)
}

/// The signed-in person agrees. The code is handed to the client through the browser, once.
pub async fn approve(
    state: &AppState,
    oauth: &McpOAuth,
    user: &ConsoleUser,
    request_id: &str,
    capabilities: &[String],
) -> Result<Decision, ApiError> {
    let capabilities = chosen_capabilities(capabilities)?;
    let pending = pending(state, request_id).await?;
    let code = format!("{CODE_PREFIX}{}", random_value(32));
    let decided = sqlx::query(
        "UPDATE mcp_authorizations SET account_id = $2, code_hash = $3, expires_at = $4, capabilities = $5 \
         WHERE id = $1 AND code_hash IS NULL",
    )
    .bind(&pending.id)
    .bind(user.id)
    .bind(digest(&code))
    .bind(after(now(), CODE_LIFETIME))
    .bind(&capabilities)
    .execute(&state.db)
    .await?
    .rows_affected();
    if decided == 0 {
        return Err(ApiError::not_found("This authorisation request has expired or was already used"));
    }
    // What was granted beyond acting as the person is part of what they agreed to, so it is journalled with it.
    let stated = if capabilities.is_empty() {
        pending.client_name.clone()
    } else {
        format!("{} (may: {})", pending.client_name, capabilities.join(", "))
    };
    state.audit.record_admin(Some(user), AuditAction::McpClientAuthorized, None, Some(&stated)).await?;
    let mut params = vec![("code", code.as_str()), ("iss", oauth.issuer())];
    if let Some(s) = pending.state.as_deref() {
        params.push(("state", s));
    }
    Ok(Decision { redirect_url: with_query(&pending.redirect_uri, &params) })
}

/// The signed-in person refuses. The client is told so in the words RFC 6749 gives it.
pub async fn deny(state: &AppState, oauth: &McpOAuth, request_id: &str) -> Result<Decision, ApiError> {
    let pending = pending(state, request_id).await?;
    sqlx::query("DELETE FROM mcp_authorizations WHERE id = $1").bind(&pending.id).execute(&state.db).await?;
    Ok(Decision { redirect_url: oauth.back(&pending.redirect_uri, pending.state.as_deref(), "access_denied", None) })
}

/* ── Tokens ────────────────────────────────────────────────────────── */

/// `McpOAuthService.s256`.
pub fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[derive(sqlx::FromRow)]
struct AccountRow {
    id: Uuid,
    username: String,
    display_name: String,
    role: AccountRole,
    enabled: bool,
    password_changed_at: Option<DateTime<Utc>>,
}

async fn account(state: &AppState, id: Uuid) -> Result<Option<AccountRow>, sqlx::Error> {
    sqlx::query_as::<_, AccountRow>(
        "SELECT id, username, display_name, role, enabled, password_changed_at FROM accounts WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await
}

/// The code comes back with the verifier that proves the same client asked for it. The code is
/// consumed before anything else is checked, whatever the outcome.
pub async fn exchange_code(
    state: &AppState,
    oauth: &McpOAuth,
    code: Option<&str>,
    redirect_uri: Option<&str>,
    client_id: Option<&str>,
    code_verifier: Option<&str>,
    resource: Option<&str>,
) -> Result<TokenResponse, Refusal> {
    let (Some(code), Some(code_verifier), Some(redirect_uri)) = (code, code_verifier, redirect_uri) else {
        return Err(OAuthError::invalid_request("code, code_verifier and redirect_uri are required").into());
    };
    oauth.check_resource(resource)?;
    let unusable = || OAuthError::invalid_grant("The code is unknown, expired or already used");
    let pending =
        sqlx::query_as::<_, AuthorizationRow>(&format!("SELECT {AUTHORIZATION_COLUMNS} WHERE a.code_hash = $1"))
            .bind(digest(code))
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(unusable)?;
    let consumed = sqlx::query("DELETE FROM mcp_authorizations WHERE id = $1")
        .bind(&pending.id)
        .execute(&state.db)
        .await?
        .rows_affected();
    if consumed != 1 || pending.expired() {
        return Err(unusable().into());
    }
    if Some(pending.client_id.to_string().as_str()) != client_id {
        return Err(OAuthError::invalid_grant("The code was issued to another client").into());
    }
    if pending.redirect_uri != redirect_uri {
        return Err(OAuthError::invalid_grant("redirect_uri differs from the one the code was issued for").into());
    }
    let matches: bool = s256(code_verifier).as_bytes().ct_eq(pending.code_challenge.as_bytes()).into();
    if !matches {
        return Err(OAuthError::invalid_grant("The code_verifier does not match the code_challenge").into());
    }
    let account = match pending.account_id {
        Some(id) => account(state, id).await?.filter(|a| a.enabled),
        None => None,
    }
    .ok_or_else(|| OAuthError::invalid_grant("The account that agreed is no longer enabled"))?;

    let (access, refresh, hashes) = new_pair(oauth);
    let authorized_at = now();
    sqlx::query(
        "INSERT INTO mcp_connections (id, client_id, account_id, access_token_hash, access_expires_at, \
         refresh_token_hash, previous_refresh_hash, refresh_expires_at, authorized_at, capabilities) \
         VALUES ($1, $2, $3, $4, $5, $6, NULL, $7, $8, $9)",
    )
    .bind(Uuid::new_v4())
    .bind(pending.client_id)
    .bind(account.id)
    .bind(&hashes.access)
    .bind(hashes.access_expires_at)
    .bind(&hashes.refresh)
    .bind(hashes.refresh_expires_at)
    .bind(authorized_at)
    .bind(&pending.capabilities)
    .execute(&state.db)
    .await?;
    Ok(TokenResponse::bearer(access, oauth.access_ttl.as_secs(), Some(refresh)))
}

struct PairHashes {
    access: String,
    access_expires_at: DateTime<Utc>,
    refresh: String,
    refresh_expires_at: DateTime<Utc>,
}

fn new_pair(oauth: &McpOAuth) -> (String, String, PairHashes) {
    let access = format!("{ACCESS_PREFIX}{}", random_value(32));
    let refresh = format!("{REFRESH_PREFIX}{}", random_value(32));
    let at = now();
    let hashes = PairHashes {
        access: digest(&access),
        access_expires_at: after(at, oauth.access_ttl),
        refresh: digest(&refresh),
        refresh_expires_at: after(at, oauth.refresh_ttl),
    };
    (access, refresh, hashes)
}

#[derive(sqlx::FromRow)]
struct ConnectionRow {
    id: Uuid,
    client_id: Uuid,
    client_name: String,
    account_id: Uuid,
    access_expires_at: DateTime<Utc>,
    refresh_expires_at: DateTime<Utc>,
    authorized_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    capabilities: Vec<String>,
    url_elicitation: bool,
    acting_for: Option<Uuid>,
}

const CONNECTION_COLUMNS: &str = "n.id, n.client_id, c.client_name, n.account_id, n.access_expires_at, \
     n.refresh_expires_at, n.authorized_at, n.last_used_at, n.capabilities, n.url_elicitation, \
     n.acting_for FROM mcp_connections n JOIN mcp_clients c ON c.id = n.client_id";

async fn connection_by(state: &AppState, column: &str, hash: &str) -> Result<Option<ConnectionRow>, sqlx::Error> {
    sqlx::query_as::<_, ConnectionRow>(&format!("SELECT {CONNECTION_COLUMNS} WHERE n.{column} = $1"))
        .bind(hash)
        .fetch_optional(&state.db)
        .await
}

async fn delete_connection(state: &AppState, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM mcp_connections WHERE id = $1").bind(id).execute(&state.db).await?;
    Ok(())
}

/// The account, provided it may still vouch for a consent it gave: enabled, and its password not
/// changed since.
async fn resolve(state: &AppState, connection: &ConnectionRow) -> Result<Option<AccountRow>, sqlx::Error> {
    Ok(account(state, connection.account_id)
        .await?
        .filter(|a| a.enabled && a.password_changed_at.is_none_or(|changed| connection.authorized_at >= changed)))
}

/// Rotates both tokens. A refresh token already rotated away ends its connection.
pub async fn refresh(
    state: &AppState,
    oauth: &McpOAuth,
    refresh_token: Option<&str>,
    client_id: Option<&str>,
    resource: Option<&str>,
) -> Result<TokenResponse, Refusal> {
    let Some(refresh_token) = refresh_token else {
        return Err(OAuthError::invalid_request("refresh_token is required").into());
    };
    oauth.check_resource(resource)?;
    let unusable = || OAuthError::invalid_grant("The refresh token is unknown, expired or already used");
    let hash = digest(refresh_token);
    let Some(connection) = connection_by(state, "refresh_token_hash", &hash).await? else {
        if let Some(replayed) = connection_by(state, "previous_refresh_hash", &hash).await? {
            delete_connection(state, replayed.id).await?;
            tracing::warn!("An MCP refresh token was presented twice; connection {} was revoked", replayed.id);
        }
        return Err(unusable().into());
    };
    if Some(connection.client_id.to_string().as_str()) != client_id {
        return Err(OAuthError::invalid_grant("The refresh token was issued to another client").into());
    }
    if Utc::now() >= connection.refresh_expires_at {
        return Err(unusable().into());
    }
    if resolve(state, &connection).await?.is_none() {
        delete_connection(state, connection.id).await?;
        return Err(OAuthError::invalid_grant("The account behind this connection can no longer authorise it").into());
    }
    let (access, refresh, hashes) = new_pair(oauth);
    // Conditional on the token still being the current one, so two requests presenting it at once
    // cannot both rotate: the one that updates nothing presented a value already rotated away.
    let rotated = sqlx::query(
        "UPDATE mcp_connections SET previous_refresh_hash = refresh_token_hash, access_token_hash = $3, \
         access_expires_at = $4, refresh_token_hash = $5, refresh_expires_at = $6 \
         WHERE id = $1 AND refresh_token_hash = $2",
    )
    .bind(connection.id)
    .bind(&hash)
    .bind(&hashes.access)
    .bind(hashes.access_expires_at)
    .bind(&hashes.refresh)
    .bind(hashes.refresh_expires_at)
    .execute(&state.db)
    .await?
    .rows_affected();
    if rotated == 0 {
        delete_connection(state, connection.id).await?;
        tracing::warn!("An MCP refresh token was presented twice; connection {} was revoked", connection.id);
        return Err(unusable().into());
    }
    Ok(TokenResponse::bearer(access, oauth.access_ttl.as_secs(), Some(refresh)))
}

/// RFC 7009: either token ends the whole connection.
pub async fn revoke(state: &AppState, token: Option<&str>) -> Result<(), sqlx::Error> {
    let Some(token) = token.filter(|t| !t.trim().is_empty()) else { return Ok(()) };
    let hash = digest(token);
    sqlx::query("DELETE FROM mcp_connections WHERE access_token_hash = $1 OR refresh_token_hash = $1")
        .bind(hash)
        .execute(&state.db)
        .await?;
    Ok(())
}

/* ── Presenting a token at /mcp ────────────────────────────────────── */

/// The person an access token acts for, read fresh on every call.
pub async fn authenticate(state: &AppState, access_token: &str) -> Result<Option<ConsoleUser>, sqlx::Error> {
    if !access_token.starts_with(ACCESS_PREFIX) {
        return Ok(None);
    }
    let Some(connection) = connection_by(state, "access_token_hash", &digest(access_token)).await? else {
        return Ok(None);
    };
    let at = now();
    if at >= connection.access_expires_at {
        return Ok(None);
    }
    let Some(account) = resolve(state, &connection).await? else { return Ok(None) };
    // Use is recorded at most once a minute.
    if connection.last_used_at.is_none_or(|last| last <= at - chrono::Duration::seconds(60)) {
        sqlx::query("UPDATE mcp_connections SET last_used_at = $2 WHERE id = $1")
            .bind(connection.id)
            .bind(at)
            .execute(&state.db)
            .await?;
    }
    let mut user = ConsoleUser::for_assistant(
        account.id,
        account.username,
        account.display_name,
        account.role,
        ActingAssistant { connection_id: connection.id, client_name: connection.client_name },
    );
    // The workspace the assistant chose with act_as, held to what the delegation allows today. One
    // that ended stays named, so the tools refuse rather than act in the person's own workspace.
    if let Some(owner) = connection.acting_for {
        user.acting = Some(janus_core::auth::delegation::resolve(&state.db, account.id, owner).await?);
    }
    Ok(Some(user))
}

/// Makes connection `id` act for `owner` from its next call (`None`: as its own person).
pub async fn set_acting_for(state: &AppState, id: Uuid, owner: Option<Uuid>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE mcp_connections SET acting_for = $2 WHERE id = $1")
        .bind(id)
        .bind(owner)
        .execute(&state.db)
        .await?;
    Ok(())
}

/* ── The console's view ────────────────────────────────────────────── */

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionView {
    pub id: Uuid,
    pub client_name: String,
    #[serde(with = "janus_core::json::instant")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant_opt", skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
    #[serde(with = "janus_core::json::instant")]
    pub expires_at: DateTime<Utc>,
    /// What the person granted beyond acting as them, in the consent screen's shape.
    pub capabilities: Vec<CapabilityOffer>,
    /// Whether the client said, at initialize, that it can open a link for its user (MCP URL
    /// elicitation); links are then offered that way rather than as text to relay.
    pub url_elicitation: bool,
}

pub async fn list(state: &AppState, user: &ConsoleUser) -> Result<Vec<ConnectionView>, sqlx::Error> {
    let rows = sqlx::query_as::<_, ConnectionRow>(&format!(
        "SELECT {CONNECTION_COLUMNS} WHERE n.account_id = $1 ORDER BY n.authorized_at DESC"
    ))
    // A connection is its person's own, never a workspace's.
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|c| ConnectionView {
            id: c.id,
            client_name: c.client_name,
            created_at: c.authorized_at,
            last_used_at: c.last_used_at,
            expires_at: c.refresh_expires_at,
            capabilities: c.capabilities.into_iter().map(|name| CapabilityOffer { name }).collect(),
            url_elicitation: c.url_elicitation,
        })
        .collect())
}

/* ── What a connection may do, read by the tools ───────────────────── */

/// What the tools need to know about the connection a call came through.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionFacts {
    pub capabilities: Vec<String>,
    pub url_elicitation: bool,
}

impl ConnectionFacts {
    pub fn may(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }
}

/// Read fresh on every call: a capability withdrawn (by disconnecting) is withdrawn at once.
pub async fn facts(state: &AppState, connection_id: Uuid) -> Result<ConnectionFacts, sqlx::Error> {
    let row: Option<(Vec<String>, bool)> =
        sqlx::query_as("SELECT capabilities, url_elicitation FROM mcp_connections WHERE id = $1")
            .bind(connection_id)
            .fetch_optional(&state.db)
            .await?;
    Ok(row.map(|(capabilities, url_elicitation)| ConnectionFacts { capabilities, url_elicitation }).unwrap_or_default())
}

/// What the client declared at initialize. Stored on the connection because nothing else outlives
/// the request: the server keeps no session, and the bearer is what names the connection next time.
pub async fn record_client_capabilities(
    state: &AppState,
    connection_id: Uuid,
    url_elicitation: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE mcp_connections SET url_elicitation = $2 WHERE id = $1 AND url_elicitation <> $2")
        .bind(connection_id)
        .bind(url_elicitation)
        .execute(&state.db)
        .await?;
    Ok(())
}

pub async fn disconnect(state: &AppState, user: &ConsoleUser, id: Uuid) -> Result<(), ApiError> {
    let connection = sqlx::query_as::<_, ConnectionRow>(&format!(
        "SELECT {CONNECTION_COLUMNS} WHERE n.id = $1 AND n.account_id = $2"
    ))
    .bind(id)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("Connection not found"))?;
    delete_connection(state, connection.id).await?;
    state.audit.record_admin(Some(user), AuditAction::McpClientRevoked, None, Some(&connection.client_name)).await?;
    Ok(())
}

/// Housekeeping: undecided requests, unredeemed codes, expired connections, and clients that
/// registered a day ago and were never let in.
pub async fn sweep(db: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    let at = Utc::now();
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM mcp_authorizations WHERE expires_at < $1").bind(at).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM mcp_connections WHERE refresh_expires_at < $1").bind(at).execute(&mut *tx).await?;
    sqlx::query(
        "DELETE FROM mcp_clients c WHERE c.created_at < $1 \
           AND NOT EXISTS (SELECT 1 FROM mcp_connections n WHERE n.client_id = c.id) \
           AND NOT EXISTS (SELECT 1 FROM mcp_authorizations a WHERE a.client_id = c.id)",
    )
    .bind(at - chrono::Duration::days(1))
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects_a_code_must_never_reach_are_refused() {
        for ok in [
            "http://127.0.0.1:33418/callback",
            "https://claude.ai/api/mcp/auth_callback",
            "cursor://anysphere.cursor/oauth",
            "http://[::1]:9/cb",
            "http://localhost/cb",
        ] {
            assert!(check_redirect(ok).is_ok(), "{ok}");
        }
        for refused in [
            "http://attacker.example.com/callback",
            "javascript:alert(1)",
            "https://example.com/callback#fragment",
            "not a uri",
            "",
            "relative/path",
        ] {
            assert_eq!(check_redirect(refused).unwrap_err().error, "invalid_redirect_uri", "{refused}");
        }
    }

    #[test]
    fn a_loopback_redirect_may_name_any_port() {
        let registered = vec!["http://127.0.0.1:33418/callback".to_string()];
        assert!(redirect_matches(&registered, Some("http://127.0.0.1:50123/callback")));
        assert!(!redirect_matches(&registered, Some("http://127.0.0.1:50123/other")));
        assert!(!redirect_matches(&registered, Some("https://attacker.example.com/cb")));
        let https = vec!["https://claude.ai/cb".to_string()];
        assert!(redirect_matches(&https, Some("https://claude.ai/cb")));
        assert!(!redirect_matches(&https, Some("https://claude.ai:444/cb")));
        assert!(!redirect_matches(&https, None));
    }

    #[test]
    fn names_are_stripped_of_control_characters() {
        assert_eq!(client_name(Some("evil\nname")), "evilname");
        assert_eq!(client_name(Some("  Claude Code ")), "Claude Code");
        assert_eq!(client_name(None), "Unnamed MCP client");
        assert_eq!(client_name(Some("   ")), "Unnamed MCP client");
        assert_eq!(client_name(Some(&"x".repeat(200))).len(), 120);
    }

    #[test]
    fn query_parameters_are_encoded_like_spring() {
        assert_eq!(
            with_query(
                "http://127.0.0.1:1/cb",
                &[
                    ("error", "invalid_request"),
                    ("error_description", "PKCE with code_challenge_method=S256 is required"),
                    ("iss", "https://janus.example.com")
                ]
            ),
            "http://127.0.0.1:1/cb?error=invalid_request&error_description=PKCE%20with%20code_challenge_method%3DS256%20is%20required&iss=https://janus.example.com"
        );
        assert_eq!(with_query("https://a/cb?x=1", &[("state", "a&b")]), "https://a/cb?x=1&state=a%26b");
        assert_eq!(with_query("https://a/cb", &[("s", "é")]), "https://a/cb?s=%C3%A9");
    }

    #[test]
    fn the_resource_is_the_mcp_endpoint_under_the_public_address() {
        let oauth = McpOAuth::new(
            "https://janus.example.com/",
            "https://console.example.com",
            Duration::from_secs(3600),
            Duration::from_secs(86400),
        );
        assert_eq!(oauth.issuer(), "https://janus.example.com");
        assert_eq!(oauth.resource(), "https://janus.example.com/mcp");
        assert!(oauth.same_resource("https://janus.example.com/mcp/"));
        assert!(oauth.same_resource("https://janus.example.com"));
        assert_eq!(oauth.check_resource(Some("https://other.example.com/mcp")).unwrap_err().error, "invalid_target");
    }

    #[test]
    fn s256_is_rfc_7636() {
        assert_eq!(s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }
}
