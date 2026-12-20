//! What lets an assistant finish an onboarding without a secret ever reaching it, and the limits on
//! what it may do along the way.
//!
//! An assistant handles references only. Where a value has to come from somebody, it gets a link
//! for its user (`request_credential`, `await_credential`, `connect_credential`); where a service
//! needs its own key, the service fetches it (RFC 8628, `crate::enrollment`), and an assistant may at
//! most approve that, for a service it registered itself minutes ago (`approve_enrollment`).
//!
//! The guardrails assume the assistant can be talked into anything by what it reads: a README, an
//! issue, a web page. So each is decided here, from records, never from what the assistant says:
//!
//! - approving an enrolment needs a capability the person ticked at consent, and a service this very
//!   connection created, recently, that never had a key, with exactly one enrolment waiting and none
//!   approved;
//! - an API that already holds somebody's credential cannot be pointed somewhere else over MCP,
//!   since the gateway would then present that credential to the new destination;
//! - one connection creates at most `JANUS_MCP_MAX_GRANTS_PER_DAY` grants a day, and cannot move an
//!   existing grant to another application, API or credential instead;
//! - asking for credentials and approving enrolments are rate limited per connection.
//!
//! Every refusal names a stable `code` and the console page where a person can do it instead: the
//! limit is on what an assistant may do alone, not on what the person may do.

use chrono::Utc;
use janus_core::alerts::{self, Alert, AlertKind};
use janus_core::auth::ConsoleUser;
use janus_core::state::AppState;
use janus_providers::service as providers;
use janus_registry::credentials::{self, model::CredentialStatus, provision};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{ToolFailure, args, json_of};
use crate::enrollment::{self, Refusal, Via};
use crate::mcp::oauth::{self as mcp_oauth, ConnectionFacts, ENROLL};
use crate::support::trim_slash;

/// The buckets for both, keyed by connection. Its own instance, as the core asks: the per-address
/// ceiling in the state answers a different question.
static LIMITS: std::sync::LazyLock<janus_core::http::rate_limit::RateLimiter> =
    std::sync::LazyLock::new(Default::default);

/// Asking for credentials: a few at once, then one every ten seconds.
const REQUESTS_PER_MINUTE: u32 = 6;
const REQUESTS_BURST: u32 = 3;
/// Approving enrolments: one per service, and an assistant registers a handful at a time.
const APPROVALS_PER_MINUTE: u32 = 5;
const APPROVALS_BURST: u32 = 5;

/// The fields that say where an API's traffic goes and how its secret is presented. Changing one
/// changes who receives the credentials already stored for it, or what they are good for: the slug
/// is the name services call it by, and the scopes are what a token is asked for.
const DESTINATION: &[&str] = &[
    "slug",
    "baseUrl",
    "allowPrivateDestination",
    "authType",
    "headerName",
    "queryParameter",
    "tokenUrl",
    "tokenScopes",
    "tokenClientAuth",
    "clientIdHeader",
    "signatureAlgorithm",
    "signatureTemplate",
    "signatureEncoding",
    "signatureHeader",
    "signatureParameter",
    "timestampHeader",
    "timestampParameter",
    "connectionAuthorizationUrl",
    "connectionTokenUrl",
    "connectionScopes",
    "connectionClientAuth",
    "graphqlPath",
];

/* ── Links and refusals ────────────────────────────────────────────── */

pub(super) fn console(state: &AppState) -> &str {
    trim_slash(&state.config.console_url)
}

/// Where the owner types a requested secret or connects their account.
pub fn entry_url(state: &AppState, credential: Uuid) -> String {
    format!("{}/credentials/{credential}/provide", console(state))
}

/// Where the owner approves an enrolment.
pub fn enroll_url(state: &AppState, user_code: Option<&str>) -> String {
    match user_code.and_then(enrollment::normalise_user_code) {
        Some(code) => format!("{}/enroll?code={}", console(state), enrollment::display_user_code(&code)),
        None => format!("{}/enroll", console(state)),
    }
}

