//! The module end to end, through the whole HTTP stack (`AccountAdminControllerTest`,
//! `SettingsControllerTest`, the agent-file service). Each test gets a database of its own and skips
//! without `JANUS_TEST_DATABASE_URL`.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use janus_core::auth::BOOTSTRAP_ID;
use janus_core::prelude::*;
use janus_core::testing::{self, TestDb};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const STRONG: &str = "7Qb!vTz2LmXe4RpA9dWf";
const KNOWN: &str = "Known-Passw0rd";

struct Reply {
    status: StatusCode,
    text: String,
    body: Value,
}

struct World {
    db: TestDb,
    state: AppState,
    app: Router,
}

/// A migrated database whose bootstrap super administrator is disabled, so it never counts towards
/// "the last super administrator" unless a test says so, and an app over it.
async fn world() -> Option<World> {
    let db = TestDb::create().await?;
    sqlx::query("UPDATE accounts SET enabled = false WHERE id = $1")
        .bind(BOOTSTRAP_ID)
        .execute(&db.pool)
        .await
        .unwrap();
    let state = testing::state(db.pool.clone());
    let app = janus_core::http::app(state.clone(), janus_accounts::routes(), None);
    Some(World { db, state, app })
}

impl World {
    /// An account whose password is [`KNOWN`].
    async fn account(&self, username: &str, role: AccountRole) -> Uuid {
        let hash = self.state.passwords.hash(KNOWN).await.unwrap();
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO accounts (id, username, display_name, email, password_hash, role, enabled) \
             VALUES ($1, $2, 'Someone', $3, $4, $5, true)",
        )
        .bind(id)
        .bind(username)
        .bind(format!("{username}@example.com"))
        .bind(hash)
        .bind(role)
        .execute(&self.db.pool)
        .await
        .unwrap();
        id
    }

    async fn send(&self, as_user: &str, method: Method, path: &str, body: Option<Value>) -> Reply {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("{as_user}:{KNOWN}"));
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:8080")
            .header("authorization", format!("Basic {auth}"));
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        let req = req
            .body(
                body.map(|b| Body::from(b.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap();
        self.dispatch(req).await
    }

    /// The same request on a console session, with the CSRF pair a browser would carry.
    async fn send_session(
        &self,
        sid: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Reply {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:8080")
            .header("cookie", format!("JANUS_SESSION={sid}; XSRF-TOKEN=t0k3n"))
            .header("x-xsrf-token", "t0k3n");
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        let req = req
            .body(
                body.map(|b| Body::from(b.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap();
        self.dispatch(req).await
    }

    async fn dispatch(&self, req: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).to_string();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply { status, text, body }
    }

    async fn hash_of(&self, id: Uuid) -> String {
        sqlx::query_scalar("SELECT password_hash FROM accounts WHERE id = $1")
            .bind(id)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    async fn role_of(&self, id: Uuid) -> String {
        sqlx::query_scalar("SELECT role FROM accounts WHERE id = $1")
            .bind(id)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    async fn exists(&self, id: Uuid) -> bool {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE id = $1)")
            .bind(id)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    async fn audit(&self, action: &str) -> Vec<(Option<String>, Option<String>)> {
        sqlx::query_as(
            "SELECT actor_label, detail FROM audit_events WHERE action = $1 ORDER BY occurred_at",
        )
        .bind(action)
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
    }

    fn principal(&self, id: Uuid, username: &str, role: AccountRole) -> ConsoleUser {
        ConsoleUser {
            id,
            username: username.into(),
            display_name: "Someone".into(),
            role,
            assistant: None,
            session_id: None,
        }
    }

    async fn finish(self) {
        self.db.drop().await;
    }
}

fn body(username: &str, role: &str, password: &str, enabled: bool) -> Value {
    json!({
        "username": username,
        "displayName": "Someone",
        "email": format!("{username}@example.com"),
        "role": role,
        "password": password,
        "enabled": enabled,
    })
}

fn assert_bad_request(reply: &Reply, detail: &str) {
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text);
    assert_eq!(reply.body["code"], "bad_request");
    assert_eq!(reply.body["detail"], detail);
}

// --- creating -----------------------------------------------------------------------------------

#[tokio::test]
async fn never_returns_a_password_hash() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    let r = w
        .send(
            "caller",
            Method::POST,
            "/api/admin/accounts",
            Some(body("bobby6", "USER", STRONG, true)),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["username"], "bobby6");
    assert_eq!(r.body["role"], "USER");
    assert_eq!(r.body["enabled"], true);
    assert!(r.body.get("lastSignedInAt").is_none(), "nulls are left out");
    for key in [
        "id",
        "displayName",
        "email",
        "passwordChangedAt",
        "createdAt",
        "updatedAt",
    ] {
        assert!(r.body.get(key).is_some(), "{key}");
    }
    assert!(
        !r.text.contains("passwordHash") && !r.text.contains(STRONG) && !r.text.contains("$2a$")
    );
    assert_eq!(
        w.audit("ACCOUNT_CREATED").await,
        [(Some("caller".into()), Some("bobby6".into()))]
    );

    // And it is listed, in username order, without a hash either.
    let r = w
        .send("caller", Method::GET, "/api/admin/accounts", None)
        .await;
    let names: Vec<&str> = r
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["username"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["admin", "bobby6", "caller"]);
    assert!(!r.text.contains("$2a$"));
    w.finish().await;
}

#[tokio::test]
async fn refuses_short_taken_weak_and_case_variant_usernames() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    w.account("bobby6", AccountRole::User).await;
    let r = w
        .send(
            "caller",
            Method::POST,
            "/api/admin/accounts",
            Some(body("bobby", "USER", STRONG, true)),
        )
        .await;
    assert_bad_request(&r, "A username must be at least 6 characters");
    let r = w
        .send(
            "caller",
            Method::POST,
            "/api/admin/accounts",
            Some(body("bobby6", "USER", STRONG, true)),
        )
        .await;
    assert_bad_request(&r, "That username is already taken");
    // A login is compared, never displayed as typed.
    let mut upper = body("BOBBY6", "USER", STRONG, true);
    upper["email"] = json!("fresh@example.com");
    let r = w
        .send("caller", Method::POST, "/api/admin/accounts", Some(upper))
        .await;
    assert_bad_request(&r, "That username is already taken");
    let mut taken_email = body("carla7", "USER", STRONG, true);
    taken_email["email"] = json!(" BOBBY6@example.com ");
    let r = w
        .send(
            "caller",
            Method::POST,
            "/api/admin/accounts",
            Some(taken_email),
        )
        .await;
    assert_bad_request(&r, "That email address is already registered");
    let r = w
        .send(
            "caller",
            Method::POST,
            "/api/admin/accounts",
            Some(body("carla7", "USER", "short", true)),
        )
        .await;
    assert_bad_request(&r, "A password must be at least 8 characters");
    assert!(w.audit("ACCOUNT_CREATED").await.is_empty());
    w.finish().await;
}

#[tokio::test]
async fn an_unreadable_request_is_a_validation_failure() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    let mut bad = body("Bad Name!", "USER", STRONG, true);
    bad.as_object_mut().unwrap().remove("role");
    let r = w
        .send("caller", Method::POST, "/api/admin/accounts", Some(bad))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.body["code"], "validation_failed");
    assert_eq!(r.body["errors"]["role"], "must not be null");
    assert!(
        r.body["errors"]["username"]
            .as_str()
            .unwrap()
            .starts_with("must match")
    );
    let r = w
        .send(
            "caller",
            Method::POST,
            "/api/admin/accounts",
            Some(body("bobby6", "ROOT", STRONG, true)),
        )
        .await;
    assert_eq!(r.body["errors"]["role"], "has an unusable value");
    let r = w
        .send(
            "caller",
            Method::PUT,
            "/api/admin/accounts/not-a-uuid",
            Some(body("bobby6", "USER", "", true)),
        )
        .await;
    assert_eq!(r.body["code"], "validation_failed");
    w.finish().await;
}

// --- who may act on whom ------------------------------------------------------------------------

#[tokio::test]
async fn an_administrator_appoints_peers_but_not_super_administrators() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::Admin).await;
    let r = w
        .send(
            "caller",
            Method::POST,
            "/api/admin/accounts",
            Some(body("bobby6", "ADMIN", STRONG, true)),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["role"], "ADMIN");
    let r = w
        .send(
            "caller",
            Method::POST,
            "/api/admin/accounts",
            Some(body("carla7", "SUPER_ADMIN", STRONG, true)),
        )
        .await;
    assert_bad_request(
        &r,
        "Only a super administrator appoints a super administrator",
    );
    w.finish().await;
}

