//! Delegated access through the whole application: one person lets another into their workspace,
//! the other switches to it in their console session, works there within the level, and is turned
//! out the moment the owner says so. Skipped without `JANUS_TEST_DATABASE_URL`.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use janus_core::module::ModuleContext;
use janus_core::scheduler::Scheduler;
use janus_core::state::AppState;
use janus_core::testing::{self, TestDb};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const PASSWORD: &str = "Sturdy-Passw0rd";

struct World {
    db: TestDb,
    state: AppState,
    app: Router,
}

struct Reply {
    status: StatusCode,
    code: Option<String>,
    body: Value,
    text: String,
    cookie: Option<String>,
}

async fn world() -> Option<World> {
    let db = TestDb::create().await?;
    let state = testing::state(db.pool.clone());
    let mut scheduler = Scheduler::new(state.shutdown.clone());
    janus_server::init_modules(&mut ModuleContext { state: state.clone(), scheduler: &mut scheduler }).unwrap();
    let app = janus_server::app(state.clone());
    Some(World { db, state, app })
}

impl World {
    async fn account(&self, username: &str, role: &str) -> Uuid {
        let id = Uuid::new_v4();
        let hash = self.state.passwords.hash(PASSWORD).await.unwrap();
        sqlx::query(
            "INSERT INTO accounts (id, username, display_name, email, password_hash, role) \
             VALUES ($1, $2, initcap($2), $2 || '@example.com', $3, $4)",
        )
        .bind(id)
        .bind(username)
        .bind(hash)
        .bind(role)
        .execute(&self.db.pool)
        .await
        .unwrap();
        id
    }

