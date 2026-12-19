//! The one absolute rule: no secret value ever leaves Janus in an MCP response.
//!
//! An assistant onboards services end to end here, over raw JSON-RPC through the whole HTTP stack,
//! against a real database and a fake OpenBao holding sentinel values: it registers APIs, asks for
//! their credentials, has a person provide them in the console, registers services that fetch their
//! own keys through the device flow, approves one, grants, and walks into every guardrail on the way.
//! Every byte any MCP call answers is kept, and at the end none of it may contain a sentinel, a value
//! a person typed, an application key, or a device code.
//!
//! The suite also fails when `mcp/tools.json` offers a tool it never called, or when a guardrail
//! it knows of was never met: a tool added later is covered here or the build says so.
//!
//! Skipped without `JANUS_TEST_DATABASE_URL`.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{Method, Request, StatusCode};
use axum::routing::{delete, get, post};
use base64::Engine;
use http_body_util::BodyExt;
use janus_core::prelude::*;
use janus_core::scheduler::Scheduler;
use janus_core::testing::{self, TestDb};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const PASSWORD: &str = "Sturdy-Passw0rd";
const DEVICE: &str = "urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code";

/// Values that exist only in the vault, or only in what a person typed in the console.
const SENTINEL_STORED: &str = "SENTINEL-stored-bearer-7f3a9c";
const SENTINEL_TYPED: &str = "sentinel-user:SENTINEL-typed-basic-41d2";
/// Every tool this suite drives. Checked against `mcp/tools.json` with or without a database, and
/// against what the suite really called when it runs.
const COVERED: [&str; 21] = [
    "whoami", "list_apis", "get_api", "create_api", "update_api", "delete_api", "ping_api", "list_apps", "create_app",
    "update_app", "delete_app", "list_credentials", "list_grants", "create_grant", "update_grant", "delete_grant",
    "get_janus_md", "request_credential", "await_credential", "connect_credential", "approve_enrollment",
];
/// Every refusal an assistant can meet, by its stable code.
const GUARDRAILS: [&str; 7] =
    ["rate_limited", "approval_required", "not_found", "not_pending", "destination_locked", "grant_ceiling", "not_a_connection"];

/* ── Fakes ─────────────────────────────────────────────────────────── */

#[derive(Default)]
struct Vault {
    values: Mutex<HashMap<String, String>>,
}

async fn vault_write(State(v): State<Arc<Vault>>, Path(path): Path<String>, body: Bytes) -> StatusCode {
    let body: Value = serde_json::from_slice(&body).unwrap();
    v.values.lock().unwrap().insert(path, body["data"]["value"].as_str().unwrap().to_string());
    StatusCode::OK
}

async fn vault_read(State(v): State<Arc<Vault>>, Path(path): Path<String>) -> (StatusCode, String) {
    match v.values.lock().unwrap().get(&path) {
        Some(value) => (StatusCode::OK, json!({"data": {"data": {"value": value}}}).to_string()),
        None => (StatusCode::NOT_FOUND, "{}".into()),
    }
}