#[tokio::test]
async fn an_administrator_may_not_edit_or_delete_another_administrator() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::Admin).await;
    let peer = w.account("other1", AccountRole::Admin).await;
    let r = w
        .send(
            "caller",
            Method::PUT,
            &format!("/api/admin/accounts/{peer}"),
            Some(body("other1", "USER", "", true)),
        )
        .await;
    assert_bad_request(
        &r,
        "Only a super administrator manages administrator accounts",
    );
    assert_eq!(w.role_of(peer).await, "ADMIN");
    let r = w
        .send(
            "caller",
            Method::DELETE,
            &format!("/api/admin/accounts/{peer}"),
            None,
        )
        .await;
    assert_bad_request(
        &r,
        "Only a super administrator manages administrator accounts",
    );
    assert!(w.exists(peer).await);
    w.finish().await;
}

#[tokio::test]
async fn an_administrator_manages_ordinary_accounts() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::Admin).await;
    let user = w.account("bobby6", AccountRole::User).await;
    let sid = w
        .state
        .sessions
        .create(&w.principal(user, "bobby6", AccountRole::User));
    let r = w
        .send(
            "caller",
            Method::PUT,
            &format!("/api/admin/accounts/{user}"),
            Some(body("bobby6", "USER", "", false)),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["enabled"], false);
    // A disabled account's open sessions end with it.
    assert!(w.state.sessions.get(&sid).is_none());
    w.finish().await;
}