    async fn dispatch(&self, req: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let code = response.headers().get("x-janus-error").map(|v| v.to_str().unwrap().to_string());
        let cookie = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|v| v.starts_with("JANUS_SESSION="))
            .map(|v| v.split(';').next().unwrap().trim_start_matches("JANUS_SESSION=").to_string());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Reply { status, code, body: serde_json::from_str(&text).unwrap_or(Value::Null), text, cookie }
    }

    fn request(method: Method, path: &str, body: Option<Value>) -> axum::http::request::Builder {
        let mut req = Request::builder().method(method).uri(path).header("host", "localhost:8080");
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        req
    }

    /// Signs `username` in: the session identifier.
    async fn sign_in(&self, username: &str) -> String {
        let body = json!({"username": username, "password": PASSWORD});
        let reply = self
            .dispatch(
                Self::request(Method::POST, "/api/admin/session", Some(body.clone()))
                    .header("cookie", "XSRF-TOKEN=t0k3n")
                    .header("x-xsrf-token", "t0k3n")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
        reply.cookie.expect("a session cookie")
    }

    /// A request on a console session, as the browser sends it.
    async fn session(&self, sid: &str, method: Method, path: &str, body: Option<Value>) -> Reply {
        let req = Self::request(method, path, body.clone())
            .header("cookie", format!("JANUS_SESSION={sid}; XSRF-TOKEN=t0k3n"))
            .header("x-xsrf-token", "t0k3n")
            .body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty))
            .unwrap();
        self.dispatch(req).await
    }

    /// A script's request, with HTTP Basic, acting for `act_as` when named.
    async fn basic(&self, username: &str, act_as: Option<&str>, method: Method, path: &str) -> Reply {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("{username}:{PASSWORD}"));
        let mut req = Self::request(method, path, None).header("authorization", format!("Basic {auth}"));
        if let Some(owner) = act_as {
            req = req.header("x-janus-act-as", owner);
        }
        self.dispatch(req.body(Body::empty()).unwrap()).await
    }

    async fn owner_of(&self, application: &str) -> Uuid {
        sqlx::query_scalar("SELECT owner_id FROM applications WHERE id = $1::uuid")
            .bind(application)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    async fn journal(&self, owner: Uuid, action: &str) -> Vec<(Option<String>, Option<String>)> {
        sqlx::query_as(
            "SELECT actor_label, detail FROM audit_events WHERE owner_id = $1 AND action = $2 ORDER BY occurred_at",
        )
        .bind(owner)
        .bind(action)
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn a_delegate_works_in_the_owners_workspace_within_the_level_until_it_ends() {
    let Some(w) = world().await else { return };
    let ana = w.account("ana-owner", "USER").await;
    let bob = w.account("bob-editor", "ADMIN").await;
    let ana_sid = w.sign_in("ana-owner").await;
    let bob_sid = w.sign_in("bob-editor").await;

    // Ana lets Bob in as an editor; Bob sees it from his side.
    let granted = w
        .session(
            &ana_sid,
            Method::POST,
            "/api/admin/delegations",
            Some(json!({"username": "BOB-editor", "level": "EDITOR"})),
        )
        .await;
    assert_eq!(granted.status, StatusCode::OK, "{}", granted.text);
    assert_eq!(granted.body["id"], bob.to_string());
    assert_eq!(granted.body["level"], "EDITOR");
    let twice = w
        .session(
            &ana_sid,
            Method::POST,
            "/api/admin/delegations",
            Some(json!({"username": "bob-editor", "level": "VIEWER"})),
        )
        .await;
    assert_eq!(twice.status, StatusCode::CONFLICT, "{}", twice.text);
    let herself = w
        .session(
            &ana_sid,
            Method::POST,
            "/api/admin/delegations",
            Some(json!({"username": "ana-owner", "level": "VIEWER"})),
        )
        .await;
    assert_eq!(herself.status, StatusCode::BAD_REQUEST, "{}", herself.text);
    let nobody = w
        .session(
            &ana_sid,
            Method::POST,
            "/api/admin/delegations",
            Some(json!({"username": "nobody-here", "level": "VIEWER"})),
        )
        .await;
    assert_eq!(nobody.status, StatusCode::NOT_FOUND, "{}", nobody.text);
    let offered = w.session(&bob_sid, Method::GET, "/api/admin/session/delegations", None).await;
    assert_eq!(
        offered.body,
        json!([{"id": ana, "username": "ana-owner", "displayName": "Ana-Owner", "level": "EDITOR"}])
    );
    let mine = w.session(&bob_sid, Method::GET, "/api/admin/delegations", None).await;
    assert_eq!(mine.body["received"][0]["id"], ana.to_string(), "{}", mine.text);
    assert_eq!(mine.body["granted"], json!([]));

    // Bob's own record, before he switches.
    let his = w
        .session(&bob_sid, Method::POST, "/api/admin/applications", Some(json!({"name": "bobs-own", "enabled": true})))
        .await;
    assert_eq!(his.status, StatusCode::OK, "{}", his.text);

    // Bob switches. His session now reads and writes Ana's workspace, as an ordinary member of it.
    let switched =
        w.session(&bob_sid, Method::PUT, "/api/admin/session/acting-as", Some(json!({"ownerId": ana}))).await;
    assert_eq!(switched.status, StatusCode::OK, "{}", switched.text);
    assert_eq!(switched.body["id"], bob.to_string());
    assert_eq!(switched.body["actingFor"]["id"], ana.to_string());
    assert_eq!(switched.body["actingFor"]["level"], "EDITOR");
    let current = w.session(&bob_sid, Method::GET, "/api/admin/session", None).await;
    assert_eq!(current.body["actingFor"]["username"], "ana-owner", "{}", current.text);
    let listed = w.session(&bob_sid, Method::GET, "/api/admin/applications", None).await;
    assert_eq!(listed.body, json!([]), "Ana's services, not Bob's: {}", listed.text);
    let made = w
        .session(&bob_sid, Method::POST, "/api/admin/applications", Some(json!({"name": "for-ana", "enabled": true})))
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text);
    let made_id = made.body["application"]["id"].as_str().unwrap().to_string();
    assert_eq!(w.owner_of(&made_id).await, ana, "what a delegate creates is the owner's");
    let rotated =
        w.session(&bob_sid, Method::POST, &format!("/api/admin/applications/{made_id}/rotate-key"), None).await;
    assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.text);

    // Within the level in Ana's workspace, and Bob's own role everywhere else: an administrator
    // still manages accounts and the catalogue from here, but does not hand Ana's workspace on.
    let deleting = w.session(&bob_sid, Method::DELETE, &format!("/api/admin/applications/{made_id}"), None).await;
    assert_eq!((deleting.status, deleting.code.as_deref()), (StatusCode::FORBIDDEN, Some("delegation_insufficient")));
    let accounts = w.session(&bob_sid, Method::GET, "/api/admin/accounts", None).await;
    assert_eq!(accounts.status, StatusCode::OK, "{}", accounts.text);
    for (method, path) in [(Method::GET, "/api/admin/delegations"), (Method::GET, "/api/admin/mcp/connections")] {
        let refused = w.session(&bob_sid, method.clone(), path, Some(json!({}))).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{method} {path}: {}", refused.text);
        assert!(refused.text.contains("not available while acting for Ana-Owner"), "{method} {path}: {}", refused.text);
    }
    let handing_on = w
        .session(
            &bob_sid,
            Method::POST,
            "/api/admin/delegations",
            Some(json!({"username": "ana-owner", "level": "MANAGER"})),
        )
        .await;
    assert_eq!(handing_on.status, StatusCode::FORBIDDEN);

    // Ana reads in her own activity what Bob did there, under his name.
    let made_by = w.journal(ana, "APPLICATION_CREATED").await;
    assert_eq!(made_by, vec![(Some("bob-editor".into()), Some(made_id.clone()))]);
    assert_eq!(w.journal(ana, "DELEGATION_ASSUMED").await, vec![(Some("bob-editor".into()), Some("EDITOR".into()))]);
    let journal = w.session(&ana_sid, Method::GET, "/api/admin/audit-events?kind=admin", None).await;
    assert!(journal.text.contains("bob-editor"), "{}", journal.text);

    // A script names the workspace on each request instead.
    let scripted = w.basic("bob-editor", Some("ana-owner"), Method::GET, "/api/admin/applications").await;
    assert_eq!(scripted.status, StatusCode::OK, "{}", scripted.text);
    assert_eq!(scripted.body[0]["name"], "for-ana");
    let unnamed = w.basic("bob-editor", None, Method::GET, "/api/admin/applications").await;
    assert_eq!(unnamed.body[0]["name"], "bobs-own");
    let stranger = w.basic("ana-owner", Some("bob-editor"), Method::GET, "/api/admin/applications").await;
    assert_eq!((stranger.status, stranger.code.as_deref()), (StatusCode::FORBIDDEN, Some("delegation_ended")));

    // Ana makes him a manager: it applies on his next request, session unchanged.
    let promoted = w
        .session(&ana_sid, Method::PUT, &format!("/api/admin/delegations/{bob}"), Some(json!({"level": "MANAGER"})))
        .await;
    assert_eq!(promoted.body["level"], "MANAGER", "{}", promoted.text);
    let deleted = w.session(&bob_sid, Method::DELETE, &format!("/api/admin/applications/{made_id}"), None).await;
    assert!(deleted.status.is_success(), "{}", deleted.text);

    // Ana ends it. Bob's next request in her workspace is refused, not carried out in his own, and
    // the session he is on is his own again.
    let ended = w.session(&ana_sid, Method::DELETE, &format!("/api/admin/delegations/{bob}"), None).await;
    assert!(ended.status.is_success(), "{}", ended.text);
    let late = w
        .session(&bob_sid, Method::POST, "/api/admin/applications", Some(json!({"name": "too-late", "enabled": true})))
        .await;
    assert_eq!((late.status, late.code.as_deref()), (StatusCode::FORBIDDEN, Some("delegation_ended")), "{}", late.text);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM applications WHERE name = 'too-late'")
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let back = w.session(&bob_sid, Method::GET, "/api/admin/session", None).await;
    assert!(back.body.get("actingFor").is_none(), "{}", back.text);
    let own = w.session(&bob_sid, Method::GET, "/api/admin/applications", None).await;
    assert_eq!(own.body[0]["name"], "bobs-own");
    let again = w.session(&bob_sid, Method::PUT, "/api/admin/session/acting-as", Some(json!({"ownerId": ana}))).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    assert_eq!(w.journal(ana, "DELEGATION_REVOKED").await, vec![(Some("ana-owner".into()), Some("bob-editor".into()))]);
    w.db.drop().await;
}

