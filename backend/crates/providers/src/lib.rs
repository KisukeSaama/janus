//! Providers (the API catalogue), destination validation, pings.
//!
//! Ported from `io.janus.providers`. Routes use the Spring controllers' absolute paths; the server merges
//! this router with every other module's and applies the security chain by path.
//!
//! Cross-module effects, all published after the transaction committed:
//! - create, update, delete: `RegistryEvent::ProviderChanged { provider_id }`
//!   (`TrafficPolicyRegistry.forgetProvider`)
//! - update: `CredentialChanged` for every credential whose metadata the new contract changed
//! - delete: `GrantChanged` per removed grant and `CredentialChanged` per removed credential
//!   (`forgetGrant`, `forgetCredential`), then `ProviderChanged`
//! - `DELETE /{id}/cache`: [`janus_core::provider_cache::ProviderCachePurger`] when the gateway
//!   installed one (its count is the answer), then `ProviderCachePurged { provider_id }`

pub mod credentials;
pub mod destinations;
pub mod model;
pub mod ping;
pub mod service;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use janus_core::module::ModuleContext;
use janus_core::prelude::*;
use janus_core::state::AppState;

pub use destinations::{DestinationValidator, is_disallowed_address};
use model::{ProviderCapabilities, ProviderPage, ProviderRequest, ProviderResponse};
use ping::{ProviderPing, UpstreamPing};

/// This module's state, stored by [`init`].
pub struct Providers {
    pub destinations: DestinationValidator,
    pub ping: UpstreamPing,
}

impl Providers {
    pub fn new(config: &janus_core::config::Config) -> anyhow::Result<Self> {
        let destinations = DestinationValidator::from_config(&config.gateway);
        let ping = UpstreamPing::new(destinations, config.gateway.connect_timeout, config.gateway.ping_timeout)?;
        Ok(Self { destinations, ping })
    }
}

/// Every route this module answers.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/providers", get(list).post(create))
        .route("/api/admin/providers/capabilities", get(capabilities))
        .route("/api/admin/providers/{id}", put(update).delete(remove))
        .route("/api/admin/providers/{id}/ping", post(ping_provider))
        .route("/api/admin/providers/{id}/cache", delete(purge_cache))
}

/// Stores the validator and the ping clients.
pub fn init(ctx: &mut ModuleContext) -> anyhow::Result<()> {
    let providers = Providers::new(&ctx.state.config)?;
    ctx.state.extensions.insert(providers);
    Ok(())
}

#[derive(Debug, Deserialize)]
struct ListParams {
    q: Option<String>,
    page: Option<String>,
    size: Option<String>,
}

/// `@RequestParam(defaultValue = …) int`: empty is the default, anything else must be a number.
fn int_param(name: &str, value: Option<&str>, default: i32) -> ApiResult<i32> {
    match value.map(str::trim) {
        None | Some("") => Ok(default),
        Some(v) => v.parse().map_err(|_| ApiError::parameter(format!("Parameter '{name}' has an unusable value"))),
    }
}

async fn list(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiQuery(params): ApiQuery<ListParams>,
) -> ApiResult<ApiJson<ProviderPage>> {
    let page = int_param("page", params.page.as_deref(), 0)?;
    let size = int_param("size", params.size.as_deref(), 20)?;
    let page = service::catalog(&state, &user, params.q.as_deref().unwrap_or_default(), page, size).await?;
    Ok(ApiJson(page))
}

/// What this deployment allows a destination to be: configuration, not data.
async fn capabilities(State(state): State<AppState>, _user: ConsoleUser) -> ApiJson<ProviderCapabilities> {
    ApiJson(service::capabilities(&state.ext::<Providers>()))
}

async fn create(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiJson(request): ApiJson<ProviderRequest>,
) -> ApiResult<ApiJson<ProviderResponse>> {
    Ok(ApiJson(service::create(&state, &user, request).await?))
}

async fn update(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<ProviderRequest>,
) -> ApiResult<ApiJson<ProviderResponse>> {
    Ok(ApiJson(service::update(&state, &user, id, request).await?))
}

async fn remove(State(state): State<AppState>, user: ConsoleUser, ApiPath(id): ApiPath<Uuid>) -> ApiResult<StatusCode> {
    service::delete(&state, &user, id).await?;
    Ok(StatusCode::OK)
}

/// A POST rather than a GET: it is not free, and nothing may replay it from a cache.
async fn ping_provider(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<ApiJson<ProviderPing>> {
    Ok(ApiJson(service::ping(&state, &user, id).await?))
}

async fn purge_cache(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<ApiJson<Value>> {
    let purged = service::purge_cache(&state, &user, id).await?;
    Ok(ApiJson(json!({ "purged": purged })))
}