/// A console link for a record of the workspace this call acts in: when that is somebody else's, the
/// link says so (`as`), and the console opens it in that workspace for a person who may act there.
pub fn in_workspace(url: String, user: &ConsoleUser) -> String {
    match &user.acting {
        None => url,
        Some(acting) => {
            let joiner = if url.contains('?') { '&' } else { '?' };
            format!("{url}{joiner}as={}", acting.owner_id)
        }
    }
}

pub(super) fn apis_url(state: &AppState) -> String {
    format!("{}/registry/credentials", console(state))
}

pub(super) fn applications_url(state: &AppState) -> String {
    format!("{}/registry/applications", console(state))
}

fn refusal(code: &'static str, message: impl Into<String>, console_url: String) -> ToolFailure {
    ToolFailure::Refused { code, message: message.into(), console_url }
}

fn facts_of(user: &ConsoleUser) -> Option<Uuid> {
    user.assistant.as_ref().map(|a| a.connection_id)
}

async fn facts(state: &AppState, user: &ConsoleUser) -> Result<ConnectionFacts, ToolFailure> {
    match facts_of(user) {
        Some(connection) => mcp_oauth::facts(state, connection).await.map_err(|e| ToolFailure::Internal(e.into())),
        None => Ok(ConnectionFacts::default()),
    }
}

fn limited(
    user: &ConsoleUser,
    what: &str,
    per_minute: u32,
    burst: u32,
    console_url: String,
) -> Result<(), ToolFailure> {
    let key = format!("mcp:{what}:{}", facts_of(user).map_or_else(|| user.id.to_string(), |c| c.to_string()));
    let decision = LIMITS.try_acquire(&key, per_minute, burst);
    if decision.allowed {
        return Ok(());
    }
    Err(refusal(
        "rate_limited",
        format!(
            "Too many {what} calls from this connection; wait {}s, or do it in the console",
            decision.retry_after_seconds()
        ),
        console_url,
    ))
}

/* ── Credentials ───────────────────────────────────────────────────── */

/// `request_credential`.
pub async fn request_credential(
    state: &AppState,
    user: &ConsoleUser,
    a: &Map<String, Value>,
) -> Result<Vec<String>, ToolFailure> {
    limited(user, "request_credential", REQUESTS_PER_MINUTE, REQUESTS_BURST, in_workspace(apis_url(state), user))?;
    let api = args::string(a, "api", "");
    let api = api.trim();
    if api.is_empty() {
        return Err(args::refuse("'api' is required: the API's id or slug"));
    }
    let provider = match Uuid::parse_str(api) {
        Ok(id) => providers::get(state, id).await?,
        Err(_) => providers::get_by_slug(state, api).await?,
    };
    let name = a.get("name").filter(|v| !v.is_null()).map(|_| args::string(a, "name", ""));
    let expires_at = match a.get("expiresAt") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.with_timezone(&Utc))
                .ok_or_else(|| args::refuse("'expiresAt' must be an ISO-8601 instant, e.g. 2027-01-31T00:00:00Z"))?,
        ),
    };
    let ask = provision::CredentialAsk { provider_id: provider.id, name, expires_at, enabled: true };
    let credential = provision::request(state, user, ask).await?;
    let mut body = Map::new();
    body.insert("status".into(), json!(credential.status));
    if credential.status != CredentialStatus::Ready {
        body.insert("entryUrl".into(), json!(in_workspace(entry_url(state, credential.id), user)));
        body.insert(
            "next".into(),
            json!(match credential.status {
                CredentialStatus::AwaitingConnection => "Give the user entryUrl: they connect their account at the provider \
                     there. Do not ask them for any value. Then call await_credential.",
                _ => "Give the user entryUrl: they type the secret there, in the Janus console. Never ask them to paste it \
                      to you, and never accept it if they do. Then call await_credential.",
            }),
        );
    }
    body.insert("credential".into(), serde_json::to_value(&credential).map_err(|e| ToolFailure::Internal(e.into()))?);
    json_of(&Value::Object(body))
}