#[tokio::test]
async fn a_delegate_may_leave_and_a_disabled_owner_ends_every_delegation() {
    let Some(w) = world().await else { return };
    let ana = w.account("ana-owner", "USER").await;
    let _bob = w.account("bob-viewer", "USER").await;
    let ana_sid = w.sign_in("ana-owner").await;
    let bob_sid = w.sign_in("bob-viewer").await;
    let granted = w
        .session(
            &ana_sid,
            Method::POST,
            "/api/admin/delegations",
            Some(json!({"username": "bob-viewer", "level": "VIEWER"})),
        )
        .await;
    assert_eq!(granted.status, StatusCode::OK, "{}", granted.text);

    // A viewer reads and changes nothing.
    w.session(&bob_sid, Method::PUT, "/api/admin/session/acting-as", Some(json!({"ownerId": "ana-owner"}))).await;
    assert_eq!(w.session(&bob_sid, Method::GET, "/api/admin/grants", None).await.status, StatusCode::OK);
    let writing = w
        .session(&bob_sid, Method::POST, "/api/admin/applications", Some(json!({"name": "nope", "enabled": true})))
        .await;
    assert_eq!(writing.code.as_deref(), Some("delegation_insufficient"));

    // The owner disabled: the delegation no longer stands.
    sqlx::query("UPDATE accounts SET enabled = false WHERE id = $1").bind(ana).execute(&w.db.pool).await.unwrap();
    let reading = w.session(&bob_sid, Method::GET, "/api/admin/grants", None).await;
    assert_eq!(reading.code.as_deref(), Some("delegation_ended"));
    assert_eq!(w.session(&bob_sid, Method::GET, "/api/admin/session/delegations", None).await.body, json!([]));
    sqlx::query("UPDATE accounts SET enabled = true WHERE id = $1").bind(ana).execute(&w.db.pool).await.unwrap();

    // Bob leaves; Ana's activity says so.
    let left = w.session(&bob_sid, Method::DELETE, &format!("/api/admin/delegations/received/{ana}"), None).await;
    assert!(left.status.is_success(), "{}", left.text);
    assert_eq!(
        w.journal(ana, "DELEGATION_REVOKED").await,
        vec![(Some("bob-viewer".into()), Some("bob-viewer left".into()))]
    );
    let listed = w.session(&ana_sid, Method::GET, "/api/admin/delegations", None).await;
    assert_eq!(listed.body["granted"], json!([]));
    w.db.drop().await;
}