#[tokio::test]
async fn a_super_administrator_manages_administrators() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    let admin = w.account("other1", AccountRole::Admin).await;
    let r = w
        .send(
            "caller",
            Method::PUT,
            &format!("/api/admin/accounts/{admin}"),
            Some(body("other1", "USER", "", true)),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["role"], "USER");
    assert_eq!(w.role_of(admin).await, "USER");
    w.finish().await;
}

#[tokio::test]
async fn an_ordinary_account_is_kept_out_by_the_route_table() {
    let Some(w) = world().await else { return };
    w.account("bobby6", AccountRole::User).await;
    let r = w
        .send("bobby6", Method::GET, "/api/admin/accounts", None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.body["code"], "forbidden");
    w.finish().await;
}

// --- keeping the deployment administrable -------------------------------------------------------

#[tokio::test]
async fn the_last_super_administrator_is_neither_demoted_nor_disabled() {
    let Some(w) = world().await else { return };
    let root = w.account("rootxx", AccountRole::SuperAdmin).await;
    let path = format!("/api/admin/accounts/{root}");
    let r = w
        .send(
            "rootxx",
            Method::PUT,
            &path,
            Some(body("rootxx", "ADMIN", "", true)),
        )
        .await;
    assert_bad_request(
        &r,
        "This is the last super administrator; appoint another one before changing this account",
    );
    let r = w
        .send(
            "rootxx",
            Method::PUT,
            &path,
            Some(body("rootxx", "SUPER_ADMIN", "", false)),
        )
        .await;
    assert_bad_request(
        &r,
        "This is the last super administrator; appoint another one before changing this account",
    );
    assert_eq!(w.role_of(root).await, "SUPER_ADMIN");
    assert!(w.audit("ACCOUNT_UPDATED").await.is_empty());
    w.finish().await;
}

