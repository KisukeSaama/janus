//! `McpConsoleController`: the consent screen's endpoints and the list of assistants somebody has
//! let in. Behind the console's session and CSRF protection (admin chain, signed in).

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::routing::{delete, get, post};
use janus_core::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::oauth::{self, ConnectionView, Decision, McpOAuth, Pending};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/mcp/server", get(server))
        .route("/api/admin/mcp/authorizations/{request}", get(describe))
        .route("/api/admin/mcp/authorizations/{request}/approve", post(approve))
        .route("/api/admin/mcp/authorizations/{request}/deny", post(deny))
        .route("/api/admin/mcp/connections", get(connections))
        .route("/api/admin/mcp/connections/{id}", delete(disconnect))
}

/// Where an assistant is pointed, for the console to show and copy.
async fn server(State(state): State<AppState>, _user: ConsoleUser) -> ApiJson<Value> {
    ApiJson(json!({ "url": McpOAuth::from_state(&state).resource() }))
}

async fn describe(
    State(state): State<AppState>,
    _user: ConsoleUser,
    ApiPath(request): ApiPath<String>,
) -> ApiResult<ApiJson<Pending>> {
    Ok(ApiJson(oauth::describe(&state, &request).await?))
}

/// What the person ticked on the consent screen. The body is optional: absent, nothing beyond
/// acting as them is granted.
#[derive(Debug, Default, Deserialize)]
struct Approval {
    #[serde(default)]
    capabilities: Vec<String>,
}

async fn approve(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(request): ApiPath<String>,
    body: Bytes,
) -> ApiResult<ApiJson<Decision>> {
    let approval: Approval = if body.iter().all(u8::is_ascii_whitespace) {
        Approval::default()
    } else {
        janus_core::extract::parse_json(&body)?
    };
    let oauth = McpOAuth::from_state(&state);
    Ok(ApiJson(oauth::approve(&state, &oauth, &user, &request, &approval.capabilities).await?))
}

async fn deny(
    State(state): State<AppState>,
    _user: ConsoleUser,
    ApiPath(request): ApiPath<String>,
) -> ApiResult<ApiJson<Decision>> {
    let oauth = McpOAuth::from_state(&state);
    Ok(ApiJson(oauth::deny(&state, &oauth, &request).await?))
}

async fn connections(State(state): State<AppState>, user: ConsoleUser) -> ApiResult<ApiJson<Vec<ConnectionView>>> {
    Ok(ApiJson(oauth::list(&state, &user).await?))
}

async fn disconnect(State(state): State<AppState>, user: ConsoleUser, ApiPath(id): ApiPath<Uuid>) -> ApiResult<()> {
    oauth::disconnect(&state, &user, id).await
}
