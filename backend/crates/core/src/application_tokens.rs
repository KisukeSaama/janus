//! The hook through which the gateway turns an `Authorization: Bearer jnt_…` token (or a
//! `janus.bearer.<token>` WebSocket subprotocol) into the application it was issued to
//! (`ApiKeyAuthenticationFilter.bearer` → `AccessTokenStore.resolve`).
//!
//! The oauth crate owns the token store; it installs a resolver during its `init` with [`install`].
//! The gateway crate calls [`resolve`] before falling back to the static key headers. Until a
//! resolver is installed every token resolves to nothing, which is what a deployment without the
//! token exchange should do.
//!
//! Synchronous on purpose: the store is in memory and the lookup costs no hashing beyond one
//! SHA-256, so the gateway needs neither a throttle nor an await for it.

use std::sync::Arc;

use crate::auth::applications::GatewayPrincipal;
use crate::state::AppState;

pub trait ApplicationTokenResolver: Send + Sync + 'static {
    /// The caller behind a bearer token, or `None` if it is unknown, expired or revoked.
    fn resolve(&self, token: &str) -> Option<GatewayPrincipal>;
}

struct Installed(Arc<dyn ApplicationTokenResolver>);

/// Installs the resolver (replacing any earlier one).
pub fn install(state: &AppState, resolver: Arc<dyn ApplicationTokenResolver>) {
    state.extensions.insert(Installed(resolver));
}

/// `AccessTokenStore.resolve`, through whichever resolver was installed.
pub fn resolve(state: &AppState, token: &str) -> Option<GatewayPrincipal> {
    if token.is_empty() {
        return None;
    }
    state.extensions.get::<Installed>().and_then(|installed| installed.0.resolve(token))
}
