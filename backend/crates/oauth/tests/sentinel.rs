//! The one absolute rule: no secret value ever leaves Janus in an MCP response.
//!
//! An assistant onboards services end to end here, over raw JSON-RPC through the whole HTTP stack,
//! against a real database and a fake OpenBao holding sentinel values: it registers APIs, asks for
//! their credentials, has a person provide them in the console, registers services that fetch their
//! own keys through the device flow, approves one, grants, and walks into every guardrail on the way.
//! Every byte any MCP call answers is kept, and at the end none of it may contain a sentinel, a value
//! a person typed, an application key, a device code or a token, whether as it is or as it would
//! look once encoded on the way out: base64 (either alphabet, padded or not, at any alignment inside
//! a longer blob, `Basic` included), percent-encoded, or escaped in JSON once or twice.
//!
//! The connections are made as a client makes them: registered, consented to in the console (where
//! the person ticks *enroll* or not), and exchanged for a bearer. What the protocol itself answers
//! around the tools is covered too: the 401 challenge, the discovery documents, and JSON-RPC errors.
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
const REDIRECT: &str = "http://127.0.0.1:33418/callback";
const VERIFIER: &str = "a-verifier-that-is-long-enough-to-satisfy-rfc-7636-rules-0123";

/// Values that exist only in the vault, or only in what a person typed in the console.
const SENTINEL_STORED: &str = "SENTINEL-stored-bearer-7f3a9c";
const SENTINEL_TYPED: &str = "sentinel-user:SENTINEL-typed-basic-41d2";
/// Every tool this suite drives. Checked against `mcp/tools.json` with or without a database, and
/// against what the suite really called when it runs.
const COVERED: [&str; 23] = [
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
/// Every refusal an assistant can meet, by its stable code.
const GUARDRAILS: [&str; 7] = [
    "rate_limited",
    "approval_required",
    "not_found",
    "not_pending",
    "destination_locked",
    "grant_ceiling",
    "not_a_connection",
];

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
    headers: axum::http::HeaderMap,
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
    let upstream =
        serve(Router::new().route("/", get(|| async { "ok" })).route("/{*rest}", get(|| async { "ok" }))).await;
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
        acting: None,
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
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Reply { status, headers, body: serde_json::from_str(&text).unwrap_or(Value::Null), text }
    }

    /// Keeps an answer a client of `/mcp` or of its discovery reads: its headers and its body.
    fn keep(&self, reply: &Reply) {
        let mut kept = String::new();
        for (name, value) in &reply.headers {
            kept.push_str(&format!("{name}: {}\n", String::from_utf8_lossy(value.as_bytes())));
        }
        kept.push_str(&reply.text);
        self.answered.lock().unwrap().push(kept);
    }

    fn never(&self, value: &str) {
        self.secrets.lock().unwrap().push(value.to_string());
    }

    /// A connection made as a client makes one: registered, consented to by the person in the console
    /// with `capabilities` ticked, and exchanged for a bearer.
    async fn connect(&self, name: &str, capabilities: &[&str]) -> Assistant {
        let registered = self
            .send(
                Request::builder()
                    .method(Method::POST)
                    .uri("/oauth/mcp/register")
                    .header("host", "localhost:8080")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"client_name": name, "redirect_uris": [REDIRECT]}).to_string()))
                    .unwrap(),
            )
            .await;
        assert_eq!(registered.status, StatusCode::CREATED, "{}", registered.text);
        self.keep(&registered);
        let client = registered.body["client_id"].as_str().unwrap().to_string();
        let challenge = janus_oauth::mcp::oauth::s256(VERIFIER);
        let asked = self
            .send(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!(
                        "/oauth/mcp/authorize?response_type=code&client_id={client}&redirect_uri=http%3A%2F%2F127.0.0.1%3A33418%2Fcallback\
                         &code_challenge={challenge}&code_challenge_method=S256&state=s1"
                    ))
                    .header("host", "localhost:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(asked.status, StatusCode::FOUND, "{}", asked.text);
        let location = asked.headers["location"].to_str().unwrap().to_string();
        let request = query_param(&location, "request").expect("a consent request");

        // The consent screen offers enroll unticked; the person ticks what they want.
        let offered = self.console(Method::GET, &format!("/api/admin/mcp/authorizations/{request}"), None).await;
        assert_eq!(offered.body["capabilities"], json!([{"name": "enroll"}]), "{}", offered.text);
        let consent = self
            .console(
                Method::POST,
                &format!("/api/admin/mcp/authorizations/{request}/approve"),
                Some(json!({"capabilities": capabilities})),
            )
            .await;
        assert_eq!(consent.status, StatusCode::OK, "{}", consent.text);
        let code = query_param(consent.body["redirectUrl"].as_str().unwrap(), "code").expect("a code");

        let tokens = self
            .form(
                "/oauth/mcp/token",
                format!(
                    "grant_type=authorization_code&code={code}&redirect_uri=http%3A%2F%2F127.0.0.1%3A33418%2Fcallback&client_id={client}\
                     &code_verifier={VERIFIER}"
                ),
            )
            .await;
        assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.text);
        let access = tokens.body["access_token"].as_str().unwrap().to_string();
        self.never(&access);
        if let Some(refresh) = tokens.body["refresh_token"].as_str() {
            self.never(refresh);
        }
        Assistant(access)
    }

    /// Anything posted to `/mcp`, with or without a bearer, kept whatever its status.
    async fn post_mcp(&self, bearer: Option<&str>, body: &str) -> Reply {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("host", "localhost:8080")
            .header("content-type", "application/json");
        if let Some(bearer) = bearer {
            req = req.header("authorization", format!("Bearer {bearer}"));
        }
        let reply = self.send(req.body(Body::from(body.to_string())).unwrap()).await;
        self.keep(&reply);
        reply
    }

    async fn discover(&self, path: &str) -> Value {
        let reply =
            self.send(Request::builder().uri(path).header("host", "localhost:8080").body(Body::empty()).unwrap()).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}: {}", reply.text);
        self.keep(&reply);
        reply.body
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
        self.keep(&reply);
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
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:8080")
            .header("authorization", format!("Basic {auth}"));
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

