//! `McpTools`: what an assistant may do over MCP, and nothing it may not already do in the console.
//!
//! Java called the console's own services. This crate may not depend on the module crates that
//! port them, so the operations the tools need are re-implemented here, against the same tables and
//! with the same rules and audit records. Kept apart from the rest of the crate so it can later be
//! replaced by calls into shared code:
//!
//! - `apps`, for `ApplicationService` list / create / update / delete
//! - `providers`, for `ProviderService` catalog / get / getBySlug / create / update / delete / ping /
//!   capabilities, with `destinations` (`DestinationValidator`, `UpstreamPing`)
//! - `credentials`, for `CredentialService.list`
//! - `grants`, for `GrantService` list / create / update / delete
//! - `get_janus_md` calls core's `agent_file::render` (`AgentFileService.render`).

mod apps;
mod args;
mod credentials;
mod destinations;
mod grants;
mod providers;

use std::collections::BTreeSet;

use axum::http::StatusCode;
use janus_core::auth::ConsoleUser;
use janus_core::state::AppState;
use serde::Serialize;
use serde_json::{Map, Value, json};

use args::{Spec, convert, merge, refuse, reject_unknown, with_defaults};

/// Why a tool call did not produce its answer.
#[derive(Debug)]
pub enum ToolFailure {
    /// A refusal the assistant can act on; returned to it verbatim as an error result.
    Message(String),
    /// Anything unexpected: logged by the caller and answered without its message.
    Internal(anyhow::Error),
}

/// `DataIntegrityViolationException`, as `McpServerController` words it.
const INTEGRITY: &str = "The record is still referenced or conflicts with an existing record";

impl From<sqlx::Error> for ToolFailure {
    fn from(err: sqlx::Error) -> Self {
        if janus_core::error::is_integrity_violation(&err) {
            ToolFailure::Message(INTEGRITY.into())
        } else {
            ToolFailure::Internal(err.into())
        }
    }
}

/// The catalogue, embedded from the Java tree so the two never drift.
const CATALOGUE: &str = include_str!("../../../../../src/main/resources/mcp/tools.json");

/// Every tool a handler exists for.
const HANDLERS: &[&str] = &[
    "whoami",
    "list_apis",
    "get_api",
    "create_api",
    "update_api",
    "delete_api",
    "ping_api",
    "list_apps",
    "create_app",
    "update_app",
    "delete_app",
    "list_credentials",
    "list_grants",
    "create_grant",
    "update_grant",
    "delete_grant",
    "get_janus_md",
];

/// The tool catalogue (`mcp/tools.json`) and its handlers.
pub struct Tools {
    definitions: Vec<Value>,
}

impl Tools {
    /// Reads the catalogue and refuses it when it and the handlers disagree.
    pub fn load() -> anyhow::Result<Self> {
        Self::from_catalogue(CATALOGUE)
    }

    fn from_catalogue(text: &str) -> anyhow::Result<Self> {
        let file: Value = serde_json::from_str(text)?;
        let shapes = file.get("shapes").and_then(Value::as_object).cloned().unwrap_or_default();
        let tools = file.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
        let names: Vec<String> =
            tools.iter().map(|t| t.get("name").and_then(Value::as_str).unwrap_or("").to_string()).collect();
        let declared: BTreeSet<&str> = names.iter().map(String::as_str).collect();
        let handled: BTreeSet<&str> = HANDLERS.iter().copied().collect();
        if declared != handled {
            anyhow::bail!("mcp/tools.json declares {names:?} but handlers exist for {HANDLERS:?}");
        }
        let definitions = tools.iter().map(|t| definition(t, &shapes)).collect::<anyhow::Result<_>>()?;
        Ok(Self { definitions })
    }

    pub fn definitions(&self) -> &[Value] {
        &self.definitions
    }

    pub fn exists(&self, name: &str) -> bool {
        HANDLERS.contains(&name)
    }

