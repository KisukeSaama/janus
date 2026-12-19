//! Shared infrastructure for Janus. Module crates depend on this and, apart from the oauth crate's
//! MCP tools, on nothing else in the workspace; see `backend/ARCHITECTURE.md`.

pub mod agent_file;
pub mod alerts;
pub mod application_tokens;
pub mod audit;
pub mod auth;
pub mod config;
pub mod context;
pub mod db;
pub mod error;
pub mod events;
pub mod extract;
pub mod health;
pub mod http;
pub mod json;
pub mod logging;
pub mod module;
pub mod net_policy;
pub mod openbao;
pub mod provider_cache;
pub mod scheduler;
pub mod state;
pub mod testing;
pub mod upstream_tokens;
pub mod validation;

/// What a module crate usually imports.
pub mod prelude {
    pub use crate::audit::{AuditAction, AuditActor, AuditOutcome, GatewayEvent};
    pub use crate::auth::{AccountRole, ActingAssistant, ConsoleUser};
    pub use crate::error::{ApiError, ApiResult, ErrorCode};
    pub use crate::events::RegistryEvent;
    pub use crate::extract::{ApiForm, ApiJson, ApiPath, ApiQuery};
    pub use crate::http::client_ip::{ClientIp, RequestSecure};
    pub use crate::module::ModuleContext;
    pub use crate::state::AppState;
    pub use crate::validation::Validator;
}