/// Reached through a session opened before the caller was demoted: the principal is a snapshot,
/// so it still acts as a super administrator while the table holds only one enabled.
#[tokio::test]
async fn refuses_to_delete_the_last_enabled_super_administrator() {
    let Some(w) = world().await else { return };
    let caller = w.account("caller", AccountRole::SuperAdmin).await;
    let root = w.account("rootxx", AccountRole::SuperAdmin).await;
    let sid = w
        .state
        .sessions
        .create(&w.principal(caller, "caller", AccountRole::SuperAdmin));
    sqlx::query("UPDATE accounts SET role = 'ADMIN' WHERE id = $1")
        .bind(caller)
        .execute(&w.db.pool)
        .await
        .unwrap();
    let r = w
        .send_session(
            &sid,
            Method::DELETE,
            &format!("/api/admin/accounts/{root}"),
            None,
        )
        .await;
    assert_bad_request(
        &r,
        "This is the last super administrator; appoint another one before deleting this account",
    );
    assert!(w.exists(root).await);

    // A disabled one does not count, so it may go.
    sqlx::query("UPDATE accounts SET enabled = false WHERE id = $1")
        .bind(root)
        .execute(&w.db.pool)
        .await
        .unwrap();
    let r = w
        .send_session(
            &sid,
            Method::DELETE,
            &format!("/api/admin/accounts/{root}"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.text.is_empty());
    assert!(!w.exists(root).await);
    assert_eq!(
        w.audit("ACCOUNT_DELETED").await,
        [(Some("caller".into()), Some("rootxx".into()))]
    );
    w.finish().await;
}

#[tokio::test]
async fn an_account_cannot_delete_itself() {
    let Some(w) = world().await else { return };
    let me = w.account("caller", AccountRole::SuperAdmin).await;
    w.account("rootxx", AccountRole::SuperAdmin).await;
    let r = w
        .send(
            "caller",
            Method::DELETE,
            &format!("/api/admin/accounts/{me}"),
            None,
        )
        .await;
    assert_bad_request(&r, "An account cannot delete itself");
    assert!(w.exists(me).await);
    w.finish().await;
}

#[tokio::test]
async fn demoting_a_super_administrator_is_allowed_while_another_remains() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    let one = w.account("rootxx", AccountRole::SuperAdmin).await;
    let r = w
        .send(
            "caller",
            Method::PUT,
            &format!("/api/admin/accounts/{one}"),
            Some(body("rootxx", "ADMIN", "", true)),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["role"], "ADMIN");
    w.finish().await;
}

#[tokio::test]
async fn an_account_cannot_disable_itself() {
    let Some(w) = world().await else { return };
    let me = w.account("caller", AccountRole::SuperAdmin).await;
    w.account("rootxx", AccountRole::SuperAdmin).await;
    let r = w
        .send(
            "caller",
            Method::PUT,
            &format!("/api/admin/accounts/{me}"),
            Some(body("caller", "SUPER_ADMIN", "", false)),
        )
        .await;
    assert_bad_request(&r, "An account cannot disable itself");
    w.finish().await;
}

// --- ordinary edits -----------------------------------------------------------------------------

#[tokio::test]
async fn an_update_without_a_password_keeps_the_current_one_and_ignores_the_username() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    let bo = w.account("bobby6", AccountRole::User).await;
    let before = w.hash_of(bo).await;
    let mut edit = body("renamed", "USER", "  ", true);
    edit["displayName"] = json!("  Bobby Six ");
    let r = w
        .send(
            "caller",
            Method::PUT,
            &format!("/api/admin/accounts/{bo}"),
            Some(edit),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["username"], "bobby6");
    assert_eq!(r.body["displayName"], "Bobby Six");
    assert_eq!(r.body["email"], "renamed@example.com");
    assert_eq!(w.hash_of(bo).await, before);
    assert_eq!(
        w.audit("ACCOUNT_UPDATED").await,
        [(Some("caller".into()), Some("bobby6".into()))]
    );
    assert!(w.audit("ACCOUNT_PASSWORD_CHANGED").await.is_empty());
    w.finish().await;
}