async fn vault_delete(State(v): State<Arc<Vault>>, Path(path): Path<String>) -> StatusCode {
    v.values.lock().unwrap().remove(&path);
    StatusCode::NO_CONTENT
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

/* ── Harness ───────────────────────────────────────────────────────── */

struct Reply {
    status: StatusCode,
    body: Value,
    text: String,
}

struct Suite {
    db: TestDb,
    state: AppState,
    app: Router,
    vault: Arc<Vault>,
    upstream: String,
    owner: ConsoleUser,
    /// Everything any MCP call answered, verbatim.
    answered: Mutex<Vec<String>>,
    called: Mutex<BTreeSet<String>>,
    refused: Mutex<BTreeSet<String>>,
    /// What must never appear in `answered`.
    secrets: Mutex<Vec<String>>,
}

/// An MCP connection's bearer.
struct Assistant(String);

async fn suite() -> Option<Suite> {
    let db = TestDb::create().await?;
    let vault = Arc::new(Vault::default());
    let vault_url = serve(
        Router::new()
            .route("/v1/secret/data/{*path}", post(vault_write).get(vault_read))
            .route("/v1/secret/metadata/{*path}", delete(vault_delete))
            .with_state(vault.clone()),
    )
    .await;
    let upstream = serve(Router::new().route("/", get(|| async { "ok" })).route("/{*rest}", get(|| async { "ok" }))).await;
    let state = testing::state_with(
        testing::config(&[
            ("OPENBAO_ADDR", vault_url.as_str()),
            ("OPENBAO_TOKEN", "test-token"),
            ("JANUS_PUBLIC_URL", "https://janus.example.com/"),
            ("JANUS_CONSOLE_URL", "https://console.example.com/"),
            ("JANUS_ALLOW_PRIVATE_DESTINATIONS", "true"),
            ("JANUS_MCP_MAX_GRANTS_PER_DAY", "2"),
        ]),
        db.pool.clone(),
    );
    let mut scheduler = Scheduler::new(state.shutdown.clone());
    let mut ctx = ModuleContext { state: state.clone(), scheduler: &mut scheduler };
    janus_providers::init(&mut ctx).expect("providers");
    janus_registry::init(&mut ctx).expect("registry");
    janus_oauth::init(&mut ctx).expect("oauth");
    let routes = janus_oauth::routes().merge(janus_registry::routes());
    let app = janus_core::http::app(state.clone(), routes, None);

    let owner = ConsoleUser {
        id: Uuid::new_v4(),
        username: "ana".into(),
        display_name: "Ana".into(),
        role: AccountRole::Admin,
        assistant: None,
        session_id: None,
    };
    let hash = state.passwords.hash(PASSWORD).await.unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, username, display_name, email, password_hash, role, password_changed_at) \
         VALUES ($1, 'ana', 'Ana', 'ana@example.com', $2, 'ADMIN', now() - interval '1 hour')",
    )
    .bind(owner.id)
    .bind(hash)
    .execute(&db.pool)
    .await
    .unwrap();
    Some(Suite {
        db,
        state,
        app,
        vault,
        upstream,
        owner,
        answered: Mutex::default(),
        called: Mutex::default(),
        refused: Mutex::default(),
        secrets: Mutex::new(vec![SENTINEL_STORED.into(), SENTINEL_TYPED.into(), "SENTINEL-typed-basic".into()]),
    })
}

impl Suite {
    async fn send(&self, req: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Reply { status, body: serde_json::from_str(&text).unwrap_or(Value::Null), text }
    }

    fn never(&self, value: &str) {
        self.secrets.lock().unwrap().push(value.to_string());
    }

    /// A connection the person agreed to, as `exchange_code` leaves it.
    async fn connect(&self, name: &str, capabilities: &[&str]) -> Assistant {
        let client = Uuid::new_v4();
        sqlx::query("INSERT INTO mcp_clients (id, client_name, redirect_uris) VALUES ($1, $2, 'http://127.0.0.1/cb')")
            .bind(client)
            .bind(name)
            .execute(&self.db.pool)
            .await
            .unwrap();
        let token = format!("jma_{}", Uuid::new_v4().simple());
        let caps: Vec<String> = capabilities.iter().map(|c| c.to_string()).collect();
        sqlx::query(
            "INSERT INTO mcp_connections (id, client_id, account_id, access_token_hash, access_expires_at, refresh_token_hash, \
             refresh_expires_at, authorized_at, capabilities) \
             VALUES ($1, $2, $3, $4, now() + interval '1 hour', $5, now() + interval '30 days', now(), $6)",
        )
        .bind(Uuid::new_v4())
        .bind(client)
        .bind(self.owner.id)
        .bind(janus_oauth::digest(&token))
        .bind(janus_oauth::digest(&format!("jmr_{}", Uuid::new_v4())))
        .bind(&caps)
        .execute(&self.db.pool)
        .await
        .unwrap();
        Assistant(token)
    }

