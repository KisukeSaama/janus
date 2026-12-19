//! TEMPORARY STUB (oauth worktree): the orchestrator moves the accounts crate's `AgentFileService`
//! renderer here at merge time, with exactly this signature. Until then it answers an internal
//! error so the MCP `get_janus_md` tool compiles.

use uuid::Uuid;

use crate::auth::ConsoleUser;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// `AgentFile`: the JANUS.md written for one application.
#[derive(Debug, Clone)]
pub struct AgentFile {
    pub file_name: String,
    pub content: String,
    pub api_count: i64,
}

/// `AgentFileService.render`.
pub async fn render(_state: &AppState, _user: &ConsoleUser, _application_id: Option<Uuid>) -> ApiResult<AgentFile> {
    Err(ApiError::internal(anyhow::anyhow!("agent_file::render is a stub until the accounts crate's renderer is moved into core")))
}