impl Suite {
    /// An account named `username` that delegated access to ana at `level`. Its identifier.
    async fn delegating_account(&self, username: &str, level: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO accounts (id, username, display_name, email, password_hash, role) \
             VALUES ($1, $2, $2, $2 || '@example.com', '!', 'USER')",
        )
        .bind(id)
        .bind(username)
        .execute(&self.db.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO delegations (owner_id, delegate_id, level) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(self.owner.id)
            .bind(level)
            .execute(&self.db.pool)
            .await
            .unwrap();
        id
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap_or_else(|| panic!("no id in {v}")).to_string()
}

fn query_param(url: &str, name: &str) -> Option<String> {
    url::Url::parse(url).ok()?.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}

/// Every byte not unreserved, as `%XX`, in both cases.
fn percent_encoded(value: &str) -> [String; 2] {
    let encode = |upper: bool| -> String {
        value
            .bytes()
            .map(|b| match b {
                b if b.is_ascii_alphanumeric() || b"-._~".contains(&b) => (b as char).to_string(),
                b if upper => format!("%{b:02X}"),
                b => format!("%{b:02x}"),
            })
            .collect()
    };
    [encode(true), encode(false)]
}

/// What `value` looks like inside any base64 text that encodes it, whatever its alphabet, padding
/// or position: for each of the three alignments, the run of complete groups only its own bytes
/// decide.
fn base64_runs(value: &str) -> Vec<String> {
    use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    let bytes = value.as_bytes();
    let mut runs = Vec::new();
    for offset in 0..3.min(bytes.len()) {
        let tail = &bytes[offset..];
        let whole = &tail[..tail.len() - tail.len() % 3];
        if whole.len() >= 6 {
            runs.push(STANDARD_NO_PAD.encode(whole));
            runs.push(URL_SAFE_NO_PAD.encode(whole));
        }
    }
    runs
}

/// Every spelling of a secret a leak could take on its way out.
fn spellings(secret: &str) -> Vec<String> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    let once = serde_json::to_string(secret).unwrap();
    let twice = serde_json::to_string(&once).unwrap();
    let mut forms = vec![
        secret.to_string(),
        once.trim_matches('"').to_string(),
        twice.trim_matches('"').to_string(),
        STANDARD.encode(secret),
        STANDARD_NO_PAD.encode(secret),
        URL_SAFE.encode(secret),
        URL_SAFE_NO_PAD.encode(secret),
        format!("Basic {}", STANDARD.encode(secret)),
    ];
    forms.extend(percent_encoded(secret));
    forms.extend(base64_runs(secret));
    forms.sort();
    forms.dedup();
    forms
}