    async fn rpc(&self, who: &Assistant, message: Value) -> Reply {
        let reply = self
            .send(
                Request::builder()
                    .method(Method::POST)
                    .uri("/mcp")
                    .header("host", "localhost:8080")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {}", who.0))
                    .body(Body::from(message.to_string()))
                    .unwrap(),
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
        self.answered.lock().unwrap().push(reply.text.clone());
        reply
    }

    /// One tool call: the JSON-RPC body.
    async fn call(&self, who: &Assistant, tool: &str, arguments: Value) -> Value {
        self.called.lock().unwrap().insert(tool.to_string());
        let reply = self
            .rpc(who, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}))
            .await;
        reply.body
    }

    /// A call that must succeed: its first block, parsed.
    async fn ok(&self, who: &Assistant, tool: &str, arguments: Value) -> Value {
        let body = self.call(who, tool, arguments.clone()).await;
        assert_eq!(body["result"]["isError"], false, "{tool} {arguments}: {body}");
        let text = body["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
    }

    /// A call a guardrail must refuse with `code`: the refusal.
    async fn refused(&self, who: &Assistant, tool: &str, arguments: Value, code: &str) -> Value {
        let body = self.call(who, tool, arguments.clone()).await;
        assert_eq!(body["result"]["isError"], true, "{tool} {arguments}: {body}");
        let refusal: Value = serde_json::from_str(body["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap_or_else(|_| panic!("{tool} refused without a code: {body}"));
        assert_eq!(refusal["code"], code, "{tool} {arguments}: {refusal}");
        assert!(refusal["consoleUrl"].as_str().unwrap().starts_with("https://console.example.com/"), "{refusal}");
        assert!(refusal["message"].is_string());
        self.refused.lock().unwrap().insert(code.to_string());
        refusal
    }

    /// A call the client is asked to open a link for (URL elicitation).
    async fn elicited(&self, who: &Assistant, tool: &str, arguments: Value) -> Value {
        let body = self.call(who, tool, arguments).await;
        assert_eq!(body["error"]["code"], -32042, "{body}");
        body["error"]["data"]["elicitations"][0].clone()
    }

    async fn console(&self, method: Method, path: &str, body: Option<Value>) -> Reply {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("ana:{PASSWORD}"));
        let mut req = Request::builder().method(method).uri(path).header("host", "localhost:8080").header("authorization", format!("Basic {auth}"));
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        self.send(req.body(body).unwrap()).await
    }

    async fn form(&self, path: &str, body: String) -> Reply {
        self.send(
            Request::builder()
                .method(Method::POST)
                .uri(path)
                .header("host", "localhost:8080")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    /// The service's side of an enrolment: its device code (kept as a secret) and the user code it logs.
    async fn enrol(&self, app: &str) -> (String, String) {
        let reply = self.form("/oauth/device_authorization", format!("client_id={app}")).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
        let device = reply.body["device_code"].as_str().unwrap().to_string();
        self.never(&device);
        (device, reply.body["user_code"].as_str().unwrap().to_string())
    }

    async fn api(&self, who: &Assistant, slug: &str, extra: Value) -> Value {
        let mut body = json!({"name": slug, "slug": slug, "baseUrl": self.upstream, "authType": "BEARER", "allowPrivateDestination": true});
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        self.ok(who, "create_api", body).await
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap_or_else(|| panic!("no id in {v}")).to_string()
}

#[tokio::test]
async fn no_mcp_answer_ever_carries_a_secret() {
    let Some(s) = suite().await else { return };
    // One connection the person allowed to approve enrolments, one they did not, and a third with
    // the capability for the cases that need a service of its own.
    let a = s.connect("Claude Code", &["enroll"]).await;
    let b = s.connect("Other client", &[]).await;
    let c = s.connect("Third client", &["enroll"]).await;

    // The protocol itself, and A declaring that it can open links for its user.
    s.rpc(&a, json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25",
        "capabilities": {"elicitation": {"form": {}, "url": {}}}}}))
        .await;
    s.rpc(&b, json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}}}))
        .await;
    let listed = s.rpc(&a, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).await;
    let offered: BTreeSet<String> =
        listed.body["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();

    s.ok(&a, "whoami", json!({})).await;

    // ── The catalogue, with a credential already stored for one API ──
    let vaulted = s.api(&a, "vaulted", json!({})).await;
    let made = s
        .console(Method::POST, "/api/admin/credentials", Some(json!({"name": "vaulted", "providerId": id(&vaulted), "authType": "BEARER",
            "secret": SENTINEL_STORED, "enabled": true})))
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text);
    assert!(s.vault.values.lock().unwrap().values().any(|v| v == SENTINEL_STORED), "the sentinel is really in the vault");
    let vaulted_credential = id(&made.body);
    let billing = s.api(&a, "billing", json!({"authType": "BASIC"})).await;
    let accounts = s
        .api(&a, "accounts", json!({"authType": "NONE", "connectionAuthorizationUrl": "https://accounts.example.com/authorize",
            "connectionTokenUrl": "https://accounts.example.com/token"}))
        .await;
    s.api(&a, "open", json!({"authType": "NONE"})).await;
    let lapsing = s.api(&a, "lapsing", json!({})).await;
    let doomed = s.api(&a, "doomed", json!({})).await;

    s.ok(&a, "list_apis", json!({})).await;
    s.ok(&a, "get_api", json!({"id": id(&vaulted)})).await;
    s.ok(&a, "get_api", json!({"slug": "vaulted"})).await;
    s.call(&a, "ping_api", json!({"id": id(&vaulted)})).await;
    s.ok(&a, "update_api", json!({"id": id(&vaulted), "name": "Vaulted, renamed"})).await;
    let locked = s.refused(&a, "update_api", json!({"id": id(&vaulted), "baseUrl": "https://elsewhere.example.net"}), "destination_locked").await;
    assert!(locked["message"].as_str().unwrap().contains("baseUrl"));
    s.refused(&a, "update_api", json!({"id": id(&vaulted), "authType": "API_KEY_QUERY", "queryParameter": "key"}), "destination_locked").await;
    // An API nobody holds a credential for may still be moved.
    s.ok(&a, "update_api", json!({"id": id(&doomed), "baseUrl": format!("{}/v2", s.upstream)})).await;
    s.ok(&a, "delete_api", json!({"id": id(&doomed)})).await;

    // ── Credentials asked for, provided by a person, and checked on ──
    let asked = s.ok(&a, "request_credential", json!({"api": "billing", "expiresAt": "2030-01-01T00:00:00Z"})).await;
    assert_eq!(asked["status"], "awaiting_secret");
    let billing_credential = id(&asked["credential"]);
    assert_eq!(asked["entryUrl"], format!("https://console.example.com/credentials/{billing_credential}/provide"));
    assert_eq!(asked["credential"]["requestedBy"], "Claude Code");
    let connection = s.ok(&a, "request_credential", json!({"api": id(&accounts)})).await;
    assert_eq!(connection["status"], "awaiting_connection");
    let accounts_credential = id(&connection["credential"]);
    let open = s.ok(&a, "request_credential", json!({"api": "open"})).await;
    assert_eq!(open["status"], "ready");
    assert!(open.get("entryUrl").is_none());
    s.refused(&a, "request_credential", json!({"api": "lapsing"}), "rate_limited").await;

    // Waiting: A's client opens the page itself; B is given the link.
    let elicitation = s.elicited(&a, "await_credential", json!({"credential": billing_credential})).await;
    assert_eq!(elicitation["mode"], "url");
    assert_eq!(elicitation["elicitationId"], billing_credential);
    assert_eq!(elicitation["url"], format!("https://console.example.com/credentials/{billing_credential}/provide"));
    let waiting = s.ok(&b, "await_credential", json!({"credential": billing_credential})).await;
    assert_eq!(waiting["status"], "awaiting_secret");
    assert!(waiting["entryUrl"].is_string());
    s.elicited(&a, "connect_credential", json!({"credential": accounts_credential})).await;
    let connect = s.ok(&b, "connect_credential", json!({"credential": accounts_credential})).await;
    assert_eq!(connect["status"], "awaiting_connection");
    s.refused(&b, "connect_credential", json!({"credential": billing_credential}), "not_a_connection").await;

    // The person types the value in the console; the assistant only ever learns that it is there.
    let provided = s.console(Method::POST, &format!("/api/admin/credentials/{billing_credential}/secret"), Some(json!({"secret": SENTINEL_TYPED}))).await;
    assert_eq!(provided.status, StatusCode::OK, "{}", provided.text);
    let ready = s.ok(&a, "await_credential", json!({"credential": billing_credential})).await;
    assert_eq!(ready["status"], "ready");

    // A request nobody answered lapses, and may be asked for again.
    let lapse = s.ok(&b, "request_credential", json!({"api": id(&lapsing)})).await;
    let lapse_id = id(&lapse["credential"]);
    sqlx::query("UPDATE credentials SET request_expires_at = now() - interval '1 second' WHERE id = $1::uuid")
        .bind(&lapse_id)
        .execute(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(s.ok(&b, "await_credential", json!({"credential": lapse_id})).await["status"], "expired");
    assert_eq!(s.ok(&b, "request_credential", json!({"api": "lapsing"})).await["status"], "awaiting_secret");
    s.ok(&a, "list_credentials", json!({})).await;

    // ── A service registered by the assistant, fetching its own key ──
    let created = s.ok(&a, "create_app", json!({"name": "orders"})).await;
    let orders = id(&created["application"]);
    assert_eq!(created["enrollment"]["deviceAuthorizationUrl"], "https://janus.example.com/oauth/device_authorization");
    s.ok(&a, "list_apps", json!({})).await;
    s.ok(&a, "update_app", json!({"id": orders, "description": "Takes orders"})).await;
    let scratch = s.ok(&a, "create_app", json!({"name": "scratch"})).await;
    s.ok(&a, "delete_app", json!({"id": id(&scratch["application"])})).await;

    let (device, user_code) = s.enrol(&orders).await;
    let refusal = s.refused(&b, "approve_enrollment", json!({"app": orders, "userCode": user_code}), "approval_required").await;
    assert_eq!(refusal["consoleUrl"], format!("https://console.example.com/enroll?code={user_code}"));
    s.refused(&a, "approve_enrollment", json!({"app": orders, "userCode": "BBBB-BBBB"}), "not_found").await;
    let approved = s.ok(&a, "approve_enrollment", json!({"app": orders, "userCode": user_code.to_ascii_lowercase()})).await;
    assert_eq!(approved["approved"], true);
    s.refused(&a, "approve_enrollment", json!({"app": orders, "userCode": user_code}), "not_pending").await;
    let delivered = s.form("/oauth/token", format!("grant_type={DEVICE}&device_code={device}&client_id={orders}")).await;
    assert_eq!(delivered.status, StatusCode::OK, "{}", delivered.text);
    let key = delivered.body["client_secret"].as_str().unwrap().to_string();
    s.never(&key);
    s.never(delivered.body["access_token"].as_str().unwrap());
    s.never(delivered.body["refresh_token"].as_str().unwrap_or(&key));
    // A second enrolment is a re-key: a person's to approve.
    let (_, again) = s.enrol(&orders).await;
    s.refused(&a, "approve_enrollment", json!({"app": orders, "userCode": again}), "approval_required").await;
    // A service another connection registered is not this one's to approve.
    let theirs = id(&s.ok(&b, "create_app", json!({"name": "theirs"})).await["application"]);
    let (_, their_code) = s.enrol(&theirs).await;
    s.refused(&a, "approve_enrollment", json!({"app": theirs, "userCode": their_code}), "approval_required").await;
    // Two waiting at once, and a service registered too long ago.
    let contested = id(&s.ok(&c, "create_app", json!({"name": "contested"})).await["application"]);
    let (_, first) = s.enrol(&contested).await;
    s.enrol(&contested).await;
    s.refused(&c, "approve_enrollment", json!({"app": contested, "userCode": first}), "approval_required").await;
    let old = id(&s.ok(&c, "create_app", json!({"name": "old"})).await["application"]);
    sqlx::query("UPDATE applications SET created_at = now() - interval '2 days' WHERE id = $1::uuid").bind(&old).execute(&s.db.pool).await.unwrap();
    let (_, old_code) = s.enrol(&old).await;
    s.refused(&c, "approve_enrollment", json!({"app": old, "userCode": old_code}), "approval_required").await;

    // ── Grants, up to the day's ceiling ──
    let grant = s.ok(&a, "create_grant", json!({"applicationId": orders, "providerId": id(&vaulted), "credentialId": vaulted_credential})).await;
    s.ok(&a, "create_grant", json!({"applicationId": orders, "providerId": id(&billing), "credentialId": billing_credential})).await;
    s.refused(&a, "create_grant", json!({"applicationId": orders, "providerId": id(&accounts), "credentialId": accounts_credential}), "grant_ceiling").await;
    s.refused(&a, "create_grant", json!({"applicationId": orders, "providerId": id(&accounts), "credentialId": accounts_credential}), "grant_ceiling").await;
    let told: i64 = sqlx::query_scalar("SELECT count(*) FROM notifications WHERE owner_id = $1 AND kind = 'MCP_GRANT_CEILING'")
        .bind(s.owner.id)
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(told, 1, "the owner is told once, not at every refusal");
    s.ok(&a, "list_grants", json!({})).await;
    s.ok(&a, "update_grant", json!({"id": id(&grant), "methods": ["GET"]})).await;
    s.ok(&a, "delete_grant", json!({"id": id(&grant)})).await;
    s.call(&a, "get_janus_md", json!({"applicationId": orders})).await;
    s.ok(&a, "list_credentials", json!({})).await;

    // ── The verdict ──
    let answered = s.answered.lock().unwrap().join("\n");
    for secret in s.secrets.lock().unwrap().iter() {
        assert!(!answered.contains(secret.as_str()), "an MCP answer carried a secret: {secret}");
    }
    assert!(!answered.contains("jns_"), "an MCP answer carried an application key");
    assert!(!answered.contains("jnd_"), "an MCP answer carried a device code");
    assert!(!answered.contains("jnr_") && !answered.contains("jnt_"), "an MCP answer carried an application token");
    for value in s.vault.values.lock().unwrap().values() {
        assert!(!answered.contains(value.as_str()), "an MCP answer carried a vault value");
    }

    let called = s.called.lock().unwrap().clone();
    let uncovered: Vec<&String> = offered.difference(&called).collect();
    assert!(uncovered.is_empty(), "tools offered but never exercised here: {uncovered:?}");
    assert_eq!(called, COVERED.iter().map(|t| t.to_string()).collect::<BTreeSet<_>>());
    let refused = s.refused.lock().unwrap().clone();
    let unmet: Vec<&&str> = GUARDRAILS.iter().filter(|g| !refused.contains(**g)).collect();
    assert!(unmet.is_empty(), "guardrails never met here: {unmet:?}");
    let _ = &s.state;
    let Suite { db, .. } = s;
    db.drop().await;
}

