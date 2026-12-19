//! `GET /api/admin/agent-file` (`AgentFileController`): `JANUS.md` for one of the caller's services.
//! The renderer is core's (`janus_core::agent_file`), shared with the MCP tool `get_janus_md`.

use axum::extract::State;
use janus_core::agent_file::{self, AgentFile};
use janus_core::prelude::*;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderQuery {
    /// Read as text so that an empty value means "none", as Spring's UUID conversion has it.
    application_id: Option<String>,
}

pub async fn render_handler(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiQuery(query): ApiQuery<RenderQuery>,
) -> ApiResult<ApiJson<AgentFile>> {
    let application_id = match query.application_id.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(raw) => Some(
            Uuid::parse_str(raw)
                .map_err(|_| ApiError::parameter("Parameter 'applicationId' has an unusable value"))?,
        ),
    };
    Ok(ApiJson(agent_file::render(&state, &user, application_id).await?))
}