#[test]
fn the_leak_matcher_sees_through_every_encoding_it_claims_to() {
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    let secret = SENTINEL_TYPED;
    let carriers = [
        format!("{{\"authorization\":\"Basic {}\"}}", STANDARD.encode(secret)),
        URL_SAFE_NO_PAD.encode(format!("{{\"secret\":\"{secret}\"}}")),
        STANDARD.encode(format!("x{secret}yz")),
        STANDARD.encode(format!("xy{secret}")),
        format!("https://example.com/?s={}", percent_encoded(secret)[0]),
        serde_json::to_string(&serde_json::to_string(&json!({"s": secret})).unwrap()).unwrap(),
    ];
    for carrier in carriers {
        assert!(spellings(secret).iter().any(|form| carrier.contains(form.as_str())), "missed in {carrier}");
    }
    assert!(!spellings(secret).iter().any(|form| "an innocent answer".contains(form.as_str())));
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
    s.rpc(
        &a,
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25",
        "capabilities": {"elicitation": {"form": {}, "url": {}}}}}),
    )
    .await;
    s.rpc(&b, json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}}}))
        .await;
    let listed = s.rpc(&a, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).await;
    let offered: BTreeSet<String> = listed.body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();

    s.ok(&a, "whoami", json!({})).await;

    // ── Around the tools: the challenge, discovery, and the protocol's own errors ──
    let challenged = s.post_mcp(None, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).await;
    assert_eq!(challenged.status, StatusCode::UNAUTHORIZED);
    let challenge = challenged.headers["www-authenticate"].to_str().unwrap();
    assert!(
        challenge.contains("resource_metadata=") && challenge.contains("/.well-known/oauth-protected-resource/mcp"),
        "{challenge}"
    );
    let forged = s.post_mcp(Some("jma_not-a-token"), r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).await;
    assert_eq!(forged.status, StatusCode::UNAUTHORIZED);
    assert!(forged.headers["www-authenticate"].to_str().unwrap().contains("error=\"invalid_token\""));
    let resource = s.discover("/.well-known/oauth-protected-resource/mcp").await;
    assert_eq!(resource["authorization_servers"], json!(["https://janus.example.com"]));
    let server = s.discover("/.well-known/oauth-authorization-server").await;
    assert_eq!(server["token_endpoint"], "https://janus.example.com/oauth/mcp/token");
    s.discover("/.well-known/openid-configuration").await;
    let unknown_tool = s.rpc(&a, json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "read_secret", "arguments": {}}})).await;
    assert_eq!(unknown_tool.body["error"]["code"], -32602, "{}", unknown_tool.text);
    let bad_params =
        s.rpc(&a, json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": 42}})).await;
    assert_eq!(bad_params.body["error"]["code"], -32602, "{}", bad_params.text);
    let unknown_method = s.rpc(&a, json!({"jsonrpc": "2.0", "id": 4, "method": "secrets/read"})).await;
    assert_eq!(unknown_method.body["error"]["code"], -32601, "{}", unknown_method.text);
    let batch = s.post_mcp(Some(&a.0), r#"[{"jsonrpc":"2.0","id":5,"method":"ping"}]"#).await;
    assert_eq!(
        (batch.status, batch.body["error"]["code"].clone()),
        (StatusCode::BAD_REQUEST, json!(-32600)),
        "{}",
        batch.text
    );

    // ── The catalogue, with a credential already stored for one API ──
    let vaulted = s.api(&a, "vaulted", json!({"baseUrl": format!("{}/v1", s.upstream)})).await;
    let made = s
        .console(
            Method::POST,
            "/api/admin/credentials",
            Some(json!({"name": "vaulted", "providerId": id(&vaulted), "authType": "BEARER",
            "secret": SENTINEL_STORED, "enabled": true})),
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text);
    assert!(
        s.vault.values.lock().unwrap().values().any(|v| v == SENTINEL_STORED),
        "the sentinel is really in the vault"
    );
    let vaulted_credential = id(&made.body);
    let billing = s.api(&a, "billing", json!({"authType": "BASIC"})).await;
    let accounts = s
        .api(
            &a,
            "accounts",
            json!({"authType": "NONE", "connectionAuthorizationUrl": "https://accounts.example.com/authorize",
            "connectionTokenUrl": "https://accounts.example.com/token"}),
        )
        .await;
    s.api(&a, "open", json!({"authType": "NONE"})).await;
    let lapsing = s.api(&a, "lapsing", json!({})).await;
    let doomed = s.api(&a, "doomed", json!({})).await;

    s.ok(&a, "list_apis", json!({})).await;
    s.ok(&a, "get_api", json!({"id": id(&vaulted)})).await;
    s.ok(&a, "get_api", json!({"slug": "vaulted"})).await;
    let ping = s.ok(&a, "ping_api", json!({"id": id(&vaulted)})).await;
    assert_eq!((ping["reachable"].clone(), ping["reason"].clone()), (json!(true), json!("ANSWERED")), "{ping}");
    s.ok(&a, "update_api", json!({"id": id(&vaulted), "name": "Vaulted, renamed"})).await;
    let locked = s
        .refused(
            &a,
            "update_api",
            json!({"id": id(&vaulted), "baseUrl": "https://elsewhere.example.net"}),
            "destination_locked",
        )
        .await;
    assert!(locked["message"].as_str().unwrap().contains("baseUrl"));
    s.refused(
        &a,
        "update_api",
        json!({"id": id(&vaulted), "authType": "API_KEY_QUERY", "queryParameter": "key"}),
        "destination_locked",
    )
    .await;
    // A change of case is a change, except in a URL's scheme and host; the slug is what services call.
    s.refused(
        &a,
        "update_api",
        json!({"id": id(&vaulted), "baseUrl": format!("{}/V1", s.upstream)}),
        "destination_locked",
    )
    .await;
    s.refused(&a, "update_api", json!({"id": id(&vaulted), "slug": "vaulted-old"}), "destination_locked").await;
    s.ok(
        &a,
        "update_api",
        json!({"id": id(&vaulted), "baseUrl": format!("{}/v1/", s.upstream.replace("http://", "HTTP://"))}),
    )
    .await;
    // Nor is an API somebody relies on deleted, to be registered again elsewhere.
    s.refused(&a, "delete_api", json!({"id": id(&vaulted)}), "destination_locked").await;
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
    // What an account connection asks the person for is part of where their credential goes.
    s.refused(&a, "update_api", json!({"id": id(&accounts), "connectionScopes": "everything"}), "destination_locked")
        .await;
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
    let provided = s
        .console(
            Method::POST,
            &format!("/api/admin/credentials/{billing_credential}/secret"),
            Some(json!({"secret": SENTINEL_TYPED})),
        )
        .await;
    assert_eq!(provided.status, StatusCode::OK, "{}", provided.text);
    let ready = s.ok(&a, "await_credential", json!({"credential": billing_credential})).await;
    assert_eq!(ready["status"], "ready");
    s.ok(&a, "list_credentials", json!({})).await;
    s.ok(&a, "list_apps", json!({})).await;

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
    let refusal =
        s.refused(&b, "approve_enrollment", json!({"app": orders, "userCode": user_code}), "approval_required").await;
    assert_eq!(refusal["consoleUrl"], format!("https://console.example.com/enroll?code={user_code}"));
    s.refused(&a, "approve_enrollment", json!({"app": orders, "userCode": "BBBB-BBBB"}), "not_found").await;
    let approved =
        s.ok(&a, "approve_enrollment", json!({"app": orders, "userCode": user_code.to_ascii_lowercase()})).await;
    assert_eq!(approved["approved"], true);
    s.refused(&a, "approve_enrollment", json!({"app": orders, "userCode": user_code}), "not_pending").await;
    let delivered =
        s.form("/oauth/token", format!("grant_type={DEVICE}&device_code={device}&client_id={orders}")).await;
    assert_eq!(delivered.status, StatusCode::OK, "{}", delivered.text);
    let key = delivered.body["client_secret"].as_str().unwrap().to_string();
    s.never(&key);
    s.never(delivered.body["access_token"].as_str().unwrap());
    s.never(delivered.body["refresh_token"].as_str().unwrap_or(&key));
    // Read back after the delivery: the service is enrolled, and its key is nowhere in what it says.
    let apps = s.ok(&a, "list_apps", json!({})).await;
    assert!(
        apps["apps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|app| app["id"] == orders.as_str() && app["enrolledAt"].is_string()),
        "{apps}"
    );
    s.ok(&a, "list_credentials", json!({})).await;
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
    sqlx::query("UPDATE applications SET created_at = now() - interval '2 days' WHERE id = $1::uuid")
        .bind(&old)
        .execute(&s.db.pool)
        .await
        .unwrap();
    let (_, old_code) = s.enrol(&old).await;
    s.refused(&c, "approve_enrollment", json!({"app": old, "userCode": old_code}), "approval_required").await;

    // ── Grants, up to the day's ceiling ──
    let grant = s
        .ok(
            &a,
            "create_grant",
            json!({"applicationId": orders, "providerId": id(&vaulted), "credentialId": vaulted_credential}),
        )
        .await;
    s.ok(
        &a,
        "create_grant",
        json!({"applicationId": orders, "providerId": id(&billing), "credentialId": billing_credential}),
    )
    .await;
    s.refused(
        &a,
        "create_grant",
        json!({"applicationId": orders, "providerId": id(&accounts), "credentialId": accounts_credential}),
        "grant_ceiling",
    )
    .await;
    s.refused(
        &a,
        "create_grant",
        json!({"applicationId": orders, "providerId": id(&accounts), "credentialId": accounts_credential}),
        "grant_ceiling",
    )
    .await;
    let told: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notifications WHERE owner_id = $1 AND kind = 'MCP_GRANT_CEILING'")
            .bind(s.owner.id)
            .fetch_one(&s.db.pool)
            .await
            .unwrap();
    assert_eq!(told, 1, "the owner is told once, not at every refusal");
    s.ok(&a, "list_grants", json!({})).await;
    s.ok(&a, "update_grant", json!({"id": id(&grant), "methods": ["GET"]})).await;
    // Moving somebody's grant onto another service is not a change of scope.
    s.refused(&a, "update_grant", json!({"id": id(&grant), "applicationId": theirs}), "approval_required").await;
    s.refused(
        &a,
        "update_grant",
        json!({"id": id(&grant), "providerId": id(&billing), "credentialId": billing_credential}),
        "approval_required",
    )
    .await;
    s.ok(&a, "delete_grant", json!({"id": id(&grant)})).await;
    let md = s.call(&a, "get_janus_md", json!({"applicationId": orders})).await;
    assert_eq!(md["result"]["isError"], false, "{md}");
    let blocks = md["result"]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2, "{md}");
    assert!(blocks[0]["text"].as_str().unwrap().contains("JANUS.md"));
    let file = blocks[1]["text"].as_str().unwrap();
    assert!(file.starts_with("# Janus gateway\n") && file.contains("## Bootstrap") && file.contains(&orders), "{file}");
    s.ok(&a, "list_credentials", json!({})).await;

    // Something breaking inside Janus is answered without what broke.
    sqlx::query("ALTER TABLE application_origins RENAME TO application_origins_away")
        .execute(&s.db.pool)
        .await
        .unwrap();
    let broken = s.call(&a, "list_apps", json!({})).await;
    sqlx::query("ALTER TABLE application_origins_away RENAME TO application_origins")
        .execute(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(broken["result"]["isError"], true, "{broken}");
    let said = broken["result"]["content"][0]["text"].as_str().unwrap();
    assert!(said.starts_with("The tool failed inside Janus; correlation id "), "{said}");
    assert!(!said.contains("application_origins"), "{said}");

    // ── Acting for somebody who delegated access ──
    let bob = s.delegating_account("bob", "EDITOR").await;
    let mine = s.ok(&a, "list_delegations", json!({})).await;
    assert_eq!(mine["accounts"][0]["username"], "bob", "{mine}");
    assert_eq!(mine["accounts"][0]["level"], "EDITOR", "{mine}");
    assert_eq!(mine["actingFor"], Value::Null, "{mine}");
    let refused = s.call(&a, "act_as", json!({"account": "nobody"})).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let me = s.ok(&a, "act_as", json!({"account": "bob"})).await;
    assert_eq!(me["actingFor"]["username"], "bob", "{me}");
    assert_eq!(me["managesApiCatalogue"], true, "an administrator's role travels with them: {me}");
    assert_eq!(s.ok(&a, "list_apps", json!({})).await["apps"], json!([]), "bob's workspace, not ana's");
    let made = s.ok(&a, "create_app", json!({"name": "bobs-orders"})).await;
    let owner: Uuid = sqlx::query_scalar("SELECT owner_id FROM applications WHERE id = $1")
        .bind(Uuid::parse_str(&id(&made["application"])).unwrap())
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(owner, bob, "what a delegate creates belongs to the owner");
    // An editor does not delete.
    let deleting = s.call(&a, "delete_app", json!({"id": id(&made["application"])})).await;
    assert_eq!(deleting["result"]["isError"], true, "{deleting}");
    assert!(deleting["result"]["content"][0]["text"].as_str().unwrap().contains("(EDITOR) does not allow this"));
    let back = s.ok(&a, "act_as", json!({"account": "self"})).await;
    assert!(back.get("actingFor").is_none(), "{back}");
    assert!(!s.ok(&a, "list_apps", json!({})).await["apps"].to_string().contains("bobs-orders"));

    // ── The verdict ──
    let answered = s.answered.lock().unwrap().join("\n");
    let mut secrets = s.secrets.lock().unwrap().clone();
    secrets.extend(s.vault.values.lock().unwrap().values().cloned());
    for secret in &secrets {
        for form in spellings(secret) {
            assert!(!answered.contains(form.as_str()), "an MCP answer carried {secret}, spelled {form}");
        }
    }
    assert!(!answered.contains("jns_"), "an MCP answer carried an application key");
    assert!(!answered.contains("jnd_"), "an MCP answer carried a device code");
    assert!(!answered.contains("jnr_") && !answered.contains("jnt_"), "an MCP answer carried an application token");
    assert!(!answered.contains("jma_") && !answered.contains("jmr_"), "an MCP answer carried an assistant's own token");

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
    let catalogue: Value = serde_json::from_str(include_str!("../tools.json")).unwrap();
    let declared: BTreeSet<&str> =
        catalogue["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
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
    assert_eq!(
        s.console(Method::POST, &format!("/api/admin/enrollments/{second}/deny"), None).await.status,
        StatusCode::NO_CONTENT
    );
    sqlx::query("UPDATE application_enrollments SET expires_at = now() - interval '1 second', closed_at = now() WHERE status = 'APPROVED'")
        .execute(&s.db.pool)
        .await
        .unwrap();
    let (_, third) = s.enrol(&app).await;
    let refusal =
        s.refused(&a, "approve_enrollment", json!({"app": app, "userCode": third}), "approval_required").await;
    assert!(refusal["message"].as_str().unwrap().contains("already approved"), "{refusal}");
    let Suite { db, .. } = s;
    db.drop().await;
}

/// A delegation that ends while an assistant acts under it: every tool is refused, saying so, and
/// nothing falls back to the person's own workspace; a viewer reads and changes nothing.
#[tokio::test]
async fn an_assistant_acting_for_somebody_stops_when_the_delegation_does() {
    let Some(s) = suite().await else { return };
    let a = s.connect("Claude Code", &[]).await;
    let carla = s.delegating_account("carla", "VIEWER").await;
    s.ok(&a, "act_as", json!({"account": carla.to_string()})).await;
    assert_eq!(s.ok(&a, "list_apps", json!({})).await["apps"], json!([]));
    let creating = s.call(&a, "create_app", json!({"name": "nope"})).await;
    assert_eq!(creating["result"]["isError"], true, "{creating}");
    assert!(creating["result"]["content"][0]["text"].as_str().unwrap().contains("(VIEWER)"), "{creating}");

    sqlx::query("DELETE FROM delegations WHERE owner_id = $1").bind(carla).execute(&s.db.pool).await.unwrap();
    let listing = s.call(&a, "list_apps", json!({})).await;
    assert_eq!(listing["result"]["isError"], true, "{listing}");
    assert!(listing["result"]["content"][0]["text"].as_str().unwrap().contains("has ended"), "{listing}");
    let who = s.ok(&a, "whoami", json!({})).await;
    assert_eq!(who["actingFor"]["ended"], true, "{who}");
    s.ok(&a, "act_as", json!({"account": "self"})).await;
    s.ok(&a, "list_apps", json!({})).await;
    let assumed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'DELEGATION_ASSUMED' AND actor_label = 'ana'",
    )
    .bind(carla)
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(assumed, 1, "switching in is journalled in the owner's activity");
    let Suite { db, .. } = s;
    db.drop().await;
}
