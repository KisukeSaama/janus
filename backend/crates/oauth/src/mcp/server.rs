//! `McpServerController`: JSON-RPC 2.0 over the Streamable HTTP transport, stateless. Every POST is
//! answered with one JSON body; no `Mcp-Session-Id`, no event stream, GET and DELETE answer 405.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use janus_core::prelude::*;
use serde_json::{Map, Value, json};

use crate::tools::{ToolFailure, Tools};

/// Newest first. An unknown version asked for is answered with the newest.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];

const INSTRUCTIONS: &str = "Janus is a gateway that holds third-party API secrets and proxies calls to those APIs for \
registered apps. You act as the signed-in Janus account that authorised you, with its role. \
APIs (the catalogue) are shared and only administrators change them; apps, credentials and \
grants belong to the account. A working setup is: an API, a credential for it, an app, and a grant \
linking the three. You never handle a secret, and no tool ever returns one: request_credential \
creates the credential and gives you a console link where the user types the value or connects \
their account (never ask them to paste a secret to you, and refuse it if they do); the app's own \
service fetches its key at first boot and logs a user code, which approve_enrollment may approve \
or the user approves in the console. To wire a code repository to Janus, call get_janus_md for \
its app and write the result to JANUS.md. Ask before deleting anything.";

/// MCP 2025-11-25's URLElicitationRequiredError.
pub const URL_ELICITATION_REQUIRED: i64 = -32042;

pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<String>, ToolFailure>> + Send + 'a>>;

/// What the controller needs from the tools; a seam so the protocol can be tested on its own.
pub trait ToolBox: Send + Sync + 'static {
    fn definitions(&self) -> Vec<Value>;
    fn exists(&self, name: &str) -> bool;
    fn call<'a>(
        &'a self,
        state: &'a AppState,
        user: &'a ConsoleUser,
        name: &'a str,
        arguments: &'a Map<String, Value>,
    ) -> ToolFuture<'a>;
}

impl ToolBox for Tools {
    fn definitions(&self) -> Vec<Value> {
        Tools::definitions(self).to_vec()
    }

    fn exists(&self, name: &str) -> bool {
        Tools::exists(self, name)
    }

    fn call<'a>(
        &'a self,
        state: &'a AppState,
        user: &'a ConsoleUser,
        name: &'a str,
        arguments: &'a Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(Tools::call(self, state, user, name, arguments))
    }
}

/// The installed tools, in the state's extensions.
pub struct McpTools(pub Arc<dyn ToolBox>);

pub fn routes() -> Router<AppState> {
    Router::new().route("/mcp", get(not_offered).post(handle).delete(not_offered))
}

/// No stream to open and no session to end.
async fn not_offered() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

async fn handle(
    State(state): State<AppState>,
    user: ConsoleUser,
    headers: HeaderMap,
    ApiJson(body): ApiJson<Value>,
) -> Response {
    let tools = state.ext::<McpTools>();
    let version = headers.get("mcp-protocol-version").and_then(|v| v.to_str().ok());
    dispatch(&state, &user, tools.0.as_ref(), version, body).await
}

/// One JSON-RPC message in, one answer out.
pub async fn dispatch(
    state: &AppState,
    user: &ConsoleUser,
    tools: &dyn ToolBox,
    protocol_version: Option<&str>,
    body: Value,
) -> Response {
    let Value::Object(message) = body else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(error(Value::Null, -32600, "One JSON-RPC message per request; batches are not accepted")),
        )
            .into_response();
    };
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    // A notification, or a response to something this server never asks: acknowledged, not answered.
    let (Some(Value::String(name)), false) = (message.get("method"), id.is_null()) else {
        return StatusCode::ACCEPTED.into_response();
    };
    if let Some(v) = protocol_version
        && name != "initialize"
        && !PROTOCOL_VERSIONS.contains(&v)
    {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(error(id, -32600, &format!("Unsupported MCP-Protocol-Version {v}"))),
        )
            .into_response();
    }
    let empty = Map::new();
    let params = match message.get("params") {
        Some(Value::Object(p)) => p,
        _ => &empty,
    };
    let answer = match name.as_str() {
        "initialize" => {
            remember_client(state, user, params).await;
            result(id, initialize(params))
        }
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({ "tools": tools.definitions() })),
        "tools/call" => call(state, user, tools, id, params).await,
        other => error(id, -32601, &format!("Method not found: {other}")),
    };
    axum::Json(answer).into_response()
}

/// Whether the client can open a link for its user (`capabilities.elicitation.url`, MCP
/// 2025-11-25). A client that declares `elicitation: {}` supports forms only.
pub fn declares_url_elicitation(params: &Map<String, Value>) -> bool {
    params
        .get("capabilities")
        .and_then(|c| c.get("elicitation"))
        .and_then(|e| e.get("url"))
        .is_some_and(Value::is_object)
}

