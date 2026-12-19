//! The registry: applications (machine identities, API keys), credentials (OpenBao-backed, OAuth
//! authorisation code flow, expiry), grants.
//!
//! Ported from `io.janus.applications`, `io.janus.credentials` (administrative side) and
//! `io.janus.grants`. Routes use the Spring controllers' absolute paths; the server merges this
//! router with every other module's and applies the security chain by path.
//!
//! What other modules hold about these records (verified keys, issued tokens, cached grants,
//! upstream tokens, stored responses) is dropped through [`RegistryEvent`]s published after each
//! change commits: `ApplicationChanged`, `GrantChanged`, `CredentialChanged`.
//!
//! [`RegistryEvent`]: janus_core::events::RegistryEvent

pub mod applications;
pub mod credentials;
pub mod grants;
mod support;

use axum::Router;
use janus_core::module::ModuleContext;
use janus_core::state::AppState;

/// Every route this module answers.
pub fn routes() -> Router<AppState> {
    Router::new().merge(applications::routes()).merge(grants::routes()).merge(credentials::routes())
}

/// Registers the sweeps of abandoned authorisations and of unanswered credential requests
/// (`janus.authorization-sweep-millis`).
pub fn init(ctx: &mut ModuleContext) -> anyhow::Result<()> {
    credentials::authorization::warn_if_unconfigured(&ctx.state);
    let state = ctx.state.clone();
    ctx.scheduler.fixed_delay(
        "authorization-sweep",
        std::time::Duration::ZERO,
        ctx.state.config.oauth.authorization_sweep,
        move || {
            let state = state.clone();
            async move {
                credentials::authorization::sweep_expired(&state).await?;
                Ok(())
            }
        },
    );
    // Requests last days, not minutes; the same cadence is ample and keeps one more knob away.
    let state = ctx.state.clone();
    ctx.scheduler.fixed_delay(
        "credential-request-sweep",
        std::time::Duration::ZERO,
        ctx.state.config.oauth.authorization_sweep,
        move || {
            let state = state.clone();
            async move {
                credentials::provision::sweep_expired(&state).await?;
                Ok(())
            }
        },
    );
    Ok(())
}
