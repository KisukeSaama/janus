//! Helpers for the oauth crate's integration tests.
#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use janus_core::prelude::*;
use janus_core::scheduler::Scheduler;
use janus_core::testing::{self, TestDb};
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

pub const PASSWORD: &str = "Sturdy-Passw0rd";

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
    pub text: String,
}

pub struct World {
    pub db: TestDb,
    pub state: AppState,
    pub app: Router,
}

/// A migrated database, the module initialised over it, and the whole HTTP stack.
pub async fn world(vars: &[(&str, &str)]) -> Option<World> {
    let db = TestDb::create().await?;
    let state = testing::state_with(testing::config(vars), db.pool.clone());
    let mut scheduler = Scheduler::new(state.shutdown.clone());
    janus_oauth::init(&mut ModuleContext { state: state.clone(), scheduler: &mut scheduler }).expect("init");
    let app = janus_core::http::app(state.clone(), janus_oauth::routes(), None);
    Some(World { db, state, app })
}

impl World {
    pub async fn send(&self, req: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let body = serde_json::from_str(&text).unwrap_or(Value::Null);
        Reply { status, headers, body, text }
    }

    pub async fn form(&self, path: &str, body: &str) -> Reply {
        self.send(
            request(Method::POST, path)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    /// An application holding a key nobody else knows, owned by the bootstrap account.
    pub async fn application(&self) -> (Uuid, String) {
        let id = Uuid::new_v4();
        let key = format!("jns_rotation_probe_{id}");
        let hash = self.state.passwords.hash(&key).await.unwrap();
        sqlx::query("INSERT INTO applications (id, name, api_key_hash, owner_id) VALUES ($1, $2, $3, $4)")
            .bind(id)
            .bind(format!("rotation-{id}"))
            .bind(hash)
            .bind(janus_core::auth::BOOTSTRAP_ID)
            .execute(&self.db.pool)
            .await
            .unwrap();
        (id, key)
    }

    /// An enabled account whose password was set an hour ago.
    pub async fn account(&self, role: AccountRole) -> ConsoleUser {
        let id = Uuid::new_v4();
        let username = format!("u{}", &id.simple().to_string()[..12]);
        sqlx::query(
            "INSERT INTO accounts (id, username, display_name, email, password_hash, role, enabled, password_changed_at) \
             VALUES ($1, $2, $3, $4, '!', $5, TRUE, now() - interval '1 hour')",
        )
        .bind(id)
        .bind(&username)
        .bind(format!("Name {username}"))
        .bind(format!("{username}@example.com"))
        .bind(role.as_str())
        .execute(&self.db.pool)
        .await
        .unwrap();
        ConsoleUser {
            id,
            username: username.clone(),
            display_name: format!("Name {username}"),
            role,
            assistant: None,
            session_id: None,
            acting: None,
        }
    }

    /// An account that can sign in with HTTP Basic, for the console's endpoints.
    pub async fn console_account(&self, role: AccountRole) -> ConsoleUser {
        let user = self.account(role).await;
        let hash = self.state.passwords.hash(PASSWORD).await.unwrap();
        sqlx::query(
            "UPDATE accounts SET password_hash = $2, password_changed_at = now() - interval '1 hour' WHERE id = $1",
        )
        .bind(user.id)
        .bind(hash)
        .execute(&self.db.pool)
        .await
        .unwrap();
        user
    }

    /// A console request as `user`, signed with HTTP Basic (so CSRF does not apply).
    pub async fn console(&self, user: &ConsoleUser, method: Method, path: &str, body: Option<Value>) -> Reply {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("{}:{PASSWORD}", user.username));
        let mut builder = request(method, path).header("authorization", format!("Basic {auth}"));
        let body = match body {
            Some(v) => {
                builder = builder.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        self.send(builder.body(body).unwrap()).await
    }

    /// An application owned by `owner`, holding a key nobody else knows.
    pub async fn application_of(&self, owner: Uuid, name: &str) -> Uuid {
        let id = Uuid::new_v4();
        let hash = self.state.passwords.hash(&format!("jns_unknown_{id}")).await.unwrap();
        sqlx::query("INSERT INTO applications (id, name, api_key_hash, owner_id) VALUES ($1, $2, $3, $4)")
            .bind(id)
            .bind(name)
            .bind(hash)
            .bind(owner)
            .execute(&self.db.pool)
            .await
            .unwrap();
        id
    }

    pub async fn count(&self, sql: &str, id: Uuid) -> i64 {
        sqlx::query_scalar::<_, i64>(sql).bind(id).fetch_one(&self.db.pool).await.unwrap()
    }

    pub async fn done(self) {
        self.db.drop().await;
    }
}

pub fn request(method: Method, path: &str) -> axum::http::request::Builder {
    Request::builder().method(method).uri(path).header("host", "localhost:8080")
}

/// The value of a query parameter in a URL.
pub fn query_param(url: &str, name: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    parsed.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}
