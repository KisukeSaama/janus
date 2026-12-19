//! The gateway's secret cache, against a stand-in for OpenBao's KV v2 API.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use janus_core::events::RegistryEvent;
use janus_core::state::AppState;
use janus_core::testing;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Default)]
struct Vault {
    values: Mutex<HashMap<String, String>>,
    reads: AtomicUsize,
}

impl Vault {
    fn set(&self, path: &str, value: &str) {
        self.values.lock().unwrap().insert(path.into(), value.into());
    }
    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

async fn serve(vault: Arc<Vault>) -> String {
    async fn read(State(v): State<Arc<Vault>>, Path(path): Path<String>) -> (StatusCode, axum::Json<Value>) {
        v.reads.fetch_add(1, Ordering::SeqCst);
        match v.values.lock().unwrap().get(&path) {
            Some(value) => (StatusCode::OK, axum::Json(json!({"data": {"data": {"value": value}}}))),
            None => (StatusCode::NOT_FOUND, axum::Json(json!({}))),
        }
    }
    async fn write(
        State(v): State<Arc<Vault>>,
        Path(path): Path<String>,
        axum::Json(body): axum::Json<Value>,
    ) -> StatusCode {
        v.set(&path, body["data"]["value"].as_str().unwrap());
        StatusCode::OK
    }
    async fn destroy(State(v): State<Arc<Vault>>, Path(path): Path<String>) -> StatusCode {
        v.values.lock().unwrap().remove(&path);
        StatusCode::NO_CONTENT
    }
    let app = Router::new()
        .route("/v1/secret/data/{*path}", get(read).post(write))
        .route("/v1/secret/metadata/{*path}", delete(destroy))
        .with_state(vault);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

async fn state(ttl: &str) -> (Arc<Vault>, AppState) {
    state_over(ttl, testing::lazy_pool()).await
}

async fn state_over(ttl: &str, pool: sqlx::PgPool) -> (Arc<Vault>, AppState) {
    let vault = Arc::new(Vault::default());
    let address = serve(vault.clone()).await;
    let config = testing::config(&[
        ("OPENBAO_ADDR", address.as_str()),
        ("OPENBAO_TOKEN", "test-token"),
        ("JANUS_SECRET_CACHE_TTL_SECONDS", ttl),
    ]);
    (vault, testing::state_with(config, pool))
}

#[tokio::test]
async fn a_secret_is_read_from_the_vault_once_within_the_ttl() {
    let (vault, state) = state("60").await;
    vault.set("janus/api/1", "first");
    assert_eq!(state.openbao.read_cached("janus/api/1").await.unwrap(), "first");
    assert_eq!(state.openbao.read_cached("janus/api/1").await.unwrap(), "first");
    assert_eq!(vault.reads(), 1);
    // The uncached read still goes to the vault.
    state.openbao.read("janus/api/1").await.unwrap();
    assert_eq!(vault.reads(), 2);
    // A failed read is not remembered.
    assert!(state.openbao.read_cached("janus/api/2").await.is_err());
    assert!(state.openbao.read_cached("janus/api/2").await.is_err());
    assert_eq!(vault.reads(), 4);
}

#[tokio::test]
async fn writing_or_deleting_through_janus_is_seen_at_once() {
    let (vault, state) = state("60").await;
    state.openbao.write("janus/api/1", "first").await.unwrap();
    assert_eq!(state.openbao.read_cached("janus/api/1").await.unwrap(), "first");
    state.openbao.write("janus/api/1", "second").await.unwrap();
    assert_eq!(state.openbao.read_cached("janus/api/1").await.unwrap(), "second");
    state.openbao.delete("janus/api/1").await.unwrap();
    assert!(state.openbao.read_cached("janus/api/1").await.is_err());
    assert_eq!(vault.reads(), 3);
}

#[tokio::test]
async fn the_deletion_queue_forgets_the_paths_before_reaching_the_vault() {
    let Some(db) = testing::TestDb::create().await else { return };
    let (vault, state) = state_over("60", db.pool.clone()).await;
    vault.set("janus/api/1", "first");
    state.openbao.read_cached("janus/api/1").await.unwrap();
    let mut tx = state.db.begin().await.unwrap();
    let pending = state.secret_deletions.enqueue(&mut tx, &["janus/api/1".to_string()]).await.unwrap();
    tx.commit().await.unwrap();
    state.secret_deletions.destroy_after_commit(pending);
    // Whether or not the background destruction has run yet, the old value is gone from memory.
    vault.set("janus/api/1", "replaced");
    assert_eq!(state.openbao.read_cached("janus/api/1").await.unwrap(), "replaced");
    db.drop().await;
}

#[tokio::test]
async fn credential_and_api_changes_forget_every_cached_secret() {
    let (vault, state) = state("60").await;
    for (path, event) in [
        ("janus/api/1", RegistryEvent::CredentialChanged { credential_id: Uuid::new_v4(), provider_id: None }),
        ("janus/api/2", RegistryEvent::ProviderChanged { provider_id: Uuid::new_v4() }),
    ] {
        vault.set(path, "before");
        assert_eq!(state.openbao.read_cached(path).await.unwrap(), "before");
        // Changed behind Janus's back: the cache keeps answering until told.
        vault.set(path, "after");
        assert_eq!(state.openbao.read_cached(path).await.unwrap(), "before");
        state.events.publish(event);
        assert_eq!(state.openbao.read_cached(path).await.unwrap(), "after");
    }
}

#[tokio::test]
async fn a_value_changed_in_the_vault_is_seen_after_the_ttl() {
    let (vault, state) = state("1").await;
    vault.set("janus/api/1", "before");
    state.openbao.read_cached("janus/api/1").await.unwrap();
    vault.set("janus/api/1", "after");
    assert_eq!(state.openbao.read_cached("janus/api/1").await.unwrap(), "before");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(state.openbao.read_cached("janus/api/1").await.unwrap(), "after");
}

#[tokio::test]
async fn a_zero_ttl_turns_the_cache_off() {
    let (vault, state) = state("0").await;
    vault.set("janus/api/1", "value");
    for _ in 0..3 {
        state.openbao.read_cached("janus/api/1").await.unwrap();
    }
    assert_eq!(vault.reads(), 3);
}