#[tokio::test]
async fn updating_an_unknown_account_is_not_found() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    let r = w
        .send(
            "caller",
            Method::PUT,
            &format!("/api/admin/accounts/{}", Uuid::new_v4()),
            Some(body("bobby6", "USER", "", true)),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body["code"], "not_found");
    assert_eq!(r.body["detail"], "Account not found");
    w.finish().await;
}

// --- changing your own password -----------------------------------------------------------------

#[tokio::test]
async fn changing_your_own_password_requires_the_current_one() {
    let Some(w) = world().await else { return };
    let me = w.account("caller", AccountRole::SuperAdmin).await;
    let before = w.hash_of(me).await;
    let path = format!("/api/admin/accounts/{me}");

    let r = w
        .send(
            "caller",
            Method::PUT,
            &path,
            Some(body("caller", "SUPER_ADMIN", STRONG, true)),
        )
        .await;
    assert_bad_request(&r, "The current password is required to change it");
    let mut wrong = body("caller", "SUPER_ADMIN", STRONG, true);
    wrong["currentPassword"] = json!("not-the-one");
    let r = w.send("caller", Method::PUT, &path, Some(wrong)).await;
    assert_bad_request(&r, "The current password is required to change it");
    assert_eq!(w.hash_of(me).await, before);
    w.finish().await;
}

/// The right current password changes it, from a console session: every other session of the
/// account ends, the one the change is made on survives.
#[tokio::test]
async fn the_right_current_password_changes_it_and_ends_the_other_sessions() {
    let Some(w) = world().await else { return };
    let me = w.account("caller", AccountRole::SuperAdmin).await;
    let before = w.hash_of(me).await;
    let principal = w.principal(me, "caller", AccountRole::SuperAdmin);
    let mine = w.state.sessions.create(&principal);
    let elsewhere = w.state.sessions.create(&principal);

    let mut change = body("caller", "SUPER_ADMIN", STRONG, true);
    change["currentPassword"] = json!(KNOWN);
    let r = w
        .send_session(
            &mine,
            Method::PUT,
            &format!("/api/admin/accounts/{me}"),
            Some(change),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let after = w.hash_of(me).await;
    assert_ne!(after, before);
    assert!(w.state.passwords.verify(STRONG, &after).await);
    assert!(w.state.sessions.get(&mine).is_some());
    assert!(w.state.sessions.get(&elsewhere).is_none());
    assert_eq!(
        w.audit("ACCOUNT_PASSWORD_CHANGED").await,
        [(Some("caller".into()), Some("caller".into()))]
    );
    w.finish().await;
}

/// The reset case: nothing to prove, and none of the target's sessions are spared.
#[tokio::test]
async fn an_administrator_resetting_another_account_needs_no_current_password() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    let bo = w.account("bobby6", AccountRole::User).await;
    let before = w.hash_of(bo).await;
    let theirs = w
        .state
        .sessions
        .create(&w.principal(bo, "bobby6", AccountRole::User));
    let r = w
        .send(
            "caller",
            Method::PUT,
            &format!("/api/admin/accounts/{bo}"),
            Some(body("bobby6", "USER", STRONG, true)),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_ne!(w.hash_of(bo).await, before);
    assert!(w.state.sessions.get(&theirs).is_none());
    let r = w
        .send(
            "caller",
            Method::PUT,
            &format!("/api/admin/accounts/{bo}"),
            Some(body("bobby6", "USER", "bobby6", true)),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    w.finish().await;
}

// --- records ------------------------------------------------------------------------------------

async fn provider(w: &World, name: &str, slug: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO providers (id, name, slug, base_url, auth_type) VALUES ($1, $2, $3, 'https://api.example.com', 'NONE')")
        .bind(id)
        .bind(name)
        .bind(slug)
        .execute(&w.db.pool)
        .await
        .unwrap();
    id
}

async fn application(w: &World, owner: Uuid, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO applications (id, name, api_key_hash, owner_id) VALUES ($1, $2, 'x', $3)",
    )
    .bind(id)
    .bind(name)
    .bind(owner)
    .execute(&w.db.pool)
    .await
    .unwrap();
    id
}

async fn credential(w: &World, owner: Uuid, provider: Uuid, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id) \
         VALUES ($1, $2, $3, 'NONE', $4, $5)",
    )
    .bind(id)
    .bind(name)
    .bind(provider)
    .bind(format!("janus/{id}"))
    .bind(owner)
    .execute(&w.db.pool)
    .await
    .unwrap();
    id
}