/// Stores what the client declared on its connection: this server keeps no session, so the next
/// request (which may reach another instance) reads it from there. A failure costs the link its
/// nicer form, never the request.
async fn remember_client(state: &AppState, user: &ConsoleUser, params: &Map<String, Value>) {
    let Some(assistant) = &user.assistant else { return };
    let url = declares_url_elicitation(params);
    if let Err(err) = super::oauth::record_client_capabilities(state, assistant.connection_id, url).await {
        tracing::warn!("Could not record what MCP connection {} declares: {err}", assistant.connection_id);
    }
}

fn initialize(params: &Map<String, Value>) -> Value {
    let agreed = match params.get("protocolVersion") {
        Some(Value::String(v)) if PROTOCOL_VERSIONS.contains(&v.as_str()) => v.clone(),
        _ => PROTOCOL_VERSIONS[0].to_string(),
    };
    json!({
        "protocolVersion": agreed,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "janus", "title": "Janus", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

/// Runs one tool. A refusal the model can act on is a tool result marked as an error; only a call
/// that names no tool is a protocol error.
async fn call(
    state: &AppState,
    user: &ConsoleUser,
    tools: &dyn ToolBox,
    id: Value,
    params: &Map<String, Value>,
) -> Value {
    let tool = match params.get("name") {
        Some(Value::String(t)) if tools.exists(t) => t.clone(),
        other => {
            let shown = match other {
                Some(Value::String(s)) => s.clone(),
                None | Some(Value::Null) => "null".into(),
                Some(v) => v.to_string(),
            };
            return error(id, -32602, &format!("Unknown tool: {shown}"));
        }
    };
    let empty = Map::new();
    let arguments = match params.get("arguments") {
        Some(Value::Object(a)) => a,
        _ => &empty,
    };
    match tools.call(state, user, &tool, arguments).await {
        Ok(text) => result(id, content(text, false)),
        Err(ToolFailure::Message(message)) => result(id, content(vec![message], true)),
        Err(ToolFailure::Refused { code, message, console_url }) => {
            let refusal = json!({ "code": code, "message": message, "consoleUrl": console_url });
            result(id, content(vec![refusal.to_string()], true))
        }
        Err(ToolFailure::Elicit { elicitation_id, url, message }) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": URL_ELICITATION_REQUIRED,
                "message": "This request needs the user to open a page first",
                "data": { "elicitations": [{ "mode": "url", "elicitationId": elicitation_id, "url": url, "message": message }] },
            },
        }),
        Err(ToolFailure::Internal(err)) => {
            let correlation = janus_core::context::correlation_id();
            tracing::error!("MCP tool {tool} failed [correlationId={correlation}]: {err:#}");
            result(id, content(vec![format!("The tool failed inside Janus; correlation id {correlation}")], true))
        }
    }
}

fn content(text: Vec<String>, is_error: bool) -> Value {
    let blocks: Vec<Value> = text.into_iter().map(|t| json!({ "type": "text", "text": t })).collect();
    json!({ "content": blocks, "isError": is_error })
}