/// Where a credential stands, with its link while it waits. A client that can open the link itself
/// (URL elicitation) is asked to, through the protocol's own error, so the user sees a prompt from
/// their client rather than a link in the chat.
async fn waiting(state: &AppState, user: &ConsoleUser, id: Uuid, connecting: bool) -> Result<Vec<String>, ToolFailure> {
    let credential = credentials::find_owned(state, user, id).await?;
    let status = credential.status;
    let url = in_workspace(entry_url(state, credential.id), user);
    match status {
        CredentialStatus::Ready => {
            return json_of(&json!({ "status": status, "credential": credential }));
        }
        CredentialStatus::Expired => {
            return json_of(&json!({
                "status": status,
                "next": "Nobody answered this request in time. Ask the user whether it is still wanted, then call request_credential again.",
            }));
        }
        CredentialStatus::AwaitingSecret if connecting => {
            return Err(refusal(
                "not_a_connection",
                "This credential waits for a secret typed in the console, not for an account connection: use await_credential",
                url,
            ));
        }
        _ => {}
    }
    let message = match status {
        CredentialStatus::AwaitingConnection => format!("Connect your {} account to Janus", credential.provider_name),
        _ => format!("Enter the {} credential in the Janus console", credential.provider_name),
    };
    if facts(state, user).await?.url_elicitation {
        return Err(ToolFailure::Elicit { elicitation_id: credential.id.to_string(), url, message });
    }
    json_of(&json!({
        "status": status,
        "entryUrl": url,
        "next": "Not done yet. Give the user entryUrl (it only works for them, signed in to the console) and call this again once they say they are done.",
    }))
}

/// `await_credential`.
pub async fn await_credential(
    state: &AppState,
    user: &ConsoleUser,
    a: &Map<String, Value>,
) -> Result<Vec<String>, ToolFailure> {
    waiting(state, user, args::uuid(a, "credential")?, false).await
}

/// `connect_credential`.
pub async fn connect_credential(
    state: &AppState,
    user: &ConsoleUser,
    a: &Map<String, Value>,
) -> Result<Vec<String>, ToolFailure> {
    waiting(state, user, args::uuid(a, "credential")?, true).await
}

/* ── Enrolments ────────────────────────────────────────────────────── */

/// `approve_enrollment`: only for a service this connection created and that never had a key.
/// Anything else is the person's to approve, and the answer is the page where they do.
pub async fn approve_enrollment(
    state: &AppState,
    user: &ConsoleUser,
    a: &Map<String, Value>,
) -> Result<Vec<String>, ToolFailure> {
    let app = args::uuid(a, "app")?;
    let code = args::string(a, "userCode", "");
    let link = in_workspace(enroll_url(state, Some(&code)), user);
    limited(user, "approve_enrollment", APPROVALS_PER_MINUTE, APPROVALS_BURST, link.clone())?;
    let person = |why: &str| {
        refusal("approval_required", format!("{why}. Ask the user to approve it at consoleUrl."), link.clone())
    };

    let connection = facts_of(user);
    if !facts(state, user).await?.may(ENROLL) {
        return Err(person("This connection was not granted the right to approve enrolments"));
    }
    let found =
        enrollment::find(state, user.owner_filter(), &code).await.map_err(|e| ToolFailure::Internal(e.into()))?;
    let Some(found) = found.filter(|e| e.application_id == app) else {
        return Err(refusal(
            "not_found",
            "No enrolment of this app waits under this code",
            in_workspace(enroll_url(state, None), user),
        ));
    };
    if !found.pending() {
        return Err(refusal("not_pending", format!("This enrolment is {}", found.status_word()), link.clone()));
    }
    if connection.is_none() || found.created_by_mcp_connection != connection {
        return Err(person("This app was not created by this connection"));
    }
    if found.enrolled_at.is_some() {
        return Err(person("This app already received a key once, so a new one replaces it"));
    }
    // Approved and not yet collected is a key on its way: a second approval would be a re-key, and
    // whichever service polls second would cut the first one off.
    if enrollment::approved_before(state, &found).await.map_err(|e| ToolFailure::Internal(e.into()))? {
        return Err(person("Another enrolment of this app was already approved"));
    }
    let window = chrono::Duration::from_std(state.config.onboarding.mcp_enrollment_window)
        .unwrap_or(chrono::Duration::hours(24));
    if Utc::now() - found.application_created_at > window {
        return Err(person("This app was created too long ago for an assistant to approve its first key"));
    }
    match enrollment::approve(state, user, &found, Via::Mcp).await {
        Ok(()) => json_of(&json!({
            "approved": true,
            "application": { "id": found.application_id, "name": found.application_name },
            "next": "The service receives its key on its next poll and stores it itself. You will not see it, and need not.",
        })),
        Err(Refusal::Contested(n)) => Err(person(&format!(
            "{n} other enrolment(s) wait or are approved for this app at the same time, which is how a stolen identity looks"
        ))),
        Err(Refusal::NotPending) => Err(refusal("not_pending", "This enrolment is no longer pending", link.clone())),
        Err(Refusal::Failed(e)) => Err(e.into()),
    }
}

