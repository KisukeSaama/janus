//! Against Postgres: the registry reads, API-key authentication, the journal and the admin
//! endpoints. Skipped when no test database is configured.

mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request};
use base64::Engine;
use janus_core::testing::{self, TestDb};
use janus_gateway::registry::{PgRegistry, Registry};
use janus_gateway::secrets::MemorySecrets;
use janus_gateway::traffic::Gateway;
use support::*;
use tower::ServiceExt;
use uuid::Uuid;

const BOOTSTRAP: Uuid = Uuid::from_u128(1);
const PASSWORD: &str = "Sturdy-Passw0rd";
const KEY: &str = "application-key-0123456789";

struct Db {
    db: TestDb,
    state: janus_core::state::AppState,
    app: axum::Router,
    application: Uuid,
    provider: Uuid,
    credential: Uuid,
}

async fn harness(base_url: &str) -> Option<Db> {
    let db = TestDb::create().await?;
    let state = testing::state_with(config(&[]), db.pool.clone());
    janus_core::auth::bootstrap::initialize(&state.db, &state.passwords, PASSWORD, &state.config.admin.email)
        .await
        .unwrap();
    let (application, provider, credential, grant) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "INSERT INTO providers (id, name, slug, base_url, auth_type) VALUES ($1, 'Billing', 'billing', $2, 'BEARER')",
    )
    .bind(provider)
    .bind(base_url)
    .execute(&state.db)
    .await
    .unwrap();
    let hash = state.passwords.hash(KEY).await.unwrap();
    sqlx::query("INSERT INTO applications (id, name, api_key_hash, owner_id) VALUES ($1, 'billing-app', $2, $3)")
        .bind(application)
        .bind(hash)
        .bind(BOOTSTRAP)
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id) VALUES ($1, 'billing', $2, 'BEARER', $3, $4)",
    )
    .bind(credential)
    .bind(provider)
    .bind(format!("janus/{credential}/credential"))
    .bind(BOOTSTRAP)
    .execute(&state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO grants (id, application_id, provider_id, credential_id, path_prefix, allowed_methods, rate_limit_per_minute) \
         VALUES ($1, $2, $3, $4, '/v1', 'GET,POST', 600)",
    )
    .bind(grant)
    .bind(application)
    .bind(provider)
    .bind(credential)
    .execute(&state.db)
    .await
    .unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.values.insert(format!("janus/{credential}/credential"), SECRET.into());
    janus_gateway::install(
        &state,
        Gateway::new(&state.config.gateway, Arc::new(PgRegistry(state.db.clone())), secrets),
    );
    let app = janus_core::http::app(state.clone(), janus_gateway::routes(), None);
    Some(Db { db, state, app, application, provider, credential })
}

impl Db {
    async fn call(&self, request: Request<Body>) -> Reply {
        Reply::read(self.app.clone().oneshot(request).await.unwrap()).await
    }

    fn keyed(&self, method: Method, path: &str, key: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(path)
            .header("x-janus-application-id", self.application.to_string())
            .header("x-janus-api-key", key)
            .body(Body::empty())
            .unwrap()
    }

