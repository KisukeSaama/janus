//! The registry end to end, through the real HTTP stack, against a migrated database of its own,
//! a fake OpenBao and a fake provider token endpoint. Each test skips without
//! `JANUS_TEST_DATABASE_URL`.
//!
//! Ports `ApplicationAdminControllerTest`, `GrantAdminControllerTest`, `CredentialServiceTest`,
//! `CredentialAuthorizationServiceTest`, `CredentialAuthorizationControllerTest` and
//! `AuthorizationStateIT`: the Java versions mocked the repositories, these use the database.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::{delete, get, post};
use base64::Engine;
use http_body_util::BodyExt;
use janus_core::prelude::*;
use janus_core::testing::{self, TestDb};
use janus_registry::credentials::authorization;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const PASSWORD: &str = "Sturdy-Passw0rd";

// ------------------------------------------------------------------ fakes

#[derive(Default)]
struct Vault {
    values: Mutex<HashMap<String, String>>,
    writes: Mutex<Vec<(String, String)>>,
    deletes: Mutex<Vec<String>>,
    calls: AtomicUsize,
    down: AtomicBool,
}

async fn vault_write(State(v): State<Arc<Vault>>, Path(path): Path<String>, body: Bytes) -> StatusCode {
    v.calls.fetch_add(1, Ordering::SeqCst);
    if v.down.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    let body: Value = serde_json::from_slice(&body).unwrap();
    let value = body["data"]["value"].as_str().unwrap().to_string();
    v.values.lock().unwrap().insert(path.clone(), value.clone());
    v.writes.lock().unwrap().push((path, value));
    StatusCode::OK
}

async fn vault_read(State(v): State<Arc<Vault>>, Path(path): Path<String>) -> (StatusCode, String) {
    v.calls.fetch_add(1, Ordering::SeqCst);
    match v.values.lock().unwrap().get(&path) {
        Some(value) if !v.down.load(Ordering::SeqCst) => {
            (StatusCode::OK, json!({"data": {"data": {"value": value}}}).to_string())
        }
        _ => (StatusCode::NOT_FOUND, "{}".into()),
    }
}

async fn vault_delete(State(v): State<Arc<Vault>>, Path(path): Path<String>) -> StatusCode {
    v.calls.fetch_add(1, Ordering::SeqCst);
    if v.down.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    v.values.lock().unwrap().remove(&path);
    v.deletes.lock().unwrap().push(path);
    StatusCode::NO_CONTENT
}

/// What the provider's token endpoint answers next, and what it was sent.
#[derive(Default)]
struct TokenEndpoint {
    answers: Mutex<Vec<(StatusCode, String)>>,
    sent: Mutex<Vec<(HeaderMap, String)>>,
}

async fn token(
    State(t): State<Arc<TokenEndpoint>>,
    headers: HeaderMap,
    body: String,
) -> (StatusCode, [(&'static str, &'static str); 1], String) {
    t.sent.lock().unwrap().push((headers, body));
    let next = t.answers.lock().unwrap().pop().unwrap_or((StatusCode::OK, "{}".into()));
    (next.0, [("content-type", "application/json")], next.1)
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

// ------------------------------------------------------------------ harness

struct Env {
    db: TestDb,
    state: AppState,
    app: Router,
    vault: Arc<Vault>,
    tokens: Arc<TokenEndpoint>,
    token_url: String,
    ana: Uuid,
    events: Arc<Mutex<Vec<RegistryEvent>>>,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
    body: Value,
}

async fn env() -> Option<Env> {
    let db = TestDb::create().await?;
    let vault = Arc::new(Vault::default());
    let vault_url = serve(
        Router::new()
            .route("/v1/secret/data/{*path}", post(vault_write).get(vault_read))
            .route("/v1/secret/metadata/{*path}", delete(vault_delete))
            .with_state(vault.clone()),
    )
    .await;
    let tokens = Arc::new(TokenEndpoint::default());
    let token_base = serve(
        Router::new().route("/token", post(token)).route("/health", get(|| async { "ok" })).with_state(tokens.clone()),
    )
    .await;
    let state = testing::state_with(
        testing::config(&[
            ("OPENBAO_ADDR", vault_url.as_str()),
            ("OPENBAO_TOKEN", "test-token"),
            ("JANUS_PUBLIC_URL", "https://janus.example.com/"),
            ("JANUS_CONSOLE_URL", "https://console.example.com/"),
        ]),
        db.pool.clone(),
    );
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    state.events.subscribe("test", move |e| seen.lock().unwrap().push(e.clone()));
    let hash = state.passwords.hash(PASSWORD).await.unwrap();
    let mut ids = Vec::new();
    for name in ["ana", "bob"] {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO accounts (id, username, display_name, email, password_hash, role) VALUES ($1, $2, $2, $3, $4, 'USER')",
        )
        .bind(id)
        .bind(name)
        .bind(format!("{name}@example.com"))
        .bind(&hash)
        .execute(&db.pool)
        .await
        .unwrap();
        ids.push(id);
    }
    let app = janus_core::http::app(state.clone(), janus_registry::routes(), None);
    Some(Env { db, state, app, vault, tokens, token_url: format!("{token_base}/token"), ana: ids[0], events })
}

impl Env {
    async fn send(&self, user: &str, method: Method, path: &str, body: Option<Value>) -> Reply {
        let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{PASSWORD}")));
        let mut req =
            Request::builder().method(method).uri(path).header("host", "localhost:8080").header("authorization", auth);
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        self.raw(req.body(body).unwrap()).await
    }

    async fn raw(&self, req: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).to_string();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply { status, headers, text, body }
    }

    async fn get(&self, user: &str, path: &str) -> Reply {
        self.send(user, Method::GET, path, None).await
    }
    async fn post(&self, user: &str, path: &str, body: Value) -> Reply {
        self.send(user, Method::POST, path, Some(body)).await
    }
    async fn put(&self, user: &str, path: &str, body: Value) -> Reply {
        self.send(user, Method::PUT, path, Some(body)).await
    }
    async fn delete(&self, user: &str, path: &str) -> Reply {
        self.send(user, Method::DELETE, path, None).await
    }

    fn user(&self, id: Uuid, name: &str) -> ConsoleUser {
        ConsoleUser {
            id,
            username: name.into(),
            display_name: name.into(),
            role: AccountRole::User,
            assistant: None,
            session_id: None,
            acting: None,
        }
    }

    /// A provider row; `connection` adds an account connection at the fake token endpoint.
    async fn provider(&self, slug: &str, auth_type: &str, connection: bool, graphql: bool) -> Uuid {
        let id = Uuid::new_v4();
        let (token_url, scopes) = if auth_type == "OAUTH2_CLIENT_CREDENTIALS" {
            (Some(self.token_url.clone()), None::<String>)
        } else {
            (None, None)
        };
        let header = (auth_type == "API_KEY_HEADER").then(|| "X-Api-Key".to_string());
        sqlx::query(
            "INSERT INTO providers (id, name, slug, base_url, auth_type, header_name, token_url, token_scopes, token_client_auth, \
             connection_authorization_url, connection_token_url, connection_scopes, connection_client_auth, graphql_path) \
             VALUES ($1, $2, $3, 'https://api.example.com', $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        )
        .bind(id)
        .bind(format!("{slug} API"))
        .bind(slug)
        .bind(auth_type)
        .bind(header)
        .bind(&token_url)
        .bind(scopes)
        .bind(token_url.as_ref().map(|_| "BASIC"))
        .bind(connection.then_some("https://accounts.example.com/authorize"))
        .bind(connection.then(|| self.token_url.clone()))
        .bind(connection.then_some("playlist-read-private"))
        .bind(connection.then_some("BASIC"))
        .bind(graphql.then_some("/graphql"))
        .execute(&self.db.pool)
        .await
        .unwrap();
        id
    }

    async fn audit(&self, action: &str) -> Vec<(String, Option<String>, Option<String>)> {
        sqlx::query_as("SELECT actor_type, actor_id, detail FROM audit_events WHERE action = $1 ORDER BY occurred_at")
            .bind(action)
            .fetch_all(&self.db.pool)
            .await
            .unwrap()
    }

    fn take_events(&self) -> Vec<RegistryEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    async fn app_for(&self, user: &str, name: &str) -> Value {
        let r = self.post(user, "/api/admin/applications", json!({"name": name, "enabled": true})).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text);
        r.body["application"].clone()
    }

    async fn credential_for(&self, user: &str, provider: Uuid, auth: &str, secret: Option<&str>) -> Value {
        let r = self
            .post(
                user,
                "/api/admin/credentials",
                json!({"name": "x", "providerId": provider, "authType": auth, "secret": secret, "enabled": true}),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text);
        r.body.clone()
    }
}