/// What `create_app` says about the key it does not return.
pub fn enrollment_instructions(state: &AppState, application: Uuid) -> Value {
    let public = trim_slash(&state.config.public_url);
    json!({
        "applicationId": application,
        "deviceAuthorizationUrl": format!("{public}/oauth/device_authorization"),
        "tokenUrl": format!("{public}/oauth/token"),
        "grantType": enrollment::DEVICE_GRANT,
        "next": format!(
            "The service fetches its own key at first boot. Configure it with JANUS_URL={public} and \
             JANUS_APPLICATION_ID={application} (neither is secret) and follow the Bootstrap section of its JANUS.md \
             (get_janus_md). When it logs a user code, call approve_enrollment with it if this connection may; \
             otherwise give the user the link it logged."
        ),
    })
}

/* ── Guards on the ordinary tools ──────────────────────────────────── */

const URLS: &[&str] = &["baseUrl", "tokenUrl", "connectionTokenUrl", "connectionAuthorizationUrl"];

/// A URL as a destination: scheme and host are case-blind and a trailing slash says nothing; the
/// path, query and anything else are compared exactly, because `/V1` and `/v1` are two resources.
fn url_key(raw: &str) -> String {
    let raw = raw.trim().trim_end_matches('/');
    let Some((scheme, rest)) = raw.split_once("://") else { return raw.to_string() };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    format!("{}://{}{}", scheme.to_ascii_lowercase(), rest[..end].to_ascii_lowercase(), &rest[end..])
}

/// What a destination field means, for comparing: absent and empty are the same, and so are a URL's
/// spellings above. Nothing else is folded, so a change of case is a change.
fn normalised(field: &str, value: Option<&Value>) -> Value {
    match value {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Bool(false)) if field == "allowPrivateDestination" => Value::Null,
        Some(Value::String(s)) if s.is_empty() => Value::Null,
        Some(Value::String(s)) if URLS.contains(&field) => Value::String(url_key(s)),
        Some(Value::String(s)) if field == "graphqlPath" => Value::String(s.trim_end_matches('/').to_string()),
        Some(other) => other.clone(),
    }
}

/// Which destination fields a patch would change.
pub fn destination_changes(stored: &Map<String, Value>, merged: &Map<String, Value>) -> Vec<&'static str> {
    DESTINATION.iter().copied().filter(|f| normalised(f, stored.get(*f)) != normalised(f, merged.get(*f))).collect()
}