fn result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Ported from `McpServerControllerTest`.
#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use janus_core::auth::{AccountRole, ActingAssistant};
    use uuid::Uuid;

    struct Fake;

    impl ToolBox for Fake {
        fn definitions(&self) -> Vec<Value> {
            vec![json!({ "name": "whoami" })]
        }
        fn exists(&self, name: &str) -> bool {
            matches!(name, "whoami" | "delete_api" | "explode" | "guarded" | "elicit")
        }
        fn call<'a>(
            &'a self,
            _: &'a AppState,
            _: &'a ConsoleUser,
            name: &'a str,
            _: &'a Map<String, Value>,
        ) -> ToolFuture<'a> {
            Box::pin(async move {
                match name {
                    "whoami" => Ok(vec![r#"{"role":"ADMIN"}"#.to_string()]),
                    "delete_api" => Err(ToolFailure::Message(
                        "Not permitted for this account: Only administrators manage APIs".into(),
                    )),
                    "guarded" => Err(ToolFailure::Refused {
                        code: "grant_ceiling",
                        message: "Enough for today".into(),
                        console_url: "https://console.example.com/registry/applications".into(),
                    }),
                    "elicit" => Err(ToolFailure::Elicit {
                        elicitation_id: "c1".into(),
                        url: "https://console.example.com/credentials/c1/provide".into(),
                        message: "Enter it".into(),
                    }),
                    _ => Err(ToolFailure::Internal(anyhow::anyhow!("connection pool secret detail"))),
                }
            })
        }
    }

    /// Without a connection behind it, so `initialize` has nothing to record and these tests never
    /// reach for the database.
    fn user() -> ConsoleUser {
        let mut user = ConsoleUser::for_assistant(
            Uuid::nil(),
            "ana".into(),
            "Ana".into(),
            AccountRole::Admin,
            ActingAssistant { connection_id: Uuid::nil(), client_name: "test".into() },
        );
        user.assistant = None;
        user
    }

    async fn rpc_with(version: Option<&str>, body: &str) -> (StatusCode, HeaderMap, String) {
        let state = janus_core::testing::state(janus_core::testing::lazy_pool());
        let body: Value = serde_json::from_str(body).unwrap();
        let response = dispatch(&state, &user(), &Fake, version, body).await;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8(bytes.to_vec()).unwrap())
    }

    async fn rpc(body: &str) -> (StatusCode, Value) {
        let (status, _, text) = rpc_with(None, body).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn initialize_agrees_on_a_version_the_client_asked_for() {
        let (status, headers, text) = rpc_with(
            None,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
        )
        .await;
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["id"], 1);
        assert_eq!(body["result"]["protocolVersion"], "2025-06-18");
        assert!(body["result"]["capabilities"]["tools"].is_object());
        assert_eq!(body["result"]["serverInfo"]["name"], "janus");
        assert!(!headers.contains_key("mcp-session-id"));
    }

    #[tokio::test]
    async fn a_guardrail_is_a_tool_error_and_a_link_to_open_is_the_protocols_own_error() {
        let (_, body) = rpc(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"guarded"}}"#).await;
        assert_eq!(body["result"]["isError"], true);
        let refusal: Value = serde_json::from_str(body["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            refusal,
            json!({"code": "grant_ceiling", "message": "Enough for today", "consoleUrl": "https://console.example.com/registry/applications"})
        );
        let (_, body) = rpc(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"elicit"}}"#).await;
        assert_eq!(body["id"], 4);
        assert_eq!(body["error"]["code"], -32042);
        assert_eq!(
            body["error"]["data"]["elicitations"],
            json!([{"mode": "url", "elicitationId": "c1", "url": "https://console.example.com/credentials/c1/provide", "message": "Enter it"}])
        );
    }

    #[test]
    fn url_elicitation_is_what_the_client_declares_and_nothing_less() {
        let declared = |v: Value| declares_url_elicitation(v.as_object().unwrap());
        assert!(declared(json!({"capabilities": {"elicitation": {"form": {}, "url": {}}}})));
        assert!(!declared(json!({"capabilities": {"elicitation": {}}})));
        assert!(!declared(json!({"capabilities": {"elicitation": {"url": true}}})));
        assert!(!declared(json!({})));
    }

    #[tokio::test]
    async fn an_unknown_version_is_answered_with_the_newest() {
        let (_, body) =
            rpc(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#).await;
        assert_eq!(body["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    #[tokio::test]
    async fn a_notification_is_acknowledged_without_a_body() {
        let (status, _, text) = rpc_with(None, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(text, "");
    }

    #[tokio::test]
    async fn tools_are_listed() {
        let (_, body) = rpc(r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#).await;
        assert_eq!(body["id"], "a");
        assert_eq!(body["result"]["tools"][0]["name"], "whoami");
    }

    #[tokio::test]
    async fn a_tool_answers_in_text_blocks() {
        let (_, body) =
            rpc(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"whoami","arguments":{}}}"#).await;
        assert_eq!(body["result"]["isError"], false);
        assert_eq!(body["result"]["content"][0]["type"], "text");
        assert_eq!(body["result"]["content"][0]["text"], r#"{"role":"ADMIN"}"#);
    }

    #[tokio::test]
    async fn a_refusal_is_a_tool_result_marked_as_an_error() {
        let (status, body) = rpc(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"delete_api","arguments":{"id":"x"}}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["isError"], true);
        assert!(body["result"]["content"][0]["text"].as_str().unwrap().contains("Only administrators"));
    }

    #[tokio::test]
    async fn an_unexpected_failure_is_not_quoted() {
        let (_, _, text) =
            rpc_with(None, r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"explode"}}"#).await;
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["result"]["isError"], true);
        assert!(!text.contains("secret"));
    }

    #[tokio::test]
    async fn an_unknown_tool_or_method_is_a_protocol_error() {
        let (_, body) = rpc(r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"format_disk"}}"#).await;
        assert_eq!(body["error"]["code"], -32602);
        assert_eq!(body["error"]["message"], "Unknown tool: format_disk");
        let (_, body) = rpc(r#"{"jsonrpc":"2.0","id":6,"method":"resources/list"}"#).await;
        assert_eq!(body["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn batches_and_unsupported_versions_are_refused() {
        let (status, _) = rpc(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = rpc_with(Some("1999-01-01"), r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, text) = rpc_with(Some("2025-06-18"), r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(text, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
    }

    #[tokio::test]
    async fn there_is_no_stream_to_open() {
        let response = not_offered().await;
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers()[header::ALLOW], "POST");
    }
}