    /// Runs one tool as `user`: the text blocks the assistant reads.
    pub async fn call(
        &self,
        state: &AppState,
        user: &ConsoleUser,
        name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Vec<String>, ToolFailure> {
        let args = arguments;
        let s = state;
        match name {
            "whoami" => json_of(&whoami(state, user)),
            "list_apis" => {
                let query = args::string(args, "query", "");
                let page = args::integer(args, "page", 0)?;
                let size = args::integer(args, "size", 20)?;
                json_of(&providers::catalog(s, user, &query, page, size).await?)
            }
            "get_api" => {
                if !args.get("id").is_none_or(Value::is_null) {
                    json_of(&providers::get(s, args::uuid(args, "id")?).await?)
                } else if !args.get("slug").is_none_or(Value::is_null) {
                    json_of(&providers::get_by_slug(s, &args::string(args, "slug", "")).await?)
                } else {
                    Err(refuse("Pass either id or slug"))
                }
            }
            "create_api" => {
                let request = providers::ProviderRequest::from_fields(create(args, providers::SPEC)?)?;
                json_of(&providers::create(s, user, request).await?)
            }
            "update_api" => {
                let id = args::uuid(args, "id")?;
                let current = providers::get(s, id).await?;
                let request = providers::ProviderRequest::from_fields(patch(&current, args, providers::SPEC)?)?;
                json_of(&providers::update(s, user, id, request).await?)
            }
            "delete_api" => {
                providers::delete(s, user, args::uuid(args, "id")?).await?;
                json_of(&json!({"deleted": true}))
            }
            "ping_api" => json_of(&providers::ping(s, user, args::uuid(args, "id")?).await?),

            "list_apps" => json_of(&json!({"apps": apps::list(s, user).await?})),
            "create_app" => {
                // The key is issued and thrown away here: it exists only as a hash from this point
                // on, and the person who needs it issues their own from the console.
                let request = apps::ApplicationRequest::from_fields(&create(args, apps::SPEC)?)?;
                let application = apps::create(s, user, request).await?;
                json_of(&json!({
                    "application": application,
                    "apiKey": "Not disclosed over MCP. Ask the user to open this app in the Janus console, choose \
                               'Rotate key', and store the key as JANUS_API_KEY in the service's secret store.",
                }))
            }
            "update_app" => {
                let id = args::uuid(args, "id")?;
                let current = apps::list(s, user)
                    .await?
                    .into_iter()
                    .find(|a| a.id == id)
                    .ok_or_else(|| refuse("Application not found"))?;
                let request = apps::ApplicationRequest::from_fields(&patch(&current, args, apps::SPEC)?)?;
                json_of(&apps::update(s, user, id, request).await?)
            }
            "delete_app" => {
                apps::delete(s, user, args::uuid(args, "id")?).await?;
                json_of(&json!({"deleted": true}))
            }

            "list_credentials" => json_of(&json!({"credentials": credentials::list(s, user).await?})),

            "list_grants" => json_of(&json!({"grants": grants::list(s, user).await?})),
            "create_grant" => {
                let request = grants::GrantRequest::from_fields(&create(args, grants::SPEC)?)?;
                json_of(&grants::create(s, user, request).await?)
            }
            "update_grant" => {
                let id = args::uuid(args, "id")?;
                let current = grants::list(s, user)
                    .await?
                    .into_iter()
                    .find(|g| g.id == id)
                    .ok_or_else(|| refuse("Grant not found"))?;
                let request = grants::GrantRequest::from_fields(&patch(&current, args, grants::SPEC)?)?;
                json_of(&grants::update(s, user, id, request).await?)
            }
            "delete_grant" => {
                grants::delete(s, user, args::uuid(args, "id")?).await?;
                json_of(&json!({"deleted": true}))
            }

            "get_janus_md" => {
                let application = if args.get("applicationId").is_none_or(Value::is_null) {
                    None
                } else {
                    Some(args::uuid(args, "applicationId")?)
                };
                let file = janus_core::agent_file::render(s, user, application).await.map_err(|err| {
                    match err.status() {
                        StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST => {
                            ToolFailure::Message(err.detail().unwrap_or_default().to_string())
                        }
                        _ => ToolFailure::Internal(anyhow::anyhow!("{}", err.body())),
                    }
                })?;
                // Two blocks rather than one JSON document: the file has to reach the repository
                // exactly as written, and a model copying Markdown out of an escaped JSON string is
                // a model that can get the escaping wrong.
                Ok(vec![
                    format!(
                        "Write the next block verbatim to {name} at the root of the service's repository (it lists \
                         {count} API(s)), then make sure CLAUDE.md or AGENTS.md references it, e.g. with a line \
                         '@{name}'. It contains no secret and is meant to be committed.",
                        name = file.file_name,
                        count = file.api_count
                    ),
                    file.content,
                ])
            }
            other => Err(ToolFailure::Internal(anyhow::anyhow!("no tool {other}"))),
        }
    }
}

/// `McpTools.whoami`.
fn whoami(state: &AppState, user: &ConsoleUser) -> Value {
    let mut body = Map::new();
    body.insert("username".into(), json!(user.username));
    body.insert("displayName".into(), json!(user.display_name));
    body.insert("role".into(), json!(user.role.as_str()));
    body.insert("managesApiCatalogue".into(), json!(user.administers()));
    body.insert("privateDestinations".into(), json!(providers::private_destinations(state)));
    if let Some(assistant) = &user.assistant {
        body.insert("assistant".into(), json!(assistant.client_name));
    }
    Value::Object(body)
}

/// `McpTools.create`: unknown fields refused, `enabled` defaulted, converted.
fn create(args: &Map<String, Value>, spec: Spec) -> Result<args::Fields, ToolFailure> {
    reject_unknown(args, spec)?;
    convert(&with_defaults(args), spec)
}

/// `McpTools.patch`: the stored record with what was passed laid over it.
fn patch<T: Serialize>(current: &T, args: &Map<String, Value>, spec: Spec) -> Result<args::Fields, ToolFailure> {
    reject_unknown(args, spec)?;
    let stored = serde_json::to_value(current).map_err(|e| ToolFailure::Internal(e.into()))?;
    convert(&merge(stored, args), spec)
}

/// `McpTools.json`: one compact block.
fn json_of<T: Serialize>(value: &T) -> Result<Vec<String>, ToolFailure> {
    serde_json::to_string(value).map(|text| vec![text]).map_err(|e| ToolFailure::Internal(e.into()))
}

/// `McpTools.definition`: a declared schema, or one built from a shared shape.
fn definition(tool: &Value, shapes: &Map<String, Value>) -> anyhow::Result<Value> {
    let get = |k: &str| tool.get(k).cloned().unwrap_or(Value::Null);
    let schema = match tool.get("inputSchema") {
        Some(schema) => schema.clone(),
        None => {
            let shape_name = tool.get("shape").and_then(Value::as_str).unwrap_or("");
            let shape = shapes
                .get(shape_name)
                .and_then(Value::as_object)
                .ok_or_else(|| anyhow::anyhow!("mcp/tools.json names an unknown shape {shape_name}"))?;
            let shape_properties = shape.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
            let mut properties = Map::new();
            let mut schema = Map::new();
            schema.insert("type".into(), json!("object"));
            if tool.get("mode").and_then(Value::as_str) == Some("update") {
                properties
                    .insert("id".into(), json!({"type": "string", "format": "uuid", "description": "What to change."}));
                properties.extend(shape_properties);
                schema.insert("required".into(), json!(["id"]));
            } else {
                properties.extend(shape_properties);
                schema.insert("required".into(), shape.get("required").cloned().unwrap_or(Value::Null));
            }
            schema.insert("properties".into(), Value::Object(properties));
            schema.insert("additionalProperties".into(), json!(false));
            Value::Object(schema)
        }
    };
    let flag = |k: &str| tool.get(k).and_then(Value::as_bool).unwrap_or(false);
    let read_only = flag("readOnly");
    let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
    let mut annotations = Map::new();
    annotations.insert("title".into(), get("title"));
    annotations.insert("readOnlyHint".into(), json!(read_only));
    annotations.insert("destructiveHint".into(), json!(flag("destructive")));
    annotations.insert("idempotentHint".into(), json!(read_only || name.starts_with("update_")));
    annotations.insert("openWorldHint".into(), json!(flag("openWorld")));
    let mut definition = Map::new();
    definition.insert("name".into(), get("name"));
    definition.insert("title".into(), get("title"));
    definition.insert("description".into(), get("description"));
    definition.insert("inputSchema".into(), schema);
    definition.insert("annotations".into(), Value::Object(annotations));
    Ok(Value::Object(definition))
}

#[cfg(test)]
mod tests;