async fn grant(w: &World, application: Uuid, provider: Uuid, credential: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO grants (id, application_id, provider_id, credential_id) VALUES ($1, $2, $3, $4)")
        .bind(id)
        .bind(application)
        .bind(provider)
        .bind(credential)
        .execute(&w.db.pool)
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn an_account_holding_records_is_not_deleted() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    let bo = w.account("bobby6", AccountRole::User).await;
    application(&w, bo, "orders").await;
    let r = w
        .send(
            "caller",
            Method::DELETE,
            &format!("/api/admin/accounts/{bo}"),
            None,
        )
        .await;
    assert_bad_request(
        &r,
        "This account still holds 1 service(s) and 0 API(s); hand them to another account first, or disable this one instead",
    );
    assert!(w.exists(bo).await);
    w.finish().await;
}

#[tokio::test]
async fn records_are_handed_over_by_a_super_administrator_only() {
    let Some(w) = world().await else { return };
    let caller = w.account("caller", AccountRole::SuperAdmin).await;
    w.account("admin1", AccountRole::Admin).await;
    let bo = w.account("bobby6", AccountRole::User).await;
    let api = provider(&w, "Spotify", "spotify").await;
    let app = application(&w, bo, "orders").await;
    let cred = credential(&w, bo, api, "spotify").await;

    let r = w
        .send(
            "admin1",
            Method::POST,
            &format!("/api/admin/accounts/{bo}/transfer?to={caller}"),
            None,
        )
        .await;
    assert_bad_request(
        &r,
        "Only a super administrator hands one account's records to another",
    );
    let r = w
        .send(
            "caller",
            Method::POST,
            &format!("/api/admin/accounts/{bo}/transfer"),
            None,
        )
        .await;
    assert_eq!(r.body["code"], "validation_failed");
    assert_eq!(r.body["detail"], "Parameter 'to' is required");
    let r = w
        .send(
            "caller",
            Method::POST,
            &format!("/api/admin/accounts/{bo}/transfer?to={bo}"),
            None,
        )
        .await;
    assert_bad_request(&r, "An account cannot be handed its own records");
    let r = w
        .send(
            "caller",
            Method::POST,
            &format!("/api/admin/accounts/{bo}/transfer?to={}", Uuid::new_v4()),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // The destination already activated that API: nothing moves.
    let clash = credential(&w, caller, api, "mine").await;
    let r = w
        .send(
            "caller",
            Method::POST,
            &format!("/api/admin/accounts/{bo}/transfer?to={caller}"),
            None,
        )
        .await;
    assert_bad_request(&r, "The destination account already activated Spotify");
    sqlx::query("DELETE FROM credentials WHERE id = $1")
        .bind(clash)
        .execute(&w.db.pool)
        .await
        .unwrap();

    let r = w
        .send(
            "caller",
            Method::POST,
            &format!("/api/admin/accounts/{bo}/transfer?to={caller}"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body, json!({"services": 1, "apis": 1}));
    let owner: Uuid = sqlx::query_scalar("SELECT owner_id FROM applications WHERE id = $1")
        .bind(app)
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
    assert_eq!(owner, caller);
    let owner: Uuid = sqlx::query_scalar("SELECT owner_id FROM credentials WHERE id = $1")
        .bind(cred)
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
    assert_eq!(owner, caller);
    assert_eq!(
        w.audit("ACCOUNT_RECORDS_TRANSFERRED").await,
        [(
            Some("caller".into()),
            Some("bobby6 -> caller: 1 service(s) and 1 API(s)".into())
        )]
    );
    // Now empty-handed, the account can go.
    let r = w
        .send(
            "caller",
            Method::DELETE,
            &format!("/api/admin/accounts/{bo}"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.text.is_empty());
    w.finish().await;
}

#[tokio::test]
async fn a_service_handed_over_answers_as_its_new_owner_at_once() {
    let Some(w) = world().await else { return };
    let caller = w.account("caller", AccountRole::SuperAdmin).await;
    let bo = w.account("bobby6", AccountRole::User).await;
    let app = application(&w, bo, "orders").await;
    let key = "jns_transfer-test-key";
    sqlx::query("UPDATE applications SET api_key_hash = $2 WHERE id = $1")
        .bind(app)
        .bind(w.state.passwords.hash(key).await.unwrap())
        .execute(&w.db.pool)
        .await
        .unwrap();
    let auth = || async {
        janus_core::auth::applications::authenticate_application(&w.state.db, &w.state.passwords, &w.state.api_keys, app, key)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!((auth().await.owner_id, auth().await.owner_username), (bo, "bobby6".to_string()));
    let r = w
        .send("caller", Method::POST, &format!("/api/admin/accounts/{bo}/transfer?to={caller}"), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!((auth().await.owner_id, auth().await.owner_username), (caller, "caller".to_string()));
    w.finish().await;
}

/// Disabling an account is what ends a person's access when they leave or are compromised, so it
/// ends their services' too, on the very next call: the verified key remembered in memory goes
/// with the event. Enabling it again restores them, since nothing about the service changed.
#[tokio::test]
async fn a_disabled_accounts_services_are_refused_at_once() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::SuperAdmin).await;
    let bo = w.account("bobby6", AccountRole::User).await;
    let app = application(&w, bo, "orders").await;
    let key = "jns_disabled-owner-test-key";
    sqlx::query("UPDATE applications SET api_key_hash = $2 WHERE id = $1")
        .bind(app)
        .bind(w.state.passwords.hash(key).await.unwrap())
        .execute(&w.db.pool)
        .await
        .unwrap();
    let auth = || async {
        janus_core::auth::applications::authenticate_application(&w.state.db, &w.state.passwords, &w.state.api_keys, app, key)
            .await
            .unwrap()
    };
    assert!(auth().await.is_some());
    // Verified once more, so the next answer would come from memory if the event did not drop it.
    assert!(auth().await.is_some());
    let r = w.send("caller", Method::PUT, &format!("/api/admin/accounts/{bo}"), Some(body("bobby6", "USER", "", false))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(auth().await.is_none());
    let r = w.send("caller", Method::PUT, &format!("/api/admin/accounts/{bo}"), Some(body("bobby6", "USER", "", true))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(auth().await.is_some());
    w.finish().await;
}

// --- settings -----------------------------------------------------------------------------------

#[tokio::test]
async fn settings_answer_the_stored_rotation_age_and_journal_a_change() {
    let Some(w) = world().await else { return };
    w.account("caller", AccountRole::Admin).await;
    w.account("bobby6", AccountRole::User).await;
    let r = w
        .send("bobby6", Method::GET, "/api/admin/settings", None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["keyRotationDays"], 90);
    assert!(r.body["updatedAt"].is_string());

    let r = w
        .send(
            "caller",
            Method::PUT,
            "/api/admin/settings",
            Some(json!({"keyRotationDays": 0})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["keyRotationDays"], 0);
    assert_eq!(
        w.audit("SETTINGS_UPDATED").await,
        [(Some("caller".into()), Some("keyRotationDays=0".into()))]
    );

    let r = w
        .send(
            "caller",
            Method::PUT,
            "/api/admin/settings",
            Some(json!({"keyRotationDays": -1})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        r.body["errors"]["keyRotationDays"],
        "must be greater than or equal to 0"
    );
    let r = w
        .send(
            "caller",
            Method::PUT,
            "/api/admin/settings",
            Some(json!({"keyRotationDays": 3651})),
        )
        .await;
    assert_eq!(
        r.body["errors"]["keyRotationDays"],
        "must be less than or equal to 3650"
    );
    let r = w
        .send(
            "caller",
            Method::PUT,
            "/api/admin/settings",
            Some(json!({})),
        )
        .await;
    assert_eq!(r.body["errors"]["keyRotationDays"], "is required");
    // Only administrators write them.
    let r = w
        .send(
            "bobby6",
            Method::PUT,
            "/api/admin/settings",
            Some(json!({"keyRotationDays": 30})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let days: i32 = sqlx::query_scalar("SELECT key_rotation_days FROM settings")
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
    assert_eq!(days, 0);
    assert_eq!(w.audit("SETTINGS_UPDATED").await.len(), 1);
    w.finish().await;
}

// --- the agent file -----------------------------------------------------------------------------

#[tokio::test]
async fn the_agent_file_lists_only_what_the_gateway_would_forward() {
    let Some(w) = world().await else { return };
    let bo = w.account("bobby6", AccountRole::User).await;
    w.account("carla7", AccountRole::User).await;

    let r = w
        .send("bobby6", Method::GET, "/api/admin/agent-file", None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["fileName"], "JANUS.md");
    assert_eq!(r.body["apiCount"], 0);
    let content = r.body["content"].as_str().unwrap();
    assert!(content.contains("JANUS_URL=http://localhost:8080\n"));
    assert!(content.contains("**Registry → Applications**: on this service,"));
    let r = w
        .send(
            "bobby6",
            Method::GET,
            "/api/admin/agent-file?applicationId=",
            None,
        )
        .await;
    assert_eq!(r.body["apiCount"], 0);

    let app = application(&w, bo, "orders").await;
    let spotify = provider(&w, "spotify", "spotify").await;
    let github = provider(&w, "GitHub", "github").await;
    let paused = provider(&w, "Paused", "paused").await;
    let s = credential(&w, bo, spotify, "s").await;
    let g = credential(&w, bo, github, "g").await;
    let p = credential(&w, bo, paused, "p").await;
    grant(&w, app, spotify, s).await;
    let narrowed = grant(&w, app, github, g).await;
    grant(&w, app, paused, p).await;
    sqlx::query(
        "UPDATE grants SET path_prefix = '/repos', allowed_methods = 'HEAD,GET' WHERE id = $1",
    )
    .bind(narrowed)
    .execute(&w.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE credentials SET enabled = false WHERE id = $1")
        .bind(p)
        .execute(&w.db.pool)
        .await
        .unwrap();

    let r = w
        .send(
            "bobby6",
            Method::GET,
            &format!("/api/admin/agent-file?applicationId={app}"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["apiCount"], 2);
    let content = r.body["content"].as_str().unwrap();
    assert!(content.contains(&format!(
        "JANUS_APPLICATION_ID={app}   # this service (orders)"
    )));
    assert!(content.contains(
        "- **GitHub**: `/gateway/github/…` (only `/repos` and under, only GET, HEAD)\n- **spotify**: `/gateway/spotify/…`\n"
    ));
    assert!(!content.contains("Paused"));
    let today = chrono::Utc::now()
        .date_naive()
        .format("%Y-%m-%d")
        .to_string();
    assert!(content.contains(&format!("Written {today}, and true that day.")));

    // Somebody else's service is not found, whoever asks.
    let r = w
        .send(
            "carla7",
            Method::GET,
            &format!("/api/admin/agent-file?applicationId={app}"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body["detail"], "Application not found");
    let r = w
        .send(
            "bobby6",
            Method::GET,
            "/api/admin/agent-file?applicationId=nope",
            None,
        )
        .await;
    assert_eq!(r.body["code"], "validation_failed");
    w.finish().await;
}
