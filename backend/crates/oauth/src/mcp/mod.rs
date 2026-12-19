//! `io.janus.mcp`: the OAuth authorisation server for MCP clients, the console's consent endpoints,
//! the bearer authentication of `/mcp`, and the JSON-RPC endpoint itself.

pub mod console;
pub mod endpoints;
pub mod oauth;
pub mod server;

use janus_core::auth::ConsoleUser;
use janus_core::auth::bearer::{BearerAuthenticator, BearerFuture};
use janus_core::state::AppState;

/// `McpBearerFilter`: an MCP access token becomes the person it acts for, with the assistant beside
/// them. The Origin check and the challenge are core's MCP chain.
pub struct McpBearer;

impl BearerAuthenticator for McpBearer {
    fn authenticate<'a>(&'a self, state: &'a AppState, token: &'a str) -> BearerFuture<'a> {
        Box::pin(async move {
            let user: Option<ConsoleUser> = oauth::authenticate(state, token).await?;
            Ok(user)
        })
    }
}
