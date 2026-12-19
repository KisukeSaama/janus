//! The gateway: admission, the outbound proxy, caching, rate limits, retries, JSON normalisation, GraphQL (HTTP and WebSocket), traffic admin endpoints.
//!
//! Ported from `io.janus.gateway (and security/ApiKeyAuthenticationFilter)`. Routes use the Spring controllers' absolute paths; the server merges
//! this router with every other module's and applies the security chain by path.

pub mod failure;
pub mod graphql;
pub mod headers;
pub mod media;
pub mod model;
pub mod path;
pub mod redact;
pub mod signing;
pub mod transform;
pub mod util;

use axum::Router;
use janus_core::module::ModuleContext;
use janus_core::state::AppState;

/// Every route this module answers.
pub fn routes() -> Router<AppState> {
    Router::new()
}

/// Runs once at startup, after migrations and before serving: store module state with
/// `ctx.state.extensions.insert(..)`, subscribe to `ctx.state.events`, register jobs on
/// `ctx.scheduler`.
pub fn init(_ctx: &mut ModuleContext) -> anyhow::Result<()> {
    Ok(())
}