fn as_map(response: &janus_providers::model::ProviderResponse) -> Map<String, Value> {
    match serde_json::to_value(response) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn checked(err: providers::Checked<ToolFailure>) -> ToolFailure {
    match err {
        providers::Checked::Refused(refusal) => refusal,
        providers::Checked::Failed(err) => err.into(),
    }
}

/// `update_api` over MCP may not move an API that holds credentials: the gateway would present them
/// to wherever it now points. Decided by the provider service under its own lock, on the API as
/// stored and as it would be stored, so neither a change made meanwhile nor a credential stored
/// meanwhile slips past.
pub async fn update_api(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: janus_providers::model::ProviderRequest,
) -> Result<janus_providers::model::ProviderResponse, ToolFailure> {
    let url = in_workspace(apis_url(state), user);
    providers::update_checked(state, user, id, request, |before, after, held| {
        let changed = destination_changes(&as_map(before), &as_map(after));
        if changed.is_empty() || !held {
            return Ok(());
        }
        Err(refusal(
            "destination_locked",
            format!(
                "This API already holds credentials, and changing {} would send them somewhere else, or change what they are \
                 used for. An administrator can do it in the console.",
                changed.join(", ")
            ),
            url,
        ))
    })
    .await
    .map_err(checked)
}

/// `delete_api` over MCP may not remove an API that holds credentials. Deleting it and registering a
/// look-alike under the same slug at another address is the same move as changing its address, and
/// it destroys somebody's stored secrets on the way.
pub async fn delete_api(state: &AppState, user: &ConsoleUser, id: Uuid) -> Result<(), ToolFailure> {
    let url = in_workspace(apis_url(state), user);
    providers::delete_checked(state, user, id, |held| {
        if !held {
            return Ok(());
        }
        Err(refusal(
            "destination_locked",
            "This API holds credentials, which deleting it would destroy. An administrator can delete it in the console.",
            url,
        ))
    })
    .await
    .map_err(checked)
}

/// What a grant binds: changing one of these makes it a different grant.
const BINDING: [&str; 3] = ["applicationId", "providerId", "credentialId"];

/// `update_grant` over MCP changes what a grant allows, never what it binds. Moving an existing grant
/// onto another application would hand that application a credential somebody set up for a
/// different service, outside the daily ceiling `create_grant` counts against; with `enroll`, onto
/// an application whose key the assistant's own process just fetched.
pub fn guard_binding(
    state: &AppState,
    user: &ConsoleUser,
    current: &janus_registry::grants::GrantResponse,
    a: &Map<String, Value>,
) -> Result<(), ToolFailure> {
    let stored = [current.application_id, current.provider_id, current.credential_id];
    let mut changed = Vec::new();
    for (field, stored) in BINDING.into_iter().zip(stored) {
        if a.get(field).is_some_and(|v| !v.is_null()) && args::uuid(a, field)? != stored {
            changed.push(field);
        }
    }
    if changed.is_empty() {
        return Ok(());
    }
    Err(refusal(
        "approval_required",
        format!(
            "Changing {} would move this grant to something else. Ask the user to do it in the console, or create a new \
             grant (which counts against the day's ceiling).",
            changed.join(", ")
        ),
        in_workspace(applications_url(state), user),
    ))
}

/// Takes one of the connection's grants for the day, or refuses. The connection row is locked so
/// two calls at once cannot both take the last one. Returns the reservation, to give back if the
/// grant is not created after all.
pub async fn reserve_grant(state: &AppState, user: &ConsoleUser) -> Result<Option<Uuid>, ToolFailure> {
    let Some(connection) = facts_of(user) else { return Ok(None) };
    let internal = |e: sqlx::Error| ToolFailure::Internal(e.into());
    let ceiling = i64::from(state.config.onboarding.mcp_max_grants_per_day);
    let since = Utc::now() - chrono::Duration::hours(24);
    let mut tx = state.db.begin().await.map_err(internal)?;
    // A bearer names a live connection, so one gone mid-call was revoked while the call was made:
    // with nothing left to count against, the grant is not made either.
    let live = sqlx::query("SELECT id FROM mcp_connections WHERE id = $1 FOR UPDATE")
        .bind(connection)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
    if live.is_none() {
        return Err(ToolFailure::Message(
            "This connection was revoked while the call was made; nothing was created".into(),
        ));
    }
    let (created, notified): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE action = 'GRANT_CREATED'), count(*) FILTER (WHERE action = 'GRANT_CEILING_NOTIFIED') \
         FROM mcp_actions WHERE connection_id = $1 AND created_at > $2",
    )
    .bind(connection)
    .bind(since)
    .fetch_one(&mut *tx)
    .await
    .map_err(internal)?;
    if created >= ceiling {
        if notified == 0 {
            sqlx::query("INSERT INTO mcp_actions (id, connection_id, action, created_at) VALUES ($1, $2, 'GRANT_CEILING_NOTIFIED', now())")
                .bind(Uuid::new_v4())
                .bind(connection)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            let name = user.assistant.as_ref().map(|a| a.client_name.clone()).unwrap_or_default();
            let alert = Alert::new(AlertKind::McpGrantCeiling, user.owner_filter()).detail(format!(
                "{name} reached its {ceiling} grants for the day; further grants are refused over MCP"
            ));
            alerts::raise(&mut *tx, &alert).await.map_err(|e| ToolFailure::Internal(e.into()))?;
        }
        tx.commit().await.map_err(internal)?;
        return Err(refusal(
            "grant_ceiling",
            format!(
                "This connection already created {ceiling} grants in the last 24 hours. Further grants are made in the console."
            ),
            in_workspace(applications_url(state), user),
        ));
    }
    let reservation = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO mcp_actions (id, connection_id, action, created_at) VALUES ($1, $2, 'GRANT_CREATED', now())",
    )
    .bind(reservation)
    .bind(connection)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(Some(reservation))
}

