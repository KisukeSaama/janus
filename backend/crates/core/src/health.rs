//! `/actuator/health` (+ `/liveness`, `/readiness`) like Spring Boot Actuator with
//! `show-details: never`: `{"status":"UP"}`, or 503 `{"status":"DOWN"}` when the database does not
//! answer. Liveness and readiness report the application's own state, as the probe groups do.
//!
//! `/actuator/metrics` lists no names (`{"names":[]}`, SUPER_ADMIN only); the one metric there is,
//! `janus.gateway.requests`, is served by the gateway crate at its own path.

use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::json;

use crate::state::AppState;

const ACTUATOR_JSON: &str = "application/vnd.spring-boot.actuator.v3+json";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/actuator/health", get(health))
        .route("/actuator/health/liveness", get(up))
        .route("/actuator/health/readiness", get(readiness))
        .route("/actuator/metrics", get(metrics))
}

fn status(code: StatusCode, up: bool) -> Response {
    let body = json!({"status": if up { "UP" } else { "DOWN" }}).to_string();
    let mut response = (code, body).into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(ACTUATOR_JSON));
    response
}

async fn database_up(state: &AppState) -> bool {
    let probe = sqlx::query("SELECT 1").execute(&state.db);
    matches!(tokio::time::timeout(Duration::from_secs(5), probe).await, Ok(Ok(_)))
}

async fn health(State(state): State<AppState>) -> Response {
    if database_up(&state).await {
        status(StatusCode::OK, true)
    } else {
        status(StatusCode::SERVICE_UNAVAILABLE, false)
    }
}

async fn up() -> Response {
    status(StatusCode::OK, true)
}

async fn readiness(State(state): State<AppState>) -> Response {
    if state.shutdown.is_cancelled() {
        status(StatusCode::SERVICE_UNAVAILABLE, false)
    } else {
        status(StatusCode::OK, true)
    }
}

async fn metrics() -> Response {
    let mut response = json!({"names": []}).to_string().into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(ACTUATOR_JSON));
    response
}
