//! Accounts (CRUD, transfer of records), settings, and the agent file (JANUS.md).
//!
//! Ported from `io.janus.accounts (AccountAdminController, AccountService, RegistryTransfer), io.janus.settings, io.janus.agents`. Routes use the Spring controllers' absolute paths; the server merges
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