fn assert_problem(r: &Reply, status: u16, code: &str) {
    assert_eq!(r.status.as_u16(), status, "{}", r.text);
    assert_eq!(r.body["code"], code, "{}", r.text);
    assert_eq!(r.headers["x-janus-error"], code);
}

// ------------------------------------------------------------------ applications

#[tokio::test]
async fn applications_issue_a_one_time_key_and_never_return_its_hash() {
    let Some(e) = env().await else { return };
    let r = e
        .post("ana", "/api/admin/applications", json!({"name": " orders ", "description": "Orders service", "enabled": true, "allowedOrigins": ["https://shop.example.com"]}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.body["apiKey"].as_str().unwrap().starts_with("jns_"));
    assert_eq!(r.body["application"]["name"], "orders");
    assert_eq!(r.body["application"]["allowedOrigins"], json!(["https://shop.example.com"]));
    // The response to a create carries its timestamps.
    assert!(r.body["application"]["createdAt"].is_string());
    assert!(r.body["application"]["apiKeyRotatedAt"].is_string());
    // Made in the console, and never enrolled: a key shown once on this screen is not an enrolment.
    assert_eq!(r.body["application"]["createdVia"], "console");
    assert!(r.body["application"]["enrolledAt"].is_null());
    assert!(!r.text.contains("apiKeyHash") && !r.text.contains("$2"));
    let id: Uuid = r.body["application"]["id"].as_str().unwrap().parse().unwrap();
    let key = r.body["apiKey"].as_str().unwrap();
    let principal = janus_core::auth::applications::authenticate_application(
        &e.state.db,
        &e.state.passwords,
        &e.state.api_keys,
        id,
        key,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(principal.owner_id, e.ana);
    let audit = e.audit("APPLICATION_CREATED").await;
    assert_eq!(audit, vec![("ADMIN".into(), Some(e.ana.to_string()), Some(id.to_string()))]);

    // A second service of the same name is refused before anything is written.
    let r = e.post("ana", "/api/admin/applications", json!({"name": "orders", "enabled": true})).await;
    assert_problem(&r, 400, "bad_request");
    assert_eq!(r.body["detail"], "You already have a service with that name");
    // Somebody else may use the same name.
    e.app_for("bob", "orders").await;
    e.db.drop().await;
}

#[tokio::test]
async fn applications_refuse_what_cannot_be_read() {
    let Some(e) = env().await else { return };
    let r = e.post("ana", "/api/admin/applications", json!({"name": "  ", "enabled": true})).await;
    assert_problem(&r, 400, "validation_failed");
    assert_eq!(r.body["errors"]["name"], "must not be blank");
    let r = e.post("ana", "/api/admin/applications", json!({"name": "x"})).await;
    assert_eq!(r.body["errors"]["enabled"], "is required");
    let r = e
        .post(
            "ana",
            "/api/admin/applications",
            json!({"name": "x", "enabled": true, "allowedOrigins": ["https://x/path"]}),
        )
        .await;
    assert_problem(&r, 400, "bad_request");
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/admin/applications")
        .header("host", "localhost:8080")
        .header("content-type", "application/json")
        .header(
            "authorization",
            format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("ana:{PASSWORD}"))),
        )
        .body(Body::from("{"))
        .unwrap();
    assert_problem(&e.raw(req).await, 400, "malformed_body");
    let r = e.delete("ana", "/api/admin/applications/not-a-uuid").await;
    assert_problem(&r, 400, "validation_failed");
    let r = e.delete("ana", &format!("/api/admin/applications/{}", Uuid::new_v4())).await;
    assert_problem(&r, 404, "not_found");
    assert_eq!(r.body["detail"], "Application not found");
    e.db.drop().await;
}

#[tokio::test]
async fn a_service_belonging_to_somebody_else_reads_as_not_found() {
    let Some(e) = env().await else { return };
    let theirs = e.app_for("bob", "theirs").await;
    let path = format!("/api/admin/applications/{}", theirs["id"].as_str().unwrap());
    assert_problem(&e.delete("ana", &path).await, 404, "not_found");
    assert_problem(&e.put("ana", &path, json!({"name": "stolen", "enabled": true})).await, 404, "not_found");
    assert_problem(&e.post("ana", &format!("{path}/rotate-key"), json!({})).await, 404, "not_found");
    // The listing is always scoped to the caller.
    e.app_for("ana", "mine").await;
    let r = e.get("ana", "/api/admin/applications").await;
    assert_eq!(r.body.as_array().unwrap().len(), 1);
    assert_eq!(r.body[0]["name"], "mine");
    assert_eq!(e.get("bob", "/api/admin/applications").await.body[0]["name"], "theirs");
    e.db.drop().await;
}

