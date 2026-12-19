//! The hook through which the MCP chain turns a bearer token into a [`ConsoleUser`]
//! (`McpBearerFilter` → `McpOAuthService.authenticate`).
//!
//! The oauth crate implements [`BearerAuthenticator`] and installs it during its `init` with
//! [`crate::state::AppState::set_bearer_authenticator`]. Until then every token is refused, which
//! is what a deployment without the MCP module should do.

use std::future::Future;
use std::pin::Pin;

use super::ConsoleUser;
use crate::state::AppState;

pub type BearerFuture<'a> = Pin<Box<dyn Future<Output = anyhow::Result<Option<ConsoleUser>>> + Send + 'a>>;

pub trait BearerAuthenticator: Send + Sync + 'static {
    /// The person (with [`ConsoleUser::assistant`] set) an access token stands for, or `None` when
    /// the token is unknown, expired, revoked, or its account disabled.
    fn authenticate<'a>(&'a self, state: &'a AppState, token: &'a str) -> BearerFuture<'a>;
}

/// Refuses every token.
pub struct NoBearer;

impl BearerAuthenticator for NoBearer {
    fn authenticate<'a>(&'a self, _: &'a AppState, _: &'a str) -> BearerFuture<'a> {
        Box::pin(async { Ok(None) })
    }
}
