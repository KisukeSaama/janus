//! The token exchange (/oauth/token, /oauth/revoke) and MCP (server, OAuth authorisation server, console endpoints, bearer authentication).
//!
//! Ported from `io.janus.oauth, io.janus.mcp`. Routes use the Spring controllers' absolute paths; the server merges
//! this router with every other module's and applies the security chain by path.
//!
//! - `token`: `OAuthTokenController`, `OAuthTokenService`, `AccessTokenStore` (installed as core's
//!   [`janus_core::application_tokens`] resolver, so the gateway accepts these bearer tokens).
//! - `mcp`: `McpOAuthController`, `McpOAuthService`, `McpConsoleController`, `McpBearerFilter`
//!   (installed as core's bearer authenticator) and `McpServerController`.
//! - `tools`: `McpTools`, with the registry operations it needs re-implemented here.
//! - `enrollment`: a service fetching its own key (RFC 8628 device authorization), and the
//!   console's approval of it.

pub mod enrollment;
pub mod mcp;
mod support;
pub mod token;
pub mod tools;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use janus_core::events::RegistryEvent;
use janus_core::module::ModuleContext;
use janus_core::state::AppState;

pub use support::{OAuthError, digest};

/// Every route this module answers.
pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(token::routes())
        .merge(mcp::endpoints::routes())
        .merge(mcp::console::routes())
        .merge(mcp::server::routes())
        .merge(enrollment::console::routes())
}

/// Runs once at startup, after migrations and before serving.
pub fn init(ctx: &mut ModuleContext) -> anyhow::Result<()> {
    let state = ctx.state.clone();

    // The application token store, shared with the gateway through core's resolver hook.
    let store = install_token_store(&state);
    let subscribed = store.clone();
    state.events.subscribe("oauth-access-tokens", move |event| match event {
        // Key rotated, application disabled, deleted or handed over: its tokens go at once.
        RegistryEvent::ApplicationChanged { application_id } => {
            subscribed.revoke_application(*application_id);
        }
        RegistryEvent::RecordsTransferred { from_account, .. } => {
            subscribed.revoke_owner(*from_account);
        }
        // Disabled, deleted, re-roled or re-passworded: its services' bearer tokens go, so a
        // disabled account's services are refused at once rather than when their tokens lapse.
        // A service still enabled exchanges its key again, which reads the account afresh.
        RegistryEvent::AccountChanged { account_id } => {
            subscribed.revoke_owner(*account_id);
        }
        _ => {}
    });

    state.set_bearer_authenticator(Arc::new(mcp::McpBearer));
    let tools = tools::Tools::load()?;
    state.extensions.insert(mcp::server::McpTools(Arc::new(tools)));

    let db = state.db.clone();
    ctx.scheduler.fixed_delay(
        "oauth-refresh-token-sweep",
        Duration::ZERO,
        state.config.oauth.refresh_sweep,
        move || {
            let db = db.clone();
            async move {
                token::service::sweep_expired(&db).await?;
                Ok(())
            }
        },
    );
    let db = state.db.clone();
    ctx.scheduler.fixed_delay("mcp-authorization-sweep", Duration::ZERO, state.config.mcp.sweep, move || {
        let db = db.clone();
        async move {
            mcp::oauth::sweep(&db).await?;
            enrollment::sweep(&db).await?;
            Ok(())
        }
    });
    Ok(())
}

/// Creates the access token store, stores it in the extensions and installs it as the gateway's
/// bearer resolver. Also used by tests that need the store without the rest of `init`.
pub fn install_token_store(state: &AppState) -> Arc<token::store::AccessTokenStore> {
    let store = state.extensions.insert(token::store::AccessTokenStore::new(&state.config.oauth));
    janus_core::application_tokens::install(state, store.clone());
    store
}