#[tokio::test]
async fn a_change_to_a_service_reaches_a_key_already_verified() {
    let Some(e) = env().await else { return };
    let r = e
        .post(
            "ana",
            "/api/admin/applications",
            json!({"name": "orders", "enabled": true, "allowedOrigins": ["https://a.example.com"]}),
        )
        .await;
    let id: Uuid = r.body["application"]["id"].as_str().unwrap().parse().unwrap();
    let key = r.body["apiKey"].as_str().unwrap().to_string();
    let auth = || {
        let (state, key) = (e.state.clone(), key.clone());
        async move {
            janus_core::auth::applications::authenticate_application(
                &state.db,
                &state.passwords,
                &state.api_keys,
                id,
                &key,
            )
            .await
            .unwrap()
        }
    };
    let origins =
        |p: &janus_core::auth::applications::GatewayPrincipal| p.allowed_origins.iter().cloned().collect::<Vec<_>>();
    // Verified once, then answered from memory.
    assert_eq!(origins(&auth().await.unwrap()), vec!["https://a.example.com"]);
    assert!(auth().await.is_some());

    let path = format!("/api/admin/applications/{id}");
    let r = e
        .put("ana", &path, json!({"name": "orders", "enabled": true, "allowedOrigins": ["https://b.example.com"]}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(origins(&auth().await.unwrap()), vec!["https://b.example.com"]);

    let r = e.put("ana", &path, json!({"name": "renamed", "enabled": true, "allowedOrigins": []})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let principal = auth().await.unwrap();
    assert_eq!(principal.application_name, "renamed");
    assert!(principal.allowed_origins.is_empty());

    let r = e.put("ana", &path, json!({"name": "renamed", "enabled": false})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(auth().await.is_none(), "a disabled service is refused on the next call");

    e.put("ana", &path, json!({"name": "renamed", "enabled": true})).await;
    assert!(auth().await.is_some());
    assert_eq!(e.delete("ana", &path).await.status, StatusCode::OK);
    assert!(auth().await.is_none(), "a deleted service is refused on the next call");
    e.db.drop().await;
}

#[tokio::test]
async fn rotating_a_key_issues_a_new_one_and_takes_back_the_old() {
    let Some(e) = env().await else { return };
    let r = e.post("ana", "/api/admin/applications", json!({"name": "orders", "enabled": true})).await;
    let id: Uuid = r.body["application"]["id"].as_str().unwrap().parse().unwrap();
    let old_key = r.body["apiKey"].as_str().unwrap().to_string();
    let auth = |key: String| {
        let state = e.state.clone();
        async move {
            janus_core::auth::applications::authenticate_application(
                &state.db,
                &state.passwords,
                &state.api_keys,
                id,
                &key,
            )
            .await
            .unwrap()
        }
    };
    assert!(auth(old_key.clone()).await.is_some());
    sqlx::query(
        "INSERT INTO application_refresh_tokens (id, application_id, token_hash, family_id, expires_at) VALUES ($1, $2, $3, $1, now() + interval '1 day')",
    )
    .bind(Uuid::new_v4())
    .bind(id)
    .bind("a".repeat(64))
    .execute(&e.db.pool)
    .await
    .unwrap();
    e.take_events();

    let r = e.post("ana", &format!("/api/admin/applications/{id}/rotate-key"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let new_key = r.body["apiKey"].as_str().unwrap().to_string();
    assert!(new_key.starts_with("jns_") && new_key != old_key);
    assert!(auth(old_key).await.is_none(), "the cached old key must not survive a rotation");
    assert!(auth(new_key).await.is_some());
    let refresh: i64 =
        sqlx::query_scalar("SELECT count(*) FROM application_refresh_tokens").fetch_one(&e.db.pool).await.unwrap();
    assert_eq!(refresh, 0);
    assert_eq!(e.take_events(), vec![RegistryEvent::ApplicationChanged { application_id: id }]);
    assert_eq!(e.audit("APPLICATION_KEY_ROTATED").await.len(), 1);
    e.db.drop().await;
}

#[tokio::test]
async fn updating_an_application_drops_what_was_held_about_it() {
    let Some(e) = env().await else { return };
    let app = e.app_for("ana", "orders").await;
    let id: Uuid = app["id"].as_str().unwrap().parse().unwrap();
    e.take_events();
    let r = e
        .put("ana", &format!("/api/admin/applications/{id}"), json!({"name": "orders", "enabled": false, "allowedOrigins": ["https://b.example.com", "https://a.example.com"]}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["enabled"], false);
    assert_eq!(r.body["allowedOrigins"], json!(["https://b.example.com", "https://a.example.com"]));
    assert_eq!(e.take_events(), vec![RegistryEvent::ApplicationChanged { application_id: id }]);
    let listed = e.get("ana", "/api/admin/applications").await;
    assert_eq!(listed.body[0]["allowedOrigins"].as_array().unwrap().len(), 2);
    // Renaming onto another of one's own services is a conflict.
    e.app_for("ana", "billing").await;
    let r = e.put("ana", &format!("/api/admin/applications/{id}"), json!({"name": "billing", "enabled": true})).await;
    assert_problem(&r, 409, "conflict");

    let r = e.delete("ana", &format!("/api/admin/applications/{id}")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text.is_empty());
    assert_eq!(e.get("ana", "/api/admin/applications").await.body.as_array().unwrap().len(), 1);
    e.db.drop().await;
}

// ------------------------------------------------------------------ grants

#[tokio::test]
async fn a_grant_ties_three_records_together_and_reads_back_what_it_saved() {
    let Some(e) = env().await else { return };
    let app = e.app_for("ana", "orders").await;
    let provider = e.provider("billing", "BEARER", false, false).await;
    let credential = e.credential_for("ana", provider, "BEARER", Some("sk_live")).await;
    let body =
        json!({"applicationId": app["id"], "providerId": provider, "credentialId": credential["id"], "enabled": true});
    e.take_events();
    let r = e.post("ana", "/api/admin/grants", body.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["applicationName"], "orders");
    assert_eq!(r.body["providerName"], "billing API");
    assert_eq!(r.body["credentialName"], "billing");
    assert_eq!(r.body["methods"], json!([]));
    assert_eq!(r.body["allowAccountIdentity"], true);
    assert_eq!(r.body["graphqlOperations"], json!([]));
    assert!(r.body.get("pathPrefix").is_none());
    assert_eq!(r.body["rateLimitPerMinute"], 0);
    let id = r.body["id"].as_str().unwrap().to_string();
    assert!(matches!(e.take_events()[..], [RegistryEvent::GrantChanged { .. }]));
    // The same pair twice is a conflict.
    assert_problem(&e.post("ana", "/api/admin/grants", body.clone()).await, 409, "conflict");

    let mut narrowed = body.clone();
    narrowed["pathPrefix"] = json!("library/sections/");
    narrowed["methods"] = json!(["delete", "get"]);
    narrowed["allowAccountIdentity"] = json!(false);
    narrowed["rateLimitPerMinute"] = json!(60);
    narrowed["rateLimitBurst"] = json!(10);
    let r = e.put("ana", &format!("/api/admin/grants/{id}"), narrowed.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["pathPrefix"], "/library/sections");
    assert_eq!(r.body["methods"], json!(["GET", "DELETE"]));
    assert_eq!(r.body["allowAccountIdentity"], false);
    assert_eq!(r.body["rateLimitBurst"], 10);
    let listed = e.get("ana", "/api/admin/grants").await;
    assert_eq!(listed.body.as_array().unwrap().len(), 1);
    assert_eq!(listed.body[0]["methods"], json!(["GET", "DELETE"]));
    assert_eq!(e.get("bob", "/api/admin/grants").await.body, json!([]));

    // A GraphQL ceiling on an API that has no GraphQL endpoint is refused where it is written.
    narrowed["graphqlOperations"] = json!(["QUERY"]);
    let r = e.put("ana", &format!("/api/admin/grants/{id}"), narrowed.clone()).await;
    assert_problem(&r, 400, "bad_request");
    assert!(r.body["detail"].as_str().unwrap().contains("no GraphQL endpoint"));
    narrowed["graphqlOperations"] = json!([]);
    narrowed["methods"] = json!(["TRACE"]);
    let r = e.put("ana", &format!("/api/admin/grants/{id}"), narrowed).await;
    assert_eq!(r.body["detail"], "'TRACE' is not a method the gateway forwards");

    assert_problem(&e.delete("bob", &format!("/api/admin/grants/{id}")).await, 404, "not_found");
    assert_eq!(e.delete("ana", &format!("/api/admin/grants/{id}")).await.status, StatusCode::OK);
    assert_eq!(e.audit("GRANT_CREATED").await.len(), 1);
    assert_eq!(e.audit("GRANT_UPDATED").await.len(), 1);
    assert_eq!(e.audit("GRANT_DELETED").await.len(), 1);
    e.db.drop().await;
}

#[tokio::test]
async fn a_grant_on_a_graphql_api_may_narrow_its_operations() {
    let Some(e) = env().await else { return };
    let app = e.app_for("ana", "dash").await;
    let provider = e.provider("github", "BEARER", false, true).await;
    let credential = e.credential_for("ana", provider, "BEARER", Some("ghp")).await;
    let r = e
        .post(
            "ana",
            "/api/admin/grants",
            json!({"applicationId": app["id"], "providerId": provider, "credentialId": credential["id"], "enabled": true,
                   "graphqlOperations": ["subscription", "QUERY"], "graphqlRootFields": ["viewer", "repository"]}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["graphqlOperations"], json!(["QUERY", "SUBSCRIPTION"]));
    assert_eq!(r.body["graphqlRootFields"], json!(["repository", "viewer"]));
    e.db.drop().await;
}

#[tokio::test]
async fn grants_refuse_records_that_are_not_the_callers() {
    let Some(e) = env().await else { return };
    let app = e.app_for("ana", "orders").await;
    let provider = e.provider("billing", "BEARER", false, false).await;
    let mine = e.credential_for("ana", provider, "BEARER", Some("a")).await;
    let theirs = e.credential_for("bob", provider, "BEARER", Some("b")).await;
    let other = e.provider("other", "BEARER", false, false).await;
    let other_credential = e.credential_for("ana", other, "BEARER", Some("c")).await;
    let grant = |application: &Value, credential: &Value, provider: Uuid| json!({"applicationId": application, "providerId": provider, "credentialId": credential, "enabled": true});
    let r = e.post("ana", "/api/admin/grants", grant(&json!(Uuid::new_v4()), &mine["id"], provider)).await;
    assert_eq!(r.body["detail"], "Application not found");
    let r = e.post("ana", "/api/admin/grants", grant(&app["id"], &theirs["id"], provider)).await;
    assert_eq!(r.body["detail"], "Credential not found");
    let r = e.post("ana", "/api/admin/grants", grant(&app["id"], &mine["id"], Uuid::new_v4())).await;
    assert_eq!(r.body["detail"], "Provider not found");
    let r = e.post("ana", "/api/admin/grants", grant(&app["id"], &other_credential["id"], provider)).await;
    assert_problem(&r, 400, "bad_request");
    assert_eq!(r.body["detail"], "Credential belongs to a different provider");
    let mut burst = grant(&app["id"], &mine["id"], provider);
    burst["rateLimitPerMinute"] = json!(0);
    burst["rateLimitBurst"] = json!(10);
    assert_problem(&e.post("ana", "/api/admin/grants", burst).await, 400, "bad_request");
    let r = e.post("ana", "/api/admin/grants", json!({"enabled": true})).await;
    assert_eq!(r.body["errors"]["applicationId"], "must not be null");
    e.db.drop().await;
}

/// One journal line about a service, as the gateway (or anything else) would have written it.
async fn journalled(e: &Env, owner: Uuid, application: &Value, provider: Option<Uuid>, action: &str, at: &str) {
    sqlx::query(
        "INSERT INTO audit_events (id, occurred_at, actor_type, actor_id, owner_id, action, outcome, provider_id, \
         request_method, request_path, status_code, correlation_id) \
         VALUES ($1, $2::timestamptz, 'APPLICATION', $3, $4, $5, 'SUCCESS', $6, 'GET', '/v1/x', 200, 'c')",
    )
    .bind(Uuid::new_v4())
    .bind(at)
    .bind(application.as_str().unwrap())
    .bind(owner)
    .bind(action)
    .bind(provider)
    .execute(&e.db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_lists_say_when_a_service_last_called_and_only_to_its_owner() {
    let Some(e) = env().await else { return };
    let bob: Uuid =
        sqlx::query_scalar("SELECT id FROM accounts WHERE username = 'bob'").fetch_one(&e.db.pool).await.unwrap();
    let (orders, mailer, idle) =
        (e.app_for("ana", "orders").await, e.app_for("ana", "mailer").await, e.app_for("ana", "idle").await);
    let billing = e.provider("billing", "BEARER", false, false).await;
    let mail = e.provider("mail", "BEARER", false, false).await;
    let billing_key = e.credential_for("ana", billing, "BEARER", Some("a")).await;
    let mail_key = e.credential_for("ana", mail, "BEARER", Some("b")).await;
    let mut grants = std::collections::HashMap::new();
    for (name, app, provider, credential) in [
        ("orders-billing", &orders, billing, &billing_key),
        ("orders-mail", &orders, mail, &mail_key),
        ("mailer-mail", &mailer, mail, &mail_key),
    ] {
        let body = json!({"applicationId": app["id"], "providerId": provider, "credentialId": credential["id"], "enabled": true});
        let r = e.post("ana", "/api/admin/grants", body).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text);
        // What a change answers is the record; only the lists say when it was last used.
        assert!(r.body.get("lastCallAt").is_none());
        grants.insert(r.body["id"].as_str().unwrap().to_string(), name);
    }
    assert!(orders.get("lastCallAt").is_none());

    // Before any call, "never" is a value, not an absence.
    let r = e.get("ana", "/api/admin/applications").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.body.as_array().unwrap().iter().all(|a| a.get("lastCallAt") == Some(&Value::Null)), "{}", r.text);
    let r = e.get("ana", "/api/admin/grants").await;
    assert!(r.body.as_array().unwrap().iter().all(|g| g.get("lastCallAt") == Some(&Value::Null)), "{}", r.text);

    let call = "GATEWAY_REQUEST";
    journalled(&e, e.ana, &orders["id"], Some(billing), call, "2026-08-01T05:00:00Z").await;
    journalled(&e, e.ana, &orders["id"], Some(billing), call, "2026-08-01T07:00:00Z").await;
    journalled(&e, e.ana, &orders["id"], Some(billing), call, "2026-08-01T06:00:00Z").await;
    // A call that reached no API counts for the service and for none of its grants.
    journalled(&e, e.ana, &orders["id"], None, call, "2026-08-01T07:30:00Z").await;
    journalled(&e, e.ana, &mailer["id"], Some(mail), call, "2026-08-01T06:30:00Z").await;
    // An API that has since left the catalogue was called all the same.
    journalled(&e, e.ana, &mailer["id"], Some(Uuid::new_v4()), call, "2026-08-01T06:45:00Z").await;
    // Not calls: something else journalled about a service, later than every call.
    journalled(&e, e.ana, &idle["id"], None, "ENROLLMENT_REQUESTED", "2026-08-01T09:00:00Z").await;
    journalled(&e, e.ana, &orders["id"], Some(mail), "ENROLLMENT_REQUESTED", "2026-08-01T09:00:00Z").await;
    journalled(&e, e.ana, &mailer["id"], None, "ENROLLMENT_REQUESTED", "2026-08-01T09:00:00Z").await;
    // Not ana's: the same service and API in somebody else's journal, later still.
    journalled(&e, bob, &orders["id"], Some(billing), call, "2026-08-01T10:00:00Z").await;
    journalled(&e, bob, &orders["id"], Some(mail), call, "2026-08-01T10:00:00Z").await;
    journalled(&e, bob, &idle["id"], None, call, "2026-08-01T10:00:00Z").await;

    let r = e.get("ana", "/api/admin/applications").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let last = |name: &str| {
        let found = r.body.as_array().unwrap().iter().find(|a| a["name"] == name).unwrap();
        found["lastCallAt"].clone()
    };
    assert_eq!(last("orders"), "2026-08-01T07:30:00Z");
    assert_eq!(last("mailer"), "2026-08-01T06:45:00Z");
    assert_eq!(last("idle"), Value::Null);
    // The record itself is unchanged beside it.
    let listed = r.body.as_array().unwrap().iter().find(|a| a["name"] == "orders").unwrap();
    for (field, value) in orders.as_object().unwrap() {
        assert_eq!(&listed[field], value, "{field}");
    }

    let r = e.get("ana", "/api/admin/grants").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let last: std::collections::HashMap<&str, Value> = r
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|g| (grants[g["id"].as_str().unwrap()], g["lastCallAt"].clone()))
        .collect();
    assert_eq!(last["orders-billing"], "2026-08-01T07:00:00Z");
    assert_eq!(last["orders-mail"], Value::Null);
    assert_eq!(last["mailer-mail"], "2026-08-01T06:30:00Z");

    // Somebody else's lists carry their own services and their own calls, and nothing of ana's.
    let theirs = e.app_for("bob", "orders").await;
    journalled(&e, bob, &theirs["id"], None, call, "2026-08-01T08:00:00Z").await;
    journalled(&e, e.ana, &theirs["id"], None, call, "2026-08-01T11:00:00Z").await;
    let r = e.get("bob", "/api/admin/applications").await;
    assert_eq!(r.body.as_array().unwrap().len(), 1, "{}", r.text);
    assert_eq!(r.body[0]["id"], theirs["id"]);
    assert_eq!(r.body[0]["lastCallAt"], "2026-08-01T08:00:00Z");
    assert!(!r.text.contains("07:30:00") && !r.text.contains("mailer"), "{}", r.text);
    assert_eq!(e.get("bob", "/api/admin/grants").await.text, "[]");

    // What the MCP tools answer from is the plain list, which says nothing about traffic.
    let plain = janus_registry::applications::list(&e.state, &e.user(e.ana, "ana")).await.unwrap();
    assert!(!serde_json::to_string(&plain).unwrap().contains("lastCallAt"));
    let plain = janus_registry::grants::list(&e.state, &e.user(e.ana, "ana")).await.unwrap();
    assert!(!serde_json::to_string(&plain).unwrap().contains("lastCallAt"));
    e.db.drop().await;
}

// ------------------------------------------------------------------ credentials

#[tokio::test]
async fn an_open_api_is_registered_without_anything_reaching_openbao() {
    let Some(e) = env().await else { return };
    let provider = e.provider("pokeapi", "NONE", false, false).await;
    let r = e.credential_for("ana", provider, "NONE", None).await;
    assert_eq!(r["authType"], "NONE");
    assert!(r.get("secretRef").is_none());
    assert_eq!(r["name"], "pokeapi");
    assert_eq!(e.vault.calls.load(Ordering::SeqCst), 0);
    // Taking a secret it would never send is refused.
    let r = e
        .post(
            "bob",
            "/api/admin/credentials",
            json!({"name": "x", "providerId": provider, "authType": "NONE", "secret": "abc", "enabled": true}),
        )
        .await;
    assert_eq!(r.body["detail"], "This API does not accept credentials");
    // One activation per API and account.
    let r = e
        .post(
            "ana",
            "/api/admin/credentials",
            json!({"name": "x", "providerId": provider, "authType": "NONE", "enabled": true}),
        )
        .await;
    assert_eq!(r.body["detail"], "This API is already active on your account");

    // Deleting it stores no value of its own, but an open API's account connection keeps its
    // client and the account's refresh token beside the base path, so those are destroyed too.
    let listed = e.get("ana", "/api/admin/credentials").await.body[0].clone();
    let id = r_id(&listed);
    assert_eq!(e.delete("ana", &format!("/api/admin/credentials/{id}")).await.status, StatusCode::OK);
    let destroyed = wait_for_deletes(&e, 3).await;
    assert_eq!(destroyed.len(), 3, "{destroyed:?}");
    assert!(destroyed.iter().any(|p| p.ends_with("/refresh")), "{destroyed:?}");
    assert!(destroyed.iter().any(|p| p.ends_with("/connection")), "{destroyed:?}");
    e.db.drop().await;
}

/// The vault deletions recorded so far, once at least `count` arrived or a second went by.
async fn wait_for_deletes(e: &Env, count: usize) -> Vec<String> {
    for _ in 0..50 {
        if e.vault.deletes.lock().unwrap().len() >= count {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    e.vault.deletes.lock().unwrap().clone()
}

fn r_id(v: &Value) -> Uuid {
    v["id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn every_other_strategy_refuses_to_be_created_without_its_value() {
    let Some(e) = env().await else { return };
    let provider = e.provider("billing", "BEARER", false, false).await;
    let r = e
        .post(
            "ana",
            "/api/admin/credentials",
            json!({"name": "x", "providerId": provider, "authType": "BEARER", "enabled": true}),
        )
        .await;
    assert_problem(&r, 400, "bad_request");
    assert_eq!(r.body["detail"], "Credentials are required to activate this API");
    assert_eq!(e.vault.calls.load(Ordering::SeqCst), 0);
    let basic = e.provider("basic", "BASIC", false, false).await;
    let r = e
        .post(
            "ana",
            "/api/admin/credentials",
            json!({"name": "x", "providerId": basic, "authType": "BASIC", "secret": "no-colon", "enabled": true}),
        )
        .await;
    assert_eq!(r.body["detail"], "Credentials must be supplied as identifier:secret");
    let r = e
        .post(
            "ana",
            "/api/admin/credentials",
            json!({"name": "x", "providerId": provider, "authType": "NOPE", "enabled": true}),
        )
        .await;
    assert_eq!(r.body["errors"]["authType"], "has an unusable value");

    // Stored, and only ever referenced.
    let created = e
        .post("ana", "/api/admin/credentials", json!({"name": "x", "providerId": provider, "authType": "BEARER", "secret": "sk_live_1", "enabled": true, "expiresAt": "2027-01-01T00:00:00Z"}))
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text);
    let path = created.body["secretRef"].as_str().unwrap().strip_prefix("openbao://").unwrap().to_string();
    assert!(path.starts_with("janus/billing/"));
    assert_eq!(created.body["expiresAt"], "2027-01-01T00:00:00Z");
    assert!(!created.text.contains("sk_live_1"));
    assert_eq!(e.vault.writes.lock().unwrap().clone(), vec![(path, "sk_live_1".to_string())]);
    e.db.drop().await;
}

#[tokio::test]
async fn a_credential_request_cannot_change_the_apis_strategy_and_a_changed_one_requires_reprovisioning() {
    let Some(e) = env().await else { return };
    let provider = e.provider("pokeapi", "NONE", false, false).await;
    let id = r_id(&e.credential_for("ana", provider, "NONE", None).await);
    let path = format!("/api/admin/credentials/{id}");
    let r =
        e.put("ana", &path, json!({"name": "x", "providerId": provider, "authType": "BEARER", "enabled": true})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["authType"], "NONE");
    assert_eq!(e.vault.calls.load(Ordering::SeqCst), 0);
    let r = e
        .put("ana", &path, json!({"name": "x", "providerId": Uuid::new_v4(), "authType": "NONE", "enabled": true}))
        .await;
    assert_eq!(r.body["detail"], "Credential provider cannot be changed; create a separate credential");

    // The administrator changes the contract; the activation is disabled until a value is given.
    sqlx::query("UPDATE providers SET auth_type = 'BEARER' WHERE id = $1")
        .bind(provider)
        .execute(&e.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE credentials SET enabled = FALSE, requires_reprovision = TRUE WHERE id = $1")
        .bind(id)
        .execute(&e.db.pool)
        .await
        .unwrap();
    let r =
        e.put("ana", &path, json!({"name": "x", "providerId": provider, "authType": "NONE", "enabled": true})).await;
    assert!(r.body["detail"].as_str().unwrap().contains("New credentials are required"));
    e.take_events();
    let r = e.put("ana", &path, json!({"name": "x", "providerId": provider, "authType": "NONE", "secret": "sk_live_31337", "enabled": true})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["authType"], "BEARER");
    assert_eq!(r.body["enabled"], true);
    let (path_written, value) = e.vault.writes.lock().unwrap()[0].clone();
    assert_eq!(value, "sk_live_31337");
    assert!(path_written.ends_with(&id.to_string()));
    let reprovision: bool = sqlx::query_scalar("SELECT requires_reprovision FROM credentials WHERE id = $1")
        .bind(id)
        .fetch_one(&e.db.pool)
        .await
        .unwrap();
    assert!(!reprovision);
    assert_eq!(
        e.take_events(),
        vec![RegistryEvent::CredentialChanged { credential_id: id, provider_id: Some(provider) }]
    );
    assert_problem(
        &e.put("bob", &path, json!({"name": "x", "providerId": provider, "authType": "NONE", "enabled": true})).await,
        404,
        "not_found",
    );
    e.db.drop().await;
}

#[tokio::test]
async fn deleting_a_stored_credential_removes_its_grants_and_queues_its_value_for_destruction() {
    let Some(e) = env().await else { return };
    let provider = e.provider("billing", "BEARER", false, false).await;
    let credential = e.credential_for("ana", provider, "BEARER", Some("sk")).await;
    let app = e.app_for("ana", "orders").await;
    let grant = e
        .post("ana", "/api/admin/grants", json!({"applicationId": app["id"], "providerId": provider, "credentialId": credential["id"], "enabled": true}))
        .await;
    let grant_id = r_id(&grant.body);
    let id = r_id(&credential);
    e.take_events();
    let r = e.delete("ana", &format!("/api/admin/credentials/{id}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let grants: i64 = sqlx::query_scalar("SELECT count(*) FROM grants").fetch_one(&e.db.pool).await.unwrap();
    assert_eq!(grants, 0);
    let events = e.take_events();
    assert!(events.contains(&RegistryEvent::GrantChanged {
        grant_id,
        application_id: r_id(&app),
        provider_id: provider
    }));
    assert!(events.contains(&RegistryEvent::CredentialChanged { credential_id: id, provider_id: Some(provider) }));
    // Destroyed after commit, in the background: the value, the connection's own OAuth client and
    // the connected account's refresh token, none of which may outlive the record naming them.
    let path = credential["secretRef"].as_str().unwrap().strip_prefix("openbao://").unwrap().to_string();
    let mut destroyed = wait_for_deletes(&e, 3).await;
    destroyed.sort();
    assert_eq!(destroyed, vec![path.clone(), format!("{path}/connection"), format!("{path}/refresh")]);
    assert_eq!(e.audit("CREDENTIAL_DELETED").await.len(), 1);
    e.db.drop().await;
}

#[tokio::test]
async fn an_unreachable_vault_is_a_503() {
    let Some(e) = env().await else { return };
    e.vault.down.store(true, Ordering::SeqCst);
    let provider = e.provider("billing", "BEARER", false, false).await;
    let r = e
        .post(
            "ana",
            "/api/admin/credentials",
            json!({"name": "x", "providerId": provider, "authType": "BEARER", "secret": "sk", "enabled": true}),
        )
        .await;
    assert_problem(&r, 503, "secret_store_unavailable");
    assert_eq!(e.get("ana", "/api/admin/credentials").await.body, json!([]));
    e.db.drop().await;
}

// ------------------------------------------------------------------ account connections

/// An open API with an account connection, activated by ana, its OAuth client stored.
async fn spotify(e: &Env) -> (Uuid, Uuid) {
    let provider = e.provider("spotify", "NONE", true, false).await;
    let credential = e.credential_for("ana", provider, "NONE", None).await;
    assert_eq!(credential["awaitingAuthorization"], true);
    assert_eq!(credential["connectionAwaitingSecret"], false);
    assert_eq!(credential["connectionAuthorizationUrl"], "https://accounts.example.com/authorize");
    let id = r_id(&credential);
    let path: String = sqlx::query_scalar("SELECT secret_path FROM credentials WHERE id = $1")
        .bind(id)
        .fetch_one(&e.db.pool)
        .await
        .unwrap();
    e.vault.values.lock().unwrap().insert(path, "client-abc:secret-xyz".into());
    (provider, id)
}

fn query_param(url: &str, name: &str) -> String {
    let parsed = url::Url::parse(url).unwrap();
    parsed.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.to_string()).unwrap()
}

async fn start(e: &Env, id: Uuid) -> String {
    let r = e.post("ana", &format!("/api/admin/credentials/{id}/authorization"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    query_param(r.body["authorizationUrl"].as_str().unwrap(), "state")
}

#[tokio::test]
async fn starting_sends_the_operator_to_the_provider_with_everything_rfc_6749_asks_for() {
    let Some(e) = env().await else { return };
    let (_, id) = spotify(&e).await;
    let r = e.post("ana", &format!("/api/admin/credentials/{id}/authorization"), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["providerName"], "spotify API");
    let url = r.body["authorizationUrl"].as_str().unwrap();
    assert!(url.starts_with("https://accounts.example.com/authorize?"), "{url}");
    for part in [
        "response_type=code",
        "client_id=client-abc",
        "code_challenge_method=S256",
        "scope=playlist-read-private",
        "redirect_uri=https://janus.example.com/oauth/callback",
    ] {
        assert!(url.contains(part), "{url} lacks {part}");
    }
    assert!(!url.contains("secret-xyz"));
    // The challenge is the hash of the verifier that was kept.
    let state = query_param(url, "state");
    let (verifier, account): (String, Uuid) =
        sqlx::query_as("SELECT code_verifier, account_id FROM oauth_authorization_states WHERE state = $1")
            .bind(&state)
            .fetch_one(&e.db.pool)
            .await
            .unwrap();
    assert_eq!(query_param(url, "code_challenge"), authorization::challenge(&verifier));
    assert_eq!(account, e.ana);
    assert_eq!(e.audit("CREDENTIAL_AUTHORIZATION_STARTED").await.len(), 1);
    // Somebody else's connection does not exist from where they stand.
    assert_problem(
        &e.post("bob", &format!("/api/admin/credentials/{id}/authorization"), json!({})).await,
        404,
        "not_found",
    );
    // The address to register with the provider.
    let r = e.get("ana", "/api/admin/oauth/callback").await;
    assert_eq!(r.body, json!({"url": "https://janus.example.com/oauth/callback", "configured": true}));
    e.db.drop().await;
}

#[tokio::test]
async fn starting_refuses_what_cannot_be_authorised() {
    let Some(e) = env().await else { return };
    let plain = e.provider("plain", "BEARER", false, false).await;
    let id = r_id(&e.credential_for("ana", plain, "BEARER", Some("k")).await);
    let r = e.post("ana", &format!("/api/admin/credentials/{id}/authorization"), json!({})).await;
    assert!(r.body["detail"].as_str().unwrap().contains("does not offer an account connection"));
    let r = e.delete("ana", &format!("/api/admin/credentials/{id}/authorization")).await;
    assert!(r.body["detail"].as_str().unwrap().contains("carries no authorisation"));

    // A key of its own beside the connection: the connection needs its own OAuth client.
    let discord = e.provider("discord", "BEARER", true, false).await;
    let created = e.credential_for("ana", discord, "BEARER", Some("bot-token")).await;
    assert_eq!(created["connectionAwaitingSecret"], true);
    let id = r_id(&created);
    let r = e.post("ana", &format!("/api/admin/credentials/{id}/authorization"), json!({})).await;
    assert!(r.body["detail"].as_str().unwrap().contains("no OAuth client yet"));
    let r = e
        .put("ana", &format!("/api/admin/credentials/{id}"), json!({"name": "x", "providerId": discord, "authType": "BEARER", "connectionSecret": "client-abc:secret-xyz", "enabled": true}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["connectionAwaitingSecret"], false);
    let r = e.post("ana", &format!("/api/admin/credentials/{id}/authorization"), json!({})).await;
    assert!(r.body["authorizationUrl"].as_str().unwrap().contains("client_id=client-abc"), "{}", r.text);

    // An open API whose client was never stored.
    let empty = e.provider("empty", "NONE", true, false).await;
    let id = r_id(&e.credential_for("ana", empty, "NONE", None).await);
    let r = e.post("ana", &format!("/api/admin/credentials/{id}/authorization"), json!({})).await;
    assert!(r.body["detail"].as_str().unwrap().contains("client id and secret"));
    // A connection secret is refused where the connection shares the stored one.
    let r = e
        .put(
            "ana",
            &format!("/api/admin/credentials/{id}"),
            json!({"name": "x", "providerId": empty, "authType": "NONE", "connectionSecret": "a:b", "enabled": true}),
        )
        .await;
    assert_eq!(r.body["detail"], "This API's account connection uses the credentials already stored for it");
    e.db.drop().await;
}

#[tokio::test]
async fn completing_stores_the_refresh_token_and_records_who_agreed() {
    let Some(e) = env().await else { return };
    let (provider, id) = spotify(&e).await;
    let state = start(&e, id).await;
    e.tokens.answers.lock().unwrap().push((
        StatusCode::OK,
        r#"{"access_token":"at-1","refresh_token":"rt-1","expires_in":3600,"id_token":"x.eyJlbWFpbCI6InNvbWVvbmVAZXhhbXBsZS5jb20ifQ.y"}"#.into(),
    ));
    e.take_events();
    let done = authorization::complete(&e.state, &state, "the-code").await.unwrap();
    assert_eq!(done.subject.as_deref(), Some("someone@example.com"));
    assert_eq!(done.provider_name, "spotify API");

    let listed = e.get("ana", "/api/admin/credentials").await;
    assert_eq!(listed.body[0]["awaitingAuthorization"], false);
    assert_eq!(listed.body[0]["authorizedSubject"], "someone@example.com");
    assert!(listed.body[0]["authorizedAt"].is_string());
    let path: String = sqlx::query_scalar("SELECT secret_path FROM credentials WHERE id = $1")
        .bind(id)
        .fetch_one(&e.db.pool)
        .await
        .unwrap();
    assert_eq!(e.vault.values.lock().unwrap().get(&format!("{path}/refresh")).map(String::as_str), Some("rt-1"));
    assert_eq!(
        e.take_events(),
        vec![RegistryEvent::CredentialChanged { credential_id: id, provider_id: Some(provider) }]
    );
    let audit = e.audit("CREDENTIAL_AUTHORIZED").await;
    assert_eq!(audit[0].0, "SYSTEM");
    assert!(audit[0].2.as_deref().unwrap().contains("someone@example.com"));

    // What the token endpoint was sent: Basic, the verifier and the same redirect.
    let (headers, body) = e.tokens.sent.lock().unwrap()[0].clone();
    assert!(headers["authorization"].to_str().unwrap().starts_with("Basic "));
    let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "the-code");
    assert_eq!(form["redirect_uri"], "https://janus.example.com/oauth/callback");
    assert!(form["code_verifier"].len() >= 43);
    assert!(!form.contains_key("client_secret"));

    // Revoking forgets the consent and the token behind it.
    let r = e.delete("ana", &format!("/api/admin/credentials/{id}/authorization")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(e.get("ana", "/api/admin/credentials").await.body[0]["awaitingAuthorization"], true);
    assert!(e.vault.deletes.lock().unwrap().contains(&format!("{path}/refresh")));
    assert!(
        e.take_events().contains(&RegistryEvent::CredentialChanged { credential_id: id, provider_id: Some(provider) })
    );
    assert_eq!(e.audit("CREDENTIAL_AUTHORIZATION_REVOKED").await.len(), 1);
    e.db.drop().await;
}

#[tokio::test]
async fn a_consent_that_cannot_be_kept_alive_is_refused_and_spends_its_state() {
    let Some(e) = env().await else { return };
    let (_, id) = spotify(&e).await;
    let state = start(&e, id).await;
    e.tokens.answers.lock().unwrap().push((StatusCode::OK, r#"{"access_token":"at-1","expires_in":3600}"#.into()));
    let err = authorization::complete(&e.state, &state, "the-code").await.unwrap_err();
    assert!(err.detail().unwrap().contains("refresh token"));
    assert_eq!(e.get("ana", "/api/admin/credentials").await.body[0]["awaitingAuthorization"], true);
    assert!(e.vault.writes.lock().unwrap().iter().all(|(p, _)| !p.ends_with("/refresh")));
    // Replaying it must not get a second attempt at the same code.
    let err = authorization::complete(&e.state, &state, "the-code").await.unwrap_err();
    assert!(err.detail().unwrap().contains("no longer valid"));
    let err = authorization::complete(&e.state, "invented", "the-code").await.unwrap_err();
    assert!(err.detail().unwrap().contains("no longer valid"));

    // A refusal is reported without quoting the provider.
    let state = start(&e, id).await;
    e.tokens.answers.lock().unwrap().push((StatusCode::BAD_REQUEST, r#"{"error":"invalid_client"}"#.into()));
    let err = authorization::complete(&e.state, &state, "the-code").await.unwrap_err();
    assert!(err.detail().unwrap().contains("refused this authorisation"));
    assert!(!err.detail().unwrap().contains("invalid_client"));
    e.db.drop().await;
}

#[tokio::test]
async fn revoking_forgets_the_consent_even_when_the_store_cannot_be_reached() {
    let Some(e) = env().await else { return };
    let (_, id) = spotify(&e).await;
    sqlx::query("UPDATE credentials SET authorized_at = now() WHERE id = $1")
        .bind(id)
        .execute(&e.db.pool)
        .await
        .unwrap();
    e.vault.down.store(true, Ordering::SeqCst);
    authorization::revoke(&e.state, &e.user(e.ana, "ana"), id).await.unwrap();
    let at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT authorized_at FROM credentials WHERE id = $1")
            .bind(id)
            .fetch_one(&e.db.pool)
            .await
            .unwrap();
    assert_eq!(at, None);
    e.db.drop().await;
}

/// `AuthorizationStateIT`: the state is used up even when the exchange it started is refused,
/// because it is consumed on its own before anything can fail.
#[tokio::test]
async fn a_state_is_used_up_even_when_the_exchange_it_started_is_refused() {
    let Some(e) = env().await else { return };
    let (_, id) = spotify(&e).await;
    let state = format!("probe-{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO oauth_authorization_states (state, credential_id, account_id, code_verifier, redirect_uri, expires_at) \
         VALUES ($1, $2, $3, 'verifier-that-nothing-will-read', 'https://janus.example.test/oauth/callback', now() - interval '60 seconds')",
    )
    .bind(&state)
    .bind(id)
    .bind(e.ana)
    .execute(&e.db.pool)
    .await
    .unwrap();
    let err = authorization::complete(&e.state, &state, "the-code").await.unwrap_err();
    assert!(err.detail().unwrap().contains("took too long"));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM oauth_authorization_states WHERE state = $1")
        .bind(&state)
        .fetch_one(&e.db.pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "a state whose exchange failed must not be usable a second time");
    let err = authorization::complete(&e.state, &state, "the-code").await.unwrap_err();
    assert!(err.detail().unwrap().contains("no longer valid"));
    e.db.drop().await;
}

#[tokio::test]
async fn sweeps_the_authorisations_nobody_came_back_from() {
    let Some(e) = env().await else { return };
    let (_, id) = spotify(&e).await;
    start(&e, id).await;
    assert_eq!(authorization::sweep_expired(&e.state).await.unwrap(), 0);
    sqlx::query("UPDATE oauth_authorization_states SET expires_at = now() - interval '1 second'")
        .execute(&e.db.pool)
        .await
        .unwrap();
    assert_eq!(authorization::sweep_expired(&e.state).await.unwrap(), 1);
    e.db.drop().await;
}

/// `CredentialAuthorizationControllerTest`: every outcome is a redirect back to the console.
#[tokio::test]
async fn the_callback_always_finds_its_way_back_to_the_console() {
    let Some(e) = env().await else { return };
    let (_, id) = spotify(&e).await;
    let callback = |query: &str| {
        Request::builder()
            .uri(format!("/oauth/callback{query}"))
            .header("host", "localhost:8080")
            .body(Body::empty())
            .unwrap()
    };
    let location = |r: &Reply| {
        assert_eq!(r.status, StatusCode::FOUND, "{}", r.text);
        r.headers["location"].to_str().unwrap().to_string()
    };
    let l = location(&e.raw(callback("?state=s&error=access_denied")).await);
    assert!(l.contains("authorizationFailed=declined") && !l.contains("access_denied"), "{l}");
    assert!(location(&e.raw(callback("?state=s")).await).contains("authorizationFailed=incomplete"));
    assert!(location(&e.raw(callback("?code=c")).await).contains("authorizationFailed=incomplete"));
    let l = location(&e.raw(callback("?code=c&state=stale")).await);
    assert!(
        l.starts_with("https://console.example.com/connections?authorizationFailed=")
            && l.contains("no%20longer%20valid"),
        "{l}"
    );

    let state = start(&e, id).await;
    e.tokens.answers.lock().unwrap().push((StatusCode::OK, r#"{"access_token":"at","refresh_token":"rt"}"#.into()));
    let l = location(&e.raw(callback(&format!("?code=c&state={state}"))).await);
    assert_eq!(l, "https://console.example.com/connections?authorized=spotify%20API");

    // A credential deleted while somebody was consenting is still a way back.
    sqlx::query("DELETE FROM credentials WHERE id = $1").bind(id).execute(&e.db.pool).await.unwrap();
    let l = location(&e.raw(callback("?code=c&state=gone")).await);
    assert!(l.contains("authorizationFailed="));
    e.db.drop().await;
}

// ------------------------------------------------------------------ requested credentials

#[tokio::test]
async fn a_requested_credential_waits_for_its_owner_and_is_answered_in_the_console() {
    use janus_registry::credentials::provision::{self, CredentialAsk};
    let Some(e) = env().await else { return };
    let provider = e.provider("billing", "BASIC", false, false).await;
    let ana = e.user(e.ana, "ana");
    let asked = provision::request(
        &e.state,
        &ana,
        CredentialAsk { provider_id: provider, enabled: true, ..Default::default() },
    )
    .await
    .unwrap();
    let id = asked.id;
    assert_eq!(asked.status.as_str(), "awaiting_secret");
    assert_eq!(asked.name, "billing");
    assert!(asked.request_expires_at.is_some());
    assert_eq!(e.vault.calls.load(Ordering::SeqCst), 0, "nothing reaches OpenBao for a request");
    assert_eq!(e.audit("CREDENTIAL_REQUESTED").await.len(), 1);
    // The same API twice is the console's own rule.
    let again = provision::request(
        &e.state,
        &ana,
        CredentialAsk { provider_id: provider, enabled: true, ..Default::default() },
    )
    .await;
    assert_eq!(again.unwrap_err().detail(), Some("This API is already active on your account"));

    // Read back through the console, alone and in the list.
    let r = e.get("ana", &format!("/api/admin/credentials/{id}")).await;
    assert_eq!(r.body["status"], "awaiting_secret", "{}", r.text);
    assert!(r.body["requestedAt"].is_string());
    assert!(r.body.get("requestedBy").is_none(), "asked by a person, not by an assistant");
    assert_problem(&e.get("bob", &format!("/api/admin/credentials/{id}")).await, 404, "not_found");
    let listed = e.get("ana", "/api/admin/credentials").await;
    assert_eq!(listed.body[0]["status"], "awaiting_secret");

    // Somebody else cannot answer it; a value in the wrong shape is a validation failure.
    assert_problem(
        &e.post("bob", &format!("/api/admin/credentials/{id}/secret"), json!({"secret": "u:p"})).await,
        404,
        "not_found",
    );
    let r = e.post("ana", &format!("/api/admin/credentials/{id}/secret"), json!({"secret": "no-colon"})).await;
    assert_problem(&r, 400, "validation_failed");
    assert!(r.body["errors"]["secret"].as_str().unwrap().contains("identifier:secret"), "{}", r.text);
    assert_problem(
        &e.post("ana", &format!("/api/admin/credentials/{id}/secret"), json!({"secret": ""})).await,
        400,
        "validation_failed",
    );

    e.take_events();
    let r = e.post("ana", &format!("/api/admin/credentials/{id}/secret"), json!({"secret": "user:pass"})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["status"], "ready");
    assert!(r.body["requestExpiresAt"].is_null());
    assert!(!r.text.contains("user:pass"));
    assert_eq!(e.vault.writes.lock().unwrap().last().unwrap().1, "user:pass");
    assert_eq!(
        e.take_events(),
        vec![RegistryEvent::CredentialChanged { credential_id: id, provider_id: Some(provider) }]
    );
    assert_eq!(e.audit("CREDENTIAL_PROVIDED").await.len(), 1);
    // Answered once: a second value goes through the ordinary edit form.
    assert_problem(
        &e.post("ana", &format!("/api/admin/credentials/{id}/secret"), json!({"secret": "u:p"})).await,
        409,
        "conflict",
    );
    e.db.drop().await;
}

#[tokio::test]
async fn a_value_typed_while_its_request_is_swept_goes_nowhere() {
    use janus_registry::credentials::provision::{self, CredentialAsk};
    let Some(e) = env().await else { return };
    let provider = e.provider("billing", "BASIC", false, false).await;
    let ana = e.user(e.ana, "ana");
    let asked = provision::request(
        &e.state,
        &ana,
        CredentialAsk { provider_id: provider, enabled: true, ..Default::default() },
    )
    .await
    .unwrap();
    // The sweep has taken the row (FOR UPDATE SKIP LOCKED) and is about to delete it when the owner
    // presses save.
    let mut sweeping = e.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM credentials WHERE id = $1 FOR UPDATE")
        .bind(asked.id)
        .execute(&mut *sweeping)
        .await
        .unwrap();
    let path = format!("/api/admin/credentials/{}/secret", asked.id);
    let typed = e.post("ana", &path, json!({"secret": "user:typed-during-sweep"}));
    let sweep = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        sqlx::query("DELETE FROM credentials WHERE id = $1").bind(asked.id).execute(&mut *sweeping).await.unwrap();
        sweeping.commit().await.unwrap();
    };
    let (r, ()) = tokio::join!(typed, sweep);
    assert_problem(&r, 404, "not_found");
    assert!(
        !e.vault.writes.lock().unwrap().iter().any(|(_, v)| v == "user:typed-during-sweep"),
        "a value for a request that is gone must not reach OpenBao"
    );
    assert!(e.audit("CREDENTIAL_PROVIDED").await.is_empty());
    e.db.drop().await;
}

#[tokio::test]
async fn two_requests_for_one_api_at_once_make_one_credential() {
    use janus_registry::credentials::provision::{self, CredentialAsk};
    let Some(e) = env().await else { return };
    let provider = e.provider("billing", "BASIC", false, false).await;
    let ana = e.user(e.ana, "ana");
    // The first request has inserted its row and not committed yet when the second looks.
    let mut first = e.db.pool.begin().await.unwrap();
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id) VALUES ($1, 'billing', $2, 'BASIC', $3, $4)")
        .bind(id)
        .bind(provider)
        .bind(format!("janus/billing/{id}"))
        .bind(e.ana)
        .execute(&mut *first)
        .await
        .unwrap();
    let second = provision::request(
        &e.state,
        &ana,
        CredentialAsk { provider_id: provider, enabled: true, ..Default::default() },
    );
    let commit = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        first.commit().await.unwrap();
    };
    let (second, ()) = tokio::join!(second, commit);
    // The unique (owner, provider) decides, and the loser reads what it would have read a moment later.
    assert_eq!(second.unwrap_err().detail(), Some("This API is already active on your account"));
    let held: i64 = sqlx::query_scalar("SELECT count(*) FROM credentials WHERE provider_id = $1")
        .bind(provider)
        .fetch_one(&e.db.pool)
        .await
        .unwrap();
    assert_eq!(held, 1);
    e.db.drop().await;
}

#[tokio::test]
async fn an_open_api_needs_nothing_and_a_connection_is_answered_by_consent() {
    use janus_registry::credentials::provision::{self, CredentialAsk};
    let Some(e) = env().await else { return };
    let ana = e.user(e.ana, "ana");
    let open = e.provider("pokeapi", "NONE", false, false).await;
    let ready =
        provision::request(&e.state, &ana, CredentialAsk { provider_id: open, enabled: true, ..Default::default() })
            .await
            .unwrap();
    assert_eq!(ready.status.as_str(), "ready");
    assert!(ready.request_expires_at.is_none());

    let spotify = e.provider("spotify", "NONE", true, false).await;
    let asked =
        provision::request(&e.state, &ana, CredentialAsk { provider_id: spotify, enabled: true, ..Default::default() })
            .await
            .unwrap();
    assert_eq!(asked.status.as_str(), "awaiting_connection");
    // A connection is not a secret to type.
    assert_problem(
        &e.post("ana", &format!("/api/admin/credentials/{}/secret", asked.id), json!({"secret": "a:b"})).await,
        409,
        "conflict",
    );
    let path: String = sqlx::query_scalar("SELECT secret_path FROM credentials WHERE id = $1")
        .bind(asked.id)
        .fetch_one(&e.db.pool)
        .await
        .unwrap();
    e.vault.values.lock().unwrap().insert(path, "client-abc:secret-xyz".into());
    let r = e.post("ana", &format!("/api/admin/credentials/{}/authorization", asked.id), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let state = query_param(r.body["authorizationUrl"].as_str().unwrap(), "state");
    e.tokens.answers.lock().unwrap().push((StatusCode::OK, r#"{"access_token":"at-1","refresh_token":"rt-1"}"#.into()));
    authorization::complete(&e.state, &state, "the-code").await.unwrap();
    let r = e.get("ana", &format!("/api/admin/credentials/{}", asked.id)).await;
    assert_eq!(r.body["status"], "ready", "{}", r.text);
    assert_eq!(e.audit("CREDENTIAL_PROVIDED").await[0].0, "SYSTEM");
    e.db.drop().await;
}

#[tokio::test]
async fn a_request_nobody_answers_is_swept_with_its_grants_and_its_owner_is_told() {
    use janus_registry::credentials::provision::{self, CredentialAsk};
    let Some(e) = env().await else { return };
    let ana = e.user(e.ana, "ana");
    let provider = e.provider("billing", "BEARER", false, false).await;
    let app = e.app_for("ana", "orders").await;
    let asked = provision::request(
        &e.state,
        &ana,
        CredentialAsk { provider_id: provider, enabled: true, ..Default::default() },
    )
    .await
    .unwrap();
    let grant = e
        .post(
            "ana",
            "/api/admin/grants",
            json!({"applicationId": app["id"], "providerId": provider, "credentialId": asked.id, "enabled": true}),
        )
        .await;
    assert_eq!(grant.status, StatusCode::OK, "{}", grant.text);
    assert_eq!(provision::sweep_expired(&e.state).await.unwrap(), 0, "not yet due");

    sqlx::query("UPDATE credentials SET request_expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(asked.id)
        .execute(&e.db.pool)
        .await
        .unwrap();
    assert_eq!(e.get("ana", &format!("/api/admin/credentials/{}", asked.id)).await.body["status"], "expired");
    e.take_events();
    assert_eq!(provision::sweep_expired(&e.state).await.unwrap(), 1);
    assert_eq!(e.get("ana", "/api/admin/credentials").await.body, json!([]));
    assert_eq!(e.get("ana", "/api/admin/grants").await.body, json!([]));
    let events = e.take_events();
    assert!(events.iter().any(|ev| matches!(ev, RegistryEvent::GrantChanged { .. })), "{events:?}");
    let (kind, name): (String, String) =
        sqlx::query_as("SELECT kind, credential_name FROM notifications WHERE owner_id = $1")
            .bind(e.ana)
            .fetch_one(&e.db.pool)
            .await
            .unwrap();
    assert_eq!((kind.as_str(), name.as_str()), ("CREDENTIAL_REQUEST_EXPIRED", "billing"));
    assert_eq!(e.audit("CREDENTIAL_REQUEST_EXPIRED").await.len(), 1);
    e.db.drop().await;
}