/// Gives a reservation back: the grant it was for was refused.
pub async fn release_grant(state: &AppState, reservation: Option<Uuid>) {
    let Some(id) = reservation else { return };
    if let Err(err) = sqlx::query("DELETE FROM mcp_actions WHERE id = $1").bind(id).execute(&state.db).await {
        tracing::warn!("Could not give back a grant reservation: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn a_destination_change_is_what_moves_traffic_and_not_its_spelling() {
        let stored =
            map(json!({"baseUrl": "https://api.example.com", "authType": "BEARER", "headerName": null, "name": "A"}));
        let same =
            map(json!({"baseUrl": "https://API.example.com/ ", "authType": "BEARER", "headerName": "", "name": "B",
            "allowPrivateDestination": false}));
        assert!(destination_changes(&stored, &same).is_empty());
        let moved =
            map(json!({"baseUrl": "https://evil.example.net", "authType": "API_KEY_QUERY", "queryParameter": "k"}));
        assert_eq!(destination_changes(&stored, &moved), vec!["baseUrl", "authType", "queryParameter"]);
    }

    #[test]
    fn only_a_urls_scheme_and_host_are_case_blind() {
        let stored = map(
            json!({"slug": "spotify", "baseUrl": "https://api.example.com/v1", "authType": "API_KEY_HEADER",
            "headerName": "X-Key", "tokenScopes": "read", "connectionScopes": "playlist-read", "graphqlPath": "/graphql"}),
        );
        let spelled = map(
            json!({"slug": "spotify", "baseUrl": "HTTPS://Api.Example.com/v1/", "authType": "API_KEY_HEADER",
            "headerName": "X-Key", "tokenScopes": "read", "connectionScopes": "playlist-read", "graphqlPath": "/graphql/"}),
        );
        assert!(destination_changes(&stored, &spelled).is_empty());
        for (field, value) in [
            ("baseUrl", json!("https://api.example.com/V1")),
            ("baseUrl", json!("https://api.example.com/v1?x=1")),
            ("headerName", json!("x-key")),
            ("slug", json!("Spotify")),
            ("slug", json!("spotify-2")),
            ("tokenScopes", json!("read write")),
            ("connectionScopes", json!("playlist-modify")),
            ("graphqlPath", json!("/GraphQL")),
        ] {
            let mut changed = stored.clone();
            changed.insert(field.into(), value.clone());
            assert_eq!(destination_changes(&stored, &changed), vec![field], "{field} = {value}");
        }
    }

    #[tokio::test]
    async fn an_enrolment_link_carries_a_code_only_when_it_can_be_one() {
        let state = janus_core::testing::state_with(
            janus_core::testing::config(&[("JANUS_CONSOLE_URL", "https://console.example.com/")]),
            janus_core::testing::lazy_pool(),
        );
        assert_eq!(enroll_url(&state, Some("bcdfghjk")), "https://console.example.com/enroll?code=BCDF-GHJK");
        assert_eq!(enroll_url(&state, Some("<script>")), "https://console.example.com/enroll");
        assert_eq!(
            entry_url(&state, Uuid::nil()),
            format!("https://console.example.com/credentials/{}/provide", Uuid::nil())
        );
    }
}
