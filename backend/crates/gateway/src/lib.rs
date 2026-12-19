//! The gateway: admission, the outbound proxy, caching, rate limits, retries, JSON normalisation, GraphQL (HTTP and WebSocket), traffic admin endpoints.
//!
//! Ported from `io.janus.gateway (and security/ApiKeyAuthenticationFilter)`. Routes use the Spring controllers' absolute paths; the server merges
//! this router with every other module's and applies the security chain by path.

pub mod admin;
pub mod cache_policy;
pub mod cooldown;
pub mod failure;
pub mod graphql;
pub mod headers;
pub mod media;
pub mod metrics;
pub mod model;
pub mod outbound;
pub mod path;
pub mod proxy;
pub mod redact;
pub mod registry;
pub mod response_cache;
pub mod secrets;
pub mod signing;
pub mod socket;
pub mod streams;
pub mod tokens;
pub mod traffic;
pub mod transform;
pub mod util;

use std::sync::Arc;

use axum::Router;
use axum::routing::{any, delete, get};
use janus_core::events::RegistryEvent;
use janus_core::module::ModuleContext;
use janus_core::provider_cache::ProviderCachePurger;
use janus_core::state::AppState;
use janus_core::upstream_tokens::UpstreamTokenSeeder;

use crate::model::Identity;
use crate::registry::{PgRegistry, Registry};
use crate::secrets::{OpenBaoSecrets, SecretStore};
use crate::traffic::Gateway;

/// Every route this module answers.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/gateway/{slug}", any(proxy::entry))
        .route("/gateway/{slug}/", any(proxy::entry))
        .route("/gateway/{slug}/{*rest}", any(proxy::entry))
        .route("/api/admin/gateway/traffic", get(admin::traffic))
        .route("/api/admin/gateway/cache", delete(admin::purge))
        .route("/actuator/metrics/janus.gateway.requests", get(admin::metric))
}

/// Stores the gateway in the extensions and keeps what it holds in step with the registry.
pub fn init(ctx: &mut ModuleContext) -> anyhow::Result<()> {
    let state = &ctx.state;
    let registry: Arc<dyn Registry> = Arc::new(PgRegistry(state.db.clone()));
    let secrets: Arc<dyn SecretStore> = Arc::new(OpenBaoSecrets(state.openbao.clone()));
    install(state, Gateway::new(&state.config.gateway, registry, secrets));
    Ok(())
}

/// Registers `gateway` and everything that reaches into it; also used by tests.
pub fn install(state: &AppState, gateway: Gateway) -> Arc<Gateway> {
    let gateway = state.extensions.insert(gateway);
    let held = gateway.clone();
    state.events.subscribe("gateway", move |event| on_event(&held, event));
    let held = gateway.clone();
    state.extensions.insert(ProviderCachePurger::new(move |provider_id| held.forget_provider(provider_id)));
    let held = gateway.clone();
    state.extensions.insert(UpstreamTokenSeeder::new(move |seed| {
        held.token_cache.store(
            seed.credential_id,
            Identity::Account,
            &seed.access_token,
            seed.expires_in.map(|d| d.as_secs()),
        );
    }));
    gateway
}

fn on_event(gateway: &Gateway, event: &RegistryEvent) {
    match event {
        RegistryEvent::ProviderChanged { provider_id } | RegistryEvent::ProviderCachePurged { provider_id } => {
            gateway.forget_provider(*provider_id);
        }
        RegistryEvent::GatewayCachePurged => {
            gateway.purge_cache();
        }
        RegistryEvent::CredentialChanged { credential_id, .. } => {
            gateway.forget_credential(*credential_id);
        }
        RegistryEvent::GrantChanged { grant_id, .. } => gateway.forget_grant(*grant_id),
        RegistryEvent::ApplicationChanged { application_id } => gateway.forget_application(*application_id),
        RegistryEvent::AccountChanged { account_id } => gateway.forget_owner(*account_id),
        // Ownership moved: what is cached is keyed by records, not owners, but the grants read
        // into memory carry the old owner's credentials.
        RegistryEvent::RecordsTransferred { .. } => gateway.authorizations.clear(),
        _ => {}
    }
}

