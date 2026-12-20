//! Accounts (CRUD, transfer of records), delegated access, settings, and the agent file (JANUS.md).
//!
//! Ported from `io.janus.accounts` (`AccountAdminController`, `AccountService`, `RegistryTransfer`),
//! `io.janus.settings` and `io.janus.agents`. Sessions, sign-in, the bootstrap account and the
//! console principal are core's. Routes use the Spring controllers' absolute paths; the server
//! merges this router with every other module's and applies the security chain by path.

pub mod accounts;
pub mod agents;
pub mod delegations;
pub mod settings;

use axum::Router;
use axum::routing::{delete, get, post, put};
use janus_core::module::ModuleContext;
use janus_core::state::AppState;

/// Every route this module answers.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/accounts", get(accounts::list).post(accounts::create))
        .route("/api/admin/accounts/{id}", put(accounts::update).delete(accounts::delete))
        .route("/api/admin/accounts/{id}/transfer", post(accounts::transfer))
        .route("/api/admin/settings", get(settings::current).put(settings::update))
        .route("/api/admin/agent-file", get(agents::render_handler))
        .route("/api/admin/delegations", get(delegations::list).post(delegations::grant))
        .route("/api/admin/delegations/{id}", put(delegations::update).delete(delegations::revoke))
        .route("/api/admin/delegations/received/{id}", delete(delegations::leave))
}

/// Nothing to set up: the module keeps no state of its own and holds no derived data.
pub fn init(_ctx: &mut ModuleContext) -> anyhow::Result<()> {
    Ok(())
}
