//! The registry: applications (machine identities, API keys), credentials (OpenBao-backed, OAuth authorisation code flow, expiry), grants.
//!
//! Ported from `io.janus.applications, io.janus.credentials, io.janus.grants`. Routes use the Spring controllers' absolute paths; the server merges
//! this router with every other module's and applies the security chain by path.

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