    fn admin(&self, method: Method, path: &str) -> Request<Body> {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("kisuke:{PASSWORD}"));
        Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Basic {auth}"))
            .body(Body::empty())
            .unwrap()
    }

    async fn journal(&self, action: &str) -> Vec<(Option<Uuid>, Option<String>, Option<i32>)> {
        for _ in 0..50 {
            let rows: Vec<(Option<Uuid>, Option<String>, Option<i32>)> = sqlx::query_as(
                "SELECT provider_id, detail, status_code FROM audit_events WHERE action = $1 ORDER BY occurred_at",
            )
            .bind(action)
            .fetch_all(&self.state.db)
            .await
            .unwrap();
            if !rows.is_empty() {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Vec::new()
    }
}

#[tokio::test]
async fn reads_the_destination_and_grant_from_the_registry_and_journals_the_call() {
    let up = upstream(|_, _| answer(200, &[("cache-control", "max-age=60")], "{}")).await;
    let Some(h) = harness(&up.url).await else { return };
    let reply = h.call(h.keyed(Method::GET, "/gateway/billing/v1/invoices", KEY)).await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(up.last().header("authorization"), Some(format!("Bearer {SECRET}")));
    assert_eq!(reply.header("x-janus-ratelimit-limit"), Some("600"));
    let reply = h.call(h.keyed(Method::DELETE, "/gateway/billing/v1/invoices", KEY)).await;
    assert_eq!(reply.code(), "method_not_granted");
    let reply = h.call(h.keyed(Method::GET, "/gateway/billing/v2", KEY)).await;
    assert_eq!(reply.code(), "path_not_granted");
    let journal = h.journal("GATEWAY_REQUEST").await;
    assert!(
        journal.iter().any(|(p, d, s)| *p == Some(h.provider) && d.as_deref() == Some("MISS") && *s == Some(200)),
        "{journal:?}"
    );
    let names = PgRegistry(h.state.db.clone()).names(vec![h.provider]).await.unwrap();
    assert_eq!(names[&h.provider], ("Billing".to_string(), "billing".to_string()));
    let _ = h.credential;
    h.db.drop().await;
}

#[tokio::test]
async fn a_call_is_journalled_with_how_long_it_took() {
    // The API takes its time; a refusal never reaches it.
    let up = upstream(|_, _| {
        std::thread::sleep(Duration::from_millis(60));
        answer(200, &[], "{}")
    })
    .await;
    let Some(h) = harness(&up.url).await else { return };
    let reply = h.call(h.keyed(Method::GET, "/gateway/billing/v1/invoices", KEY)).await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    let reply = h.call(h.keyed(Method::GET, "/gateway/billing/v2", KEY)).await;
    assert_eq!(reply.code(), "path_not_granted");
    let reply = h.call(h.keyed(Method::GET, "/gateway/unknown/v1", KEY)).await;
    assert_eq!(reply.status, 404, "{}", reply.text());
    h.state.audit.drain().await;
    let rows: Vec<(String, Option<i32>)> = sqlx::query_as(
        "SELECT outcome, duration_ms FROM audit_events WHERE action = 'GATEWAY_REQUEST' ORDER BY occurred_at",
    )
    .fetch_all(&h.state.db)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    let (outcome, forwarded) = &rows[0];
    assert_eq!(outcome, "SUCCESS");
    // The whole call, so at least the API's own delay; and milliseconds, not some other unit.
    assert!(forwarded.is_some_and(|ms| (60..10_000).contains(&ms)), "{rows:?}");
    for (outcome, refused) in &rows[1..] {
        assert_eq!(outcome, "DENIED");
        assert!(refused.is_some_and(|ms| (0..10_000).contains(&ms)), "{rows:?}");
    }
    h.db.drop().await;
}

#[tokio::test]
async fn refuses_and_journals_a_wrong_application_key() {
    let up = upstream(|_, _| answer(200, &[], "{}")).await;
    let Some(h) = harness(&up.url).await else { return };
    let reply = h.call(h.keyed(Method::GET, "/gateway/billing/v1", "wrong-key-value")).await;
    assert_eq!(reply.status, 401);
    assert_eq!(reply.code(), "authentication_required");
    assert!(!h.journal("GATEWAY_AUTHENTICATION").await.is_empty());
    assert_eq!(up.hits(), 0);
    // Not a proxied call: nothing was timed.
    let timed: i64 =
        sqlx::query_scalar("SELECT count(duration_ms) FROM audit_events").fetch_one(&h.state.db).await.unwrap();
    assert_eq!(timed, 0);
    h.db.drop().await;
}

#[tokio::test]
async fn an_administrator_reads_the_traffic_and_purges_the_store() {
    let up = upstream(|_, _| answer(200, &[("cache-control", "max-age=60")], "{}")).await;
    let Some(h) = harness(&up.url).await else { return };
    h.call(h.keyed(Method::GET, "/gateway/billing/v1/a", KEY)).await;
    h.call(h.keyed(Method::GET, "/gateway/billing/v1/a", KEY)).await;
    let traffic = h.call(h.admin(Method::GET, "/api/admin/gateway/traffic")).await;
    assert_eq!(traffic.status, 200, "{}", traffic.text());
    assert_eq!(traffic.json()["cache"]["entries"], 1);
    assert_eq!(traffic.json()["cache"]["hitRatio"], 0.5);
    let purged = h.call(h.admin(Method::DELETE, "/api/admin/gateway/cache")).await;
    assert_eq!(purged.status, 200, "{}", purged.text());
    assert_eq!(purged.json()["purged"], 1);
    let journal = h.journal("GATEWAY_CACHE_PURGED").await;
    assert_eq!(journal[0].1.as_deref(), Some("1 entries"));
    let metric = h.call(h.admin(Method::GET, "/actuator/metrics/janus.gateway.requests?tag=cache:HIT")).await;
    assert_eq!(metric.status, 200, "{}", metric.text());
    assert_eq!(metric.json()["measurements"][0]["value"], 1.0);
    h.db.drop().await;
}

#[tokio::test]
async fn a_requested_credential_is_read_as_not_provided_from_the_registry() {
    let up = upstream(|_, _| answer(200, &[], "{}")).await;
    let Some(h) = harness(&up.url).await else { return };
    sqlx::query("UPDATE credentials SET awaiting_provision = TRUE, requested_at = now(), request_expires_at = now() + interval '7 days' WHERE id = $1")
        .bind(h.credential)
        .execute(&h.state.db)
        .await
        .unwrap();
    let reply = h.call(h.keyed(Method::GET, "/gateway/billing/v1/invoices", KEY)).await;
    assert_eq!(reply.status, 403, "{}", reply.text());
    assert_eq!(reply.code(), "credential_not_provided");
    assert_eq!(up.hits(), 0);
    h.db.drop().await;
}
