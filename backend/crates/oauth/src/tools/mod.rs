//! `McpTools`: what an assistant may do over MCP, and nothing it may not already do in the console.
//!
//! Every tool is a call into the service the console's own handler calls, with the same person
//! signed in: `janus_providers::service` (the catalogue), `janus_registry::applications`,
//! `credentials` and `grants`, and core's `agent_file`. So every rule is the one that already holds,
//! and every change is journalled the same way. What lives here is only what MCP adds: reading the
//! arguments into the console's request records (`args`), patches over the stored record, and the
//! wording of a refusal (`McpServerController.call`).

mod args;
pub mod onboarding;

use std::collections::{BTreeSet, HashMap};

use axum::http::StatusCode;
use janus_core::audit::AuditAction;
use janus_core::auth::{ConsoleUser, DelegationLevel, delegation, delegation_refusal};
use janus_core::error::{ApiError, ErrorCode};
use janus_core::state::AppState;
use janus_providers::Providers;
use janus_providers::service as providers;
use janus_registry::{applications, credentials, grants};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use args::{Kind, Spec, merge, refuse, reject_unknown, with_defaults};

/// Why a tool call did not produce its answer.
#[derive(Debug)]
pub enum ToolFailure {
    /// A refusal the assistant can act on; returned to it verbatim as an error result.
    Message(String),
    /// Anything unexpected: logged by the caller and answered without its message.
    Internal(anyhow::Error),
    /// A guardrail: what an assistant may not do alone. Answered as an error result whose text is
    /// `{"code", "message", "consoleUrl"}`, the code stable and the link where a person can do it.
    Refused { code: &'static str, message: String, console_url: String },
    /// Something only the user can do, at a link their client can open for them: answered as MCP's
    /// URLElicitationRequiredError (-32042), for a client that declared URL elicitation.
    Elicit { elicitation_id: String, url: String, message: String },
}

/// What the console's services refuse with, worded as `McpServerController` words each exception:
/// `IllegalArgumentException` and `NotFoundException` verbatim, `AccessDeniedException` with its
/// reason, `DataIntegrityViolationException` as one sentence, a failed `@Valid` as McpTools listed
/// its violations, and anything else as an internal failure.
impl From<ApiError> for ToolFailure {
    fn from(err: ApiError) -> Self {
        if let Some(errors) = err.errors().filter(|_| err.code() == Some(ErrorCode::ValidationFailed)) {
            let mut violations: Vec<String> =
                errors.iter().map(|(path, message)| format!("{path} {message}")).collect();
            violations.sort();
            return ToolFailure::Message(format!("Invalid arguments: {}", violations.join("; ")));
        }
        match err.status() {
            StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::CONFLICT => {
                ToolFailure::Message(err.detail().unwrap_or_default().to_string())
            }
            StatusCode::FORBIDDEN => {
                // Spring's own refusals say "Access Denied"; a service states its reason.
                let reason = err.cause().map_or_else(|| "Access Denied".to_string(), ToString::to_string);
                ToolFailure::Message(format!("Not permitted for this account: {reason}"))
            }
            _ => ToolFailure::Internal(anyhow::anyhow!("{}", err.body())),
        }
    }
}

/// `ProviderRequest`'s components, in declaration order.
const PROVIDER: Spec = &[
    ("name", Kind::Str),
    ("slug", Kind::Str),
    ("baseUrl", Kind::Str),
    ("enabled", Kind::Bool),
    ("cacheEnabled", Kind::OptBool),
    ("cacheTtlSeconds", Kind::Int),
    ("rateLimitPerMinute", Kind::Int),
    ("rateLimitBurst", Kind::Int),
    ("authType", Kind::Enum),
    ("headerName", Kind::Str),
    ("queryParameter", Kind::Str),
    ("tokenUrl", Kind::Str),
    ("tokenScopes", Kind::Str),
    ("tokenClientAuth", Kind::Enum),
    ("signatureAlgorithm", Kind::Enum),
    ("signatureTemplate", Kind::Str),
    ("signatureEncoding", Kind::Enum),
    ("signatureHeader", Kind::Str),
    ("signatureParameter", Kind::Str),
    ("timestampHeader", Kind::Str),
    ("timestampParameter", Kind::Str),
    ("allowPrivateDestination", Kind::OptBool),
    ("normalizeJson", Kind::OptBool),
    ("jsonArrayPaths", Kind::Str),
    ("connectionAuthorizationUrl", Kind::Str),
    ("connectionTokenUrl", Kind::Str),
    ("connectionScopes", Kind::Str),
    ("connectionClientAuth", Kind::Enum),
    ("clientIdHeader", Kind::Str),
    ("graphqlPath", Kind::Str),
    ("graphqlMaxDepth", Kind::Int),
    ("graphqlMaxAliases", Kind::Int),
];

/// `ApplicationRequest`'s components, in declaration order.
const APPLICATION: Spec =
    &[("name", Kind::Str), ("description", Kind::Str), ("enabled", Kind::Bool), ("allowedOrigins", Kind::StrList)];

/// `GrantRequest`'s components, in declaration order.
const GRANT: Spec = &[
    ("applicationId", Kind::Uuid),
    ("providerId", Kind::Uuid),
    ("credentialId", Kind::Uuid),
    ("enabled", Kind::Bool),
    ("rateLimitPerMinute", Kind::Int),
    ("rateLimitBurst", Kind::Int),
    ("pathPrefix", Kind::Str),
    ("methods", Kind::StrList),
    ("allowAccountIdentity", Kind::OptBool),
    ("graphqlOperations", Kind::StrList),
    ("graphqlRootFields", Kind::StrList),
];

/// The catalogue (`crates/oauth/tools.json`), embedded at build time.
const CATALOGUE: &str = include_str!("../../tools.json");

/// Every tool a handler exists for.
const HANDLERS: &[&str] = &[
    "whoami",
    "list_delegations",
    "act_as",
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
    "request_credential",
    "await_credential",
    "connect_credential",
    "approve_enrollment",
];

/// The tool catalogue (`mcp/tools.json`) and its handlers.
pub struct Tools {
    definitions: Vec<Value>,
    /// What each tool needs of a delegation, while acting for somebody: a reading tool a viewer, a
    /// destructive one a manager, any other an editor; only a standing delegation for the catalogue's
    /// (`"delegated": "role"`), which the caller's own role then decides; `None` for the few that
    /// work whatever the delegation (`"delegated": "always"`), which are how an assistant finds and
    /// leaves one.
    levels: HashMap<String, Option<DelegationLevel>>,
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
        let levels = tools.iter().map(|t| (t["name"].as_str().unwrap_or("").to_string(), needs(t))).collect();
        Ok(Self { definitions, levels })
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
        if let Some(acting) = &user.acting
            && let Some(Some(need)) = self.levels.get(name)
            && !acting.allows(*need)
        {
            let refusal = delegation_refusal(acting);
            return Err(ToolFailure::Message(format!(
                "{}. Call list_delegations to see what you may do, or act_as with 'self' to return to your own account.",
                refusal.detail().unwrap_or_default()
            )));
        }
        match name {
            "whoami" => json_of(&whoami(state, user)),
            "list_delegations" => {
                let accounts: Vec<Value> = delegation::received(&s.db, user.id)
                    .await
                    .map_err(|e| ToolFailure::Internal(e.into()))?
                    .into_iter()
                    .map(|a| json!({"id": a.owner_id, "username": a.username, "displayName": a.display_name, "level": a.level}))
                    .collect();
                json_of(&json!({"you": user.username, "actingFor": acting_for(user), "accounts": accounts}))
            }
            "act_as" => act_as(s, user, &args::string(args, "account", "")).await,
            "list_apis" => {
                let query = args::string(args, "query", "");
                let page = args::integer(args, "page", 0)? as i32;
                let size = args::integer(args, "size", 20)? as i32;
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
            "create_api" => json_of(&providers::create(s, user, create(args, PROVIDER)?).await?),
            "update_api" => {
                let id = args::uuid(args, "id")?;
                let current = providers::get(s, id).await?;
                json_of(&onboarding::update_api(s, user, id, patch(&current, args, PROVIDER)?).await?)
            }
            "delete_api" => {
                onboarding::delete_api(s, user, args::uuid(args, "id")?).await?;
                json_of(&json!({"deleted": true}))
            }
            "ping_api" => json_of(&providers::ping(s, user, args::uuid(args, "id")?).await?),

            "list_apps" => json_of(&json!({"apps": applications::list(s, user).await?})),
            "create_app" => {
                // The key is issued and thrown away here: it exists only as a hash from this point
                // on, and the service fetches its own through an enrolment.
                let issued = applications::create(s, user, create(args, APPLICATION)?).await?;
                let enrollment = onboarding::enrollment_instructions(s, issued.application.id);
                json_of(&json!({
                    "application": issued.application,
                    "apiKey": "Never disclosed over MCP. The service fetches its own key: see enrollment.",
                    "enrollment": enrollment,
                }))
            }
            "update_app" => {
                let id = args::uuid(args, "id")?;
                let current = applications::list(s, user)
                    .await?
                    .into_iter()
                    .find(|a| a.id == id)
                    .ok_or_else(|| refuse("Application not found"))?;
                json_of(&applications::update(s, user, id, patch(&current, args, APPLICATION)?).await?)
            }
            "delete_app" => {
                applications::delete(s, user, args::uuid(args, "id")?).await?;
                json_of(&json!({"deleted": true}))
            }

            "list_credentials" => json_of(&json!({"credentials": credentials::list(s, user).await?})),

            "list_grants" => json_of(&json!({"grants": grants::list(s, user).await?})),
            "create_grant" => {
                let request = create(args, GRANT)?;
                let reservation = onboarding::reserve_grant(s, user).await?;
                match grants::create(s, user, request).await {
                    Ok(grant) => json_of(&grant),
                    Err(err) => {
                        onboarding::release_grant(s, reservation).await;
                        Err(err.into())
                    }
                }
            }
            "update_grant" => {
                let id = args::uuid(args, "id")?;
                let current = grants::list(s, user)
                    .await?
                    .into_iter()
                    .find(|g| g.id == id)
                    .ok_or_else(|| refuse("Grant not found"))?;
                onboarding::guard_binding(s, user, &current, args)?;
                json_of(&grants::update_scope(s, user, id, patch(&current, args, GRANT)?).await?)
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
                let file = janus_core::agent_file::render(s, user, application).await?;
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
            "request_credential" => onboarding::request_credential(s, user, args).await,
            "await_credential" => onboarding::await_credential(s, user, args).await,
            "connect_credential" => onboarding::connect_credential(s, user, args).await,
            "approve_enrollment" => onboarding::approve_enrollment(s, user, args).await,
            other => Err(ToolFailure::Internal(anyhow::anyhow!("no tool {other}"))),
        }
    }
}

/// What a tool asks of a delegation, read from its catalogue entry.
fn needs(tool: &Value) -> Option<DelegationLevel> {
    match tool.get("delegated").and_then(Value::as_str) {
        Some("always") => return None,
        // The catalogue belongs to no workspace: any standing delegation, then the caller's own role.
        Some("role") => return Some(DelegationLevel::Viewer),
        _ => {}
    }
    let flag = |k: &str| tool.get(k).and_then(Value::as_bool).unwrap_or(false);
    Some(if flag("destructive") {
        DelegationLevel::Manager
    } else if flag("readOnly") {
        DelegationLevel::Viewer
    } else {
        DelegationLevel::Editor
    })
}

fn acting_for(user: &ConsoleUser) -> Value {
    match &user.acting {
        None => Value::Null,
        Some(a) => json!({
            "id": a.owner_id,
            "username": a.username,
            "displayName": a.display_name,
            "level": a.level,
            "ended": a.ended(),
        }),
    }
}

/// Switches the connection's workspace. Checked like the console's switch: only to a delegation
/// that stands now, journalled in the owner's activity.
async fn act_as(state: &AppState, user: &ConsoleUser, account: &str) -> Result<Vec<String>, ToolFailure> {
    let internal = |e: sqlx::Error| ToolFailure::Internal(e.into());
    let Some(assistant) = &user.assistant else { return Err(refuse("act_as is for an assistant's connection")) };
    let account = account.trim();
    if account.is_empty() {
        return Err(refuse("Pass the account to act for, or 'self'"));
    }
    let mut switched = user.clone();
    let owner = delegation::owner_named(&state.db, account).await.map_err(internal)?;
    if account.eq_ignore_ascii_case("self") || owner == Some(user.id) {
        crate::mcp::oauth::set_acting_for(state, assistant.connection_id, None).await.map_err(internal)?;
        switched.acting = None;
        return json_of(&whoami(state, &switched));
    }
    let acting = match owner {
        Some(owner) => Some(delegation::resolve(&state.db, user.id, owner).await.map_err(internal)?),
        None => None,
    }
    .filter(|a| !a.ended())
    .ok_or_else(|| {
        refuse(format!("You have no delegated access to {account}; list_delegations lists what you have"))
    })?;
    crate::mcp::oauth::set_acting_for(state, assistant.connection_id, Some(acting.owner_id)).await.map_err(internal)?;
    let level = acting.level.map(DelegationLevel::as_str).unwrap_or_default();
    switched.acting = Some(acting);
    state
        .audit
        .record_admin(Some(&switched), AuditAction::DelegationAssumed, None, Some(level))
        .await
        .map_err(internal)?;
    json_of(&whoami(state, &switched))
}

/// `McpTools.whoami`.
fn whoami(state: &AppState, user: &ConsoleUser) -> Value {
    let mut body = Map::new();
    body.insert("username".into(), json!(user.username));
    body.insert("displayName".into(), json!(user.display_name));
    body.insert("role".into(), json!(user.role.as_str()));
    body.insert("managesApiCatalogue".into(), json!(user.administers()));
    let capabilities = providers::capabilities(&state.ext::<Providers>());
    body.insert("privateDestinations".into(), json!(capabilities.private_destinations));
    if let Some(assistant) = &user.assistant {
        body.insert("assistant".into(), json!(assistant.client_name));
    }
    if user.acting.is_some() {
        body.insert("actingFor".into(), acting_for(user));
    }
    Value::Object(body)
}

/// `McpTools.create`: unknown fields refused, `enabled` defaulted, read into the console's request.
fn create<R: DeserializeOwned>(args: &Map<String, Value>, spec: Spec) -> Result<R, ToolFailure> {
    reject_unknown(args, spec)?;
    args::request(&with_defaults(args), spec)
}

/// `McpTools.patch`: the stored record, read through the same response the console reads, with
/// what was passed laid over it.
fn patch<T: Serialize, R: DeserializeOwned>(
    current: &T,
    args: &Map<String, Value>,
    spec: Spec,
) -> Result<R, ToolFailure> {
    reject_unknown(args, spec)?;
    let stored = serde_json::to_value(current).map_err(|e| ToolFailure::Internal(e.into()))?;
    args::request(&merge(stored, args), spec)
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