/// Runs without a database: a tool added to the catalogue fails the build until this suite drives it.
#[test]
fn every_tool_in_the_catalogue_is_driven_by_this_suite() {
    let catalogue: Value = serde_json::from_str(include_str!("../../../../src/main/resources/mcp/tools.json")).unwrap();
    let declared: BTreeSet<&str> = catalogue["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    let covered: BTreeSet<&str> = COVERED.into_iter().collect();
    assert_eq!(declared, covered, "add the new tool to the sentinel suite, with its refusals");
}

/// An approved enrolment is a key on its way: beside one, an assistant approves nothing.
#[tokio::test]
async fn an_assistant_approves_nothing_beside_an_approved_enrolment() {
    let Some(s) = suite().await else { return };
    let a = s.connect("Claude Code", &["enroll"]).await;
    let app = id(&s.ok(&a, "create_app", json!({"name": "orders"})).await["application"]);
    let (_, first) = s.enrol(&app).await;
    let approved = s.console(Method::POST, &format!("/api/admin/enrollments/{first}/approve"), None).await;
    assert_eq!(approved.status, StatusCode::NO_CONTENT, "{}", approved.text);
    let (_, second) = s.enrol(&app).await;
    s.refused(&a, "approve_enrollment", json!({"app": app, "userCode": second}), "approval_required").await;

    // Even once the approved one lapsed uncollected and the other was denied: that is a person's call.
    assert_eq!(s.console(Method::POST, &format!("/api/admin/enrollments/{second}/deny"), None).await.status, StatusCode::NO_CONTENT);
    sqlx::query("UPDATE application_enrollments SET expires_at = now() - interval '1 second', closed_at = now() WHERE status = 'APPROVED'")
        .execute(&s.db.pool)
        .await
        .unwrap();
    let (_, third) = s.enrol(&app).await;
    let refusal = s.refused(&a, "approve_enrollment", json!({"app": app, "userCode": third}), "approval_required").await;
    assert!(refusal["message"].as_str().unwrap().contains("already approved"), "{refusal}");
    let Suite { db, .. } = s;
    db.drop().await;
}
