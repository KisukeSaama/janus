//! The HTTP stack end to end, driven through the router. Tests marked "db" skip without
//! `JANUS_TEST_DATABASE_URL`.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::get;
use base64::Engine;
use http_body_util::BodyExt;
use janus_core::prelude::*;
use janus_core::testing::{self, TestDb};
use serde_json::{Value, json};
use tower::ServiceExt;

const PASSWORD: &str = "Sturdy-Passw0rd";

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Reply {
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with(&format!("{name}=")))
            .map(|c| c.split(';').next().unwrap()[name.len() + 1..].to_string())
    }

    fn set_cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with(&format!("{name}=")))
            .map(str::to_string)
    }
}

async fn send(app: &Router, req: Request<Body>) -> Reply {
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    Reply { status, headers, body }
}

fn request(method: Method, path: &str) -> axum::http::request::Builder {
    Request::builder().method(method).uri(path).header("host", "localhost:8080")
}

fn json_body(value: Value) -> Body {
    Body::from(value.to_string())
}

fn basic(user: &str, pass: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")))
}

fn assert_problem(reply: &Reply, status: u16, code: &str) {
    assert_eq!(reply.status.as_u16(), status, "{:?}", reply.body);
    assert_eq!(reply.headers["content-type"], "application/problem+json");
    assert_eq!(reply.headers["x-janus-error"], code);
    let b = &reply.body;
    assert_eq!(b["type"], "about:blank");
    assert_eq!(b["status"], status);
    assert_eq!(b["code"], code);
    assert!(b["title"].is_string() && b["detail"].is_string());
    let correlation = b["correlationId"].as_str().unwrap();
    assert_eq!(reply.headers["x-janus-correlation-id"], correlation);
    let ts = b["timestamp"].as_str().unwrap();
    assert!(ts.ends_with('Z') && chrono::DateTime::parse_from_rfc3339(ts).is_ok(), "{ts}");
}

/// An app over a lazy pool, with a couple of probe routes.
fn offline_app(vars: &[(&str, &str)]) -> Router {
    let state = testing::state_with(testing::config(vars), testing::lazy_pool());
    let routes = Router::new()
        .route("/api/admin/probe", get(|user: ConsoleUser| async move { ApiJson(json!({"user": user.username})) }))
        .route(
            "/api/admin/fail",
            get(|| async { Err::<(), _>(ApiError::internal(anyhow::anyhow!("secret internals"))) }),
        )
        .route("/gateway/{*rest}", get(|ClientIp(ip): ClientIp| async move { ip }));
    janus_core::http::app(state, routes, None)
}

#[tokio::test]
async fn ambiguous_paths_are_refused_with_a_correlation_id() {
    let app = offline_app(&[]);
    let r = send(&app, request(Method::GET, "/api/admin//session").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 400, "path_ambiguous");
    assert!(r.body.get("instance").is_none());
    let r = send(&app, request(Method::GET, "/gateway/x/../y").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 400, "path_ambiguous");
}

#[tokio::test]
async fn a_safe_correlation_id_is_echoed_and_an_unsafe_one_replaced() {
    let app = offline_app(&[]);
    let r = send(
        &app,
        request(Method::GET, "/actuator/health/liveness")
            .header("x-correlation-id", "abc-123")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, json!({"status": "UP"}));
    assert_eq!(r.headers["x-janus-correlation-id"], "abc-123");
    let r = send(
        &app,
        request(Method::GET, "/actuator/health/liveness")
            .header("x-correlation-id", "a b")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_ne!(r.headers["x-janus-correlation-id"], "a b");
}

#[tokio::test]
async fn anonymous_admin_requests_are_told_to_sign_in() {
    let app = offline_app(&[]);
    let r = send(&app, request(Method::GET, "/api/admin/probe").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 401, "not_signed_in");
    assert_eq!(r.headers["www-authenticate"], "Basic realm=\"Janus\", charset=\"UTF-8\"");
    // A page gets no challenge, so the browser shows no dialog.
    let r = send(
        &app,
        request(Method::GET, "/api/admin/probe").header("sec-fetch-mode", "cors").body(Body::empty()).unwrap(),
    )
    .await;
    assert_problem(&r, 401, "not_signed_in");
    assert!(r.headers.get("www-authenticate").is_none());
    // Unknown admin paths are refused before routing, exactly like known ones.
    let r = send(&app, request(Method::GET, "/api/admin/nothing-here").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 401, "not_signed_in");
    let r = send(&app, request(Method::GET, "/actuator/info").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 401, "not_signed_in");
}

#[tokio::test]
async fn admin_responses_carry_csrf_cookie_and_security_headers() {
    let app = offline_app(&[]);
    let r = send(&app, request(Method::GET, "/api/admin/probe").body(Body::empty()).unwrap()).await;
    let cookie = r.set_cookie("XSRF-TOKEN").expect("csrf cookie");
    assert!(cookie.ends_with("; Path=/"), "{cookie}");
    assert_eq!(r.headers["content-security-policy"], "default-src 'none'; frame-ancestors 'none'");
    assert_eq!(r.headers["x-frame-options"], "DENY");
    assert_eq!(r.headers["referrer-policy"], "no-referrer");
    assert_eq!(r.headers["x-content-type-options"], "nosniff");
    assert_eq!(r.headers["cache-control"], "no-cache, no-store, max-age=0, must-revalidate");
    // A request that already holds the cookie is not given another.
    let r = send(
        &app,
        request(Method::GET, "/api/admin/probe").header("cookie", "XSRF-TOKEN=abc").body(Body::empty()).unwrap(),
    )
    .await;
    assert!(r.set_cookie("XSRF-TOKEN").is_none());
    // Behind a TLS-terminating proxy the cookie is Secure.
    let r = send(
        &app,
        request(Method::GET, "/api/admin/probe").header("x-forwarded-proto", "https").body(Body::empty()).unwrap(),
    )
    .await;
    assert!(r.set_cookie("XSRF-TOKEN").unwrap().ends_with("; Secure"));
}

#[tokio::test]
async fn a_write_without_the_csrf_token_is_refused_before_anything_else() {
    let app = offline_app(&[]);
    let r = send(
        &app,
        request(Method::POST, "/api/admin/session")
            .header("content-type", "application/json")
            .body(json_body(json!({})))
            .unwrap(),
    )
    .await;
    assert_problem(&r, 401, "not_signed_in");
    assert!(r.set_cookie("XSRF-TOKEN").is_some());
    let r = send(
        &app,
        request(Method::POST, "/api/admin/session")
            .header("cookie", "XSRF-TOKEN=abc")
            .header("x-xsrf-token", "abd")
            .header("content-type", "application/json")
            .body(json_body(json!({})))
            .unwrap(),
    )
    .await;
    assert_problem(&r, 401, "not_signed_in");
}

#[tokio::test]
async fn validation_and_body_refusals_use_the_problem_shape() {
    let app = offline_app(&[]);
    let csrf = |b: axum::http::request::Builder| b.header("cookie", "XSRF-TOKEN=t").header("x-xsrf-token", "t");
    let r = send(
        &app,
        csrf(request(Method::POST, "/api/admin/session"))
            .header("content-type", "application/json")
            .body(json_body(json!({"username": " "})))
            .unwrap(),
    )
    .await;
    assert_problem(&r, 400, "validation_failed");
    assert_eq!(r.body["errors"], json!({"username": "must not be blank", "password": "must not be blank"}));
    assert_eq!(r.body["instance"], "/api/admin/session");

    let r = send(
        &app,
        csrf(request(Method::POST, "/api/admin/session"))
            .header("content-type", "application/json")
            .body(Body::from("{"))
            .unwrap(),
    )
    .await;
    assert_problem(&r, 400, "malformed_body");
    let r = send(&app, csrf(request(Method::POST, "/api/admin/session")).body(Body::from("x")).unwrap()).await;
    assert_problem(&r, 415, "unsupported_media_type");
}

#[tokio::test]
async fn internal_errors_say_nothing_about_themselves() {
    let state = testing::state_with(testing::config(&[]), testing::lazy_pool());
    let routes = Router::new().route(
        "/api/admin/fail",
        get(|| async { Err::<(), _>(ApiError::internal(anyhow::anyhow!("secret internals"))) }),
    );
    // Bypass authentication by asking through the oauth chain instead, which is open.
    let routes = routes
        .route("/oauth/fail", get(|| async { Err::<(), _>(ApiError::internal(anyhow::anyhow!("secret internals"))) }));
    let app = janus_core::http::app(state, routes, None);
    let r = send(&app, request(Method::GET, "/oauth/fail").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 500, "internal_error");
    assert_eq!(r.body["detail"], "The request could not be completed");
    assert!(!r.body.to_string().contains("secret internals"));
}

#[tokio::test]
async fn backend_paths_never_fall_back_to_the_console() {
    let app = offline_app(&[]);
    for path in ["/oauth/nothing", "/.well-known/nothing", "/gateway/"] {
        let r = send(&app, request(Method::POST, path).body(Body::empty()).unwrap()).await;
        assert!(
            r.status == StatusCode::NOT_FOUND || r.status == StatusCode::METHOD_NOT_ALLOWED,
            "{path}: {}",
            r.status
        );
        assert_eq!(r.headers["content-type"], "application/problem+json", "{path}");
    }
    let r = send(&app, request(Method::GET, "/oauth/nothing").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 404, "not_found");
}

#[tokio::test]
async fn the_gateway_chain_answers_preflights_and_refuses_bare_options() {
    let app = offline_app(&[]);
    let r = send(
        &app,
        request(Method::OPTIONS, "/gateway/x/y")
            .header("origin", "https://app.example")
            .header("access-control-request-method", "GET")
            .header("access-control-request-headers", "authorization")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["access-control-allow-origin"], "https://app.example");
    assert_eq!(r.headers["access-control-max-age"], "600");
    let r = send(&app, request(Method::OPTIONS, "/gateway/x/y").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 401, "authentication_required");
    let r = send(
        &app,
        request(Method::GET, "/gateway/x/y").header("content-length", "99999999").body(Body::empty()).unwrap(),
    )
    .await;
    assert_problem(&r, 413, "payload_too_large");
}

#[tokio::test]
async fn the_client_address_comes_from_trusted_proxies_only() {
    let app = offline_app(&[]);
    // The router sees 127.0.0.1 as the peer: a trusted proxy, so the header is believed.
    let r = send(
        &app,
        request(Method::GET, "/gateway/x/y")
            .header("x-forwarded-for", "6.6.6.6, 198.51.100.4")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.body, "198.51.100.4");
    let app = offline_app(&[("JANUS_TRUSTED_PROXIES", "10.0.0.0/8")]);
    let r = send(
        &app,
        request(Method::GET, "/gateway/x/y").header("x-forwarded-for", "198.51.100.4").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(r.body, "127.0.0.1");
}

#[tokio::test]
async fn the_per_address_ceiling_refuses_with_retry_after() {
    let app = offline_app(&[("JANUS_RATE_LIMIT_GATEWAY_PER_MINUTE", "60"), ("JANUS_RATE_LIMIT_GATEWAY_BURST", "2")]);
    for _ in 0..2 {
        let r = send(&app, request(Method::GET, "/gateway/x/y").body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::OK);
    }
    let r = send(&app, request(Method::GET, "/gateway/x/y").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 429, "rate_limit_client");
    assert_eq!(r.headers["retry-after"], "1");
    // Another address has its own bucket; health is never metered.
    let r = send(
        &app,
        request(Method::GET, "/gateway/x/y").header("x-forwarded-for", "198.51.100.9").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn admin_cors_admits_only_the_console_origin() {
    let app = offline_app(&[("JANUS_CORS_ORIGINS", "https://console.example")]);
    let r = send(
        &app,
        request(Method::OPTIONS, "/api/admin/probe")
            .header("origin", "https://console.example")
            .header("access-control-request-method", "PUT")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["access-control-allow-origin"], "https://console.example");
    let r = send(
        &app,
        request(Method::GET, "/api/admin/probe").header("origin", "https://evil.example").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.body, "Invalid CORS request");
}

#[tokio::test]
async fn mcp_without_a_token_is_challenged() {
    let app = offline_app(&[("JANUS_PUBLIC_URL", "https://janus.example/")]);
    let r = send(&app, request(Method::POST, "/mcp").body(Body::empty()).unwrap()).await;
    assert_problem(&r, 401, "authentication_required");
    assert_eq!(
        r.headers["www-authenticate"],
        "Bearer resource_metadata=\"https://janus.example/.well-known/oauth-protected-resource/mcp\", scope=\"janus\""
    );
    let r =
        send(&app, request(Method::POST, "/mcp").header("authorization", "Bearer nope").body(Body::empty()).unwrap())
            .await;
    assert!(r.headers["www-authenticate"].to_str().unwrap().ends_with(", error=\"invalid_token\""));
    let r =
        send(&app, request(Method::POST, "/mcp").header("origin", "https://evil.example").body(Body::empty()).unwrap())
            .await;
    assert_problem(&r, 403, "forbidden");
}

// ---------------------------------------------------------------- with a database

async fn online() -> Option<(TestDb, AppState, Router)> {
    let db = TestDb::create().await?;
    let state = testing::state_with(
        testing::config(&[("JANUS_MAX_AUTH_FAILURES", "3"), ("JANUS_ADMIN_EMAIL", "ops@example.com")]),
        db.pool.clone(),
    );
    janus_core::auth::bootstrap::initialize(&state.db, &state.passwords, PASSWORD, &state.config.admin.email)
        .await
        .unwrap();
    let routes = Router::new()
        .route("/api/admin/probe", get(|user: ConsoleUser| async move { ApiJson(json!({"user": user.username})) }))
        .route("/api/admin/accounts", get(|| async { "accounts" }));
    let app = janus_core::http::app(state.clone(), routes, None);
    Some((db, state, app))
}

#[tokio::test]
async fn bootstrap_sets_the_password_once_and_adopts_name_and_address() {
    let Some((db, state, _)) = online().await else { return };
    let (username, email, hash): (String, String, String) = sqlx::query_as(
        "SELECT username, email, password_hash FROM accounts WHERE id = '00000000-0000-0000-0000-000000000001'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(username, "kisuke");
    assert_eq!(email, "ops@example.com");
    assert!(hash.starts_with("$2a$"), "{hash}");
    // A second start reads nothing.
    let again = janus_core::auth::bootstrap::initialize(&state.db, &state.passwords, "Other-Passw0rd", "x@example.com")
        .await
        .unwrap();
    assert!(!again);
    let after: String = sqlx::query_scalar("SELECT password_hash FROM accounts WHERE username = 'kisuke'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(after, hash);
    db.drop().await;
}

#[tokio::test]
async fn the_console_signs_in_like_the_java_one() {
    let Some((db, state, app)) = online().await else { return };

    // 1. Who am I? Nobody — but the CSRF cookie is now in place.
    let r = send(
        &app,
        request(Method::GET, "/api/admin/session").header("sec-fetch-mode", "cors").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.body["detail"], "Not signed in");
    assert_eq!(r.body["title"], "Unauthorized");
    assert!(r.body.get("code").is_none() && r.headers.get("x-janus-error").is_none());
    let csrf = r.cookie("XSRF-TOKEN").unwrap();

    let post = |body: Value, extra: Option<(&str, String)>| {
        let mut b = request(Method::POST, "/api/admin/session")
            .header("sec-fetch-mode", "cors")
            .header("content-type", "application/json")
            .header("cookie", format!("XSRF-TOKEN={csrf}"))
            .header("x-xsrf-token", csrf.clone());
        if let Some((k, v)) = extra {
            b = b.header(k, v);
        }
        b.body(json_body(body)).unwrap()
    };

    // 2. A wrong password: the same bare 401, journalled.
    let r = send(&app, post(json!({"username": "kisuke", "password": "wrong"}), None)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.body.get("code").is_none());
    let denied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE action = 'ADMIN_AUTHENTICATION' AND outcome = 'DENIED' AND status_code = 401",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(denied, 1);

    // 3. The right one, typed with another case: identity and an HttpOnly, strict session cookie.
    let r = send(&app, post(json!({"username": " Kisuke ", "password": PASSWORD}), None)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["username"], "kisuke");
    assert_eq!(r.body["displayName"], "kisuke");
    assert_eq!(r.body["role"], "SUPER_ADMIN");
    assert_eq!(r.body["id"], "00000000-0000-0000-0000-000000000001");
    let set = r.set_cookie("JANUS_SESSION").unwrap();
    assert!(set.ends_with("; Path=/; HttpOnly; SameSite=Strict"), "{set}");
    let session = r.cookie("JANUS_SESSION").unwrap();
    let signed_in: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT last_signed_in_at FROM accounts WHERE username = 'kisuke'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(signed_in.is_some());
    let actor: String = sqlx::query_scalar("SELECT actor_label FROM audit_events WHERE action = 'ACCOUNT_SIGNED_IN'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(actor, "kisuke");

    let cookies = format!("XSRF-TOKEN={csrf}; JANUS_SESSION={session}");
    // 4. The session answers.
    let r =
        send(&app, request(Method::GET, "/api/admin/session").header("cookie", &cookies).body(Body::empty()).unwrap())
            .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["username"], "kisuke");
    let r =
        send(&app, request(Method::GET, "/api/admin/probe").header("cookie", &cookies).body(Body::empty()).unwrap())
            .await;
    assert_eq!(r.body, json!({"user": "kisuke"}));

    // 5. Signed in, a write without the token is forbidden rather than unauthenticated.
    let r = send(
        &app,
        request(Method::DELETE, "/api/admin/session").header("cookie", &cookies).body(Body::empty()).unwrap(),
    )
    .await;
    assert_problem(&r, 403, "forbidden");

    // 6. Unknown paths under the admin API are 404 problems once signed in; wrong methods 405.
    let r =
        send(&app, request(Method::GET, "/api/admin/nothing").header("cookie", &cookies).body(Body::empty()).unwrap())
            .await;
    assert_problem(&r, 404, "not_found");
    let r = send(
        &app,
        request(Method::PUT, "/api/admin/session")
            .header("cookie", &cookies)
            .header("x-xsrf-token", &csrf)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_problem(&r, 405, "method_not_supported");
    assert_eq!(r.body["detail"], "This endpoint does not support PUT");

    // 7. Sign out ends it on the server.
    let r = send(
        &app,
        request(Method::DELETE, "/api/admin/session")
            .header("cookie", &cookies)
            .header("x-xsrf-token", &csrf)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r =
        send(&app, request(Method::GET, "/api/admin/probe").header("cookie", &cookies).body(Body::empty()).unwrap())
            .await;
    assert_problem(&r, 401, "not_signed_in");
    assert!(state.sessions.is_empty());
    db.drop().await;
}

#[tokio::test]
async fn basic_authentication_works_and_is_throttled() {
    let Some((db, _state, app)) = online().await else { return };
    let r = send(
        &app,
        request(Method::GET, "/api/admin/probe")
            .header("authorization", basic("kisuke", PASSWORD))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, json!({"user": "kisuke"}));
    // Basic needs no CSRF token.
    let r = send(
        &app,
        request(Method::POST, "/api/admin/session")
            .header("authorization", basic("kisuke", PASSWORD))
            .header("content-type", "application/json")
            .body(json_body(json!({"username": "kisuke", "password": PASSWORD})))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    // A super administrator reaches the accounts API.
    let r = send(
        &app,
        request(Method::GET, "/api/admin/accounts")
            .header("authorization", basic("kisuke", PASSWORD))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);

    for _ in 0..3 {
        let r = send(
            &app,
            request(Method::GET, "/api/admin/probe")
                .header("authorization", basic("kisuke", "nope"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_problem(&r, 401, "not_signed_in");
    }
    let r = send(
        &app,
        request(Method::GET, "/api/admin/probe")
            .header("authorization", basic("kisuke", PASSWORD))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_problem(&r, 429, "authentication_throttled");
    let retry: u64 = r.headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!(retry > 800);
    // The block guards password comparisons, and health compares none: the same address probing
    // it is still answered, so failed sign-ins never make the container look unhealthy.
    for path in ["/actuator/health", "/actuator/health/liveness", "/actuator/health/readiness"] {
        let r = send(&app, request(Method::GET, path).body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {:?}", r.body);
    }
    let denied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE action = 'ADMIN_AUTHENTICATION' AND detail = 'Invalid administrator credentials'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(denied, 3);
    db.drop().await;
}

#[tokio::test]
async fn roles_are_enforced_by_the_route_table() {
    let Some((db, state, app)) = online().await else { return };
    let hash = state.passwords.hash(PASSWORD).await.unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, username, display_name, email, password_hash, role) VALUES ($1, 'ana', 'Ana', 'ana@example.com', $2, 'USER')",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(&hash)
    .execute(&db.pool)
    .await
    .unwrap();
    let r = send(
        &app,
        request(Method::GET, "/api/admin/accounts")
            .header("authorization", basic("ana", PASSWORD))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_problem(&r, 403, "forbidden");
    let r = send(
        &app,
        request(Method::GET, "/api/admin/probe")
            .header("authorization", basic("ana", PASSWORD))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.body, json!({"user": "ana"}));
    sqlx::query("UPDATE accounts SET enabled = FALSE WHERE username = 'ana'").execute(&db.pool).await.unwrap();
    let r = send(
        &app,
        request(Method::GET, "/api/admin/probe")
            .header("authorization", basic("ana", PASSWORD))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_problem(&r, 401, "not_signed_in");
    db.drop().await;
}

#[tokio::test]
async fn health_reports_the_database() {
    let Some((db, _state, app)) = online().await else { return };
    let r = send(&app, request(Method::GET, "/actuator/health").body(Body::empty()).unwrap()).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, json!({"status": "UP"}));
    db.drop().await;
}

#[tokio::test]
async fn audit_records_are_written_the_java_way() {
    let Some((db, state, _)) = online().await else { return };
    state.audit.record_system(AuditAction::CredentialExpired, None, Some("orders key")).await.unwrap();
    state
        .audit
        .record_gateway(GatewayEvent {
            application_id: Some(uuid::Uuid::nil()),
            owner_id: None,
            outcome: AuditOutcome::Denied,
            provider_id: None,
            method: Some("GET".into()),
            path: Some("/gateway/x/".to_string() + &"a".repeat(600)),
            status: Some(403),
            detail: Some("grant_missing".into()),
            duration: Some(std::time::Duration::from_micros(42_900)),
            correlation_id: "corr-1".into(),
        })
        .await;
    state.audit.drain().await;
    let (actor, path_len, corr, duration): (String, i32, String, Option<i32>) = sqlx::query_as(
        "SELECT actor_type, length(request_path), correlation_id, duration_ms FROM audit_events \
         WHERE action = 'GATEWAY_REQUEST'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!((actor.as_str(), path_len, corr.as_str(), duration), ("APPLICATION", 500, "corr-1", Some(42)));
    let (system, duration): (String, Option<i32>) =
        sqlx::query_as("SELECT actor_type, duration_ms FROM audit_events WHERE action = 'CREDENTIAL_EXPIRED'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!((system.as_str(), duration), ("SYSTEM", None));
    db.drop().await;
}

#[tokio::test]
async fn gateway_records_are_batched_without_losing_any() {
    let Some((db, state, _)) = online().await else { return };
    let application = uuid::Uuid::new_v4();
    let owner = uuid::Uuid::new_v4();
    let provider = uuid::Uuid::new_v4();
    // More than the queue holds, so some requests wait for room; one row cannot be stored (the
    // method column is 12 characters) and must not take its batch down with it.
    let tasks: Vec<_> = (0..3000)
        .map(|i| {
            let state = state.clone();
            tokio::spawn(async move {
                state
                    .audit
                    .record_gateway(GatewayEvent {
                        application_id: Some(application),
                        owner_id: Some(owner),
                        outcome: if i % 2 == 0 { AuditOutcome::Success } else { AuditOutcome::Denied },
                        provider_id: (i % 3 != 0).then_some(provider),
                        method: Some(if i == 7 { "M".repeat(20) } else { "GET".into() }),
                        path: Some(format!("/gateway/x/{i}")),
                        status: (i % 5 != 0).then_some(200),
                        detail: (i % 4 != 0).then(|| "MISS".to_string()),
                        duration: (i % 6 != 0).then(|| std::time::Duration::from_millis(i)),
                        correlation_id: format!("corr-{i}"),
                    })
                    .await;
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    state.audit.drain().await;
    let written: i64 =
        sqlx::query_scalar("SELECT count(DISTINCT correlation_id) FROM audit_events WHERE action = 'GATEWAY_REQUEST'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(written, 2999);
    // The duration travels with its row through the batch: present where it was measured, the
    // right one for the row, and null where it was not.
    let (timed, wrong): (i64, i64) = sqlx::query_as(
        "SELECT count(duration_ms), count(*) FILTER (WHERE 'corr-' || duration_ms <> correlation_id) FROM audit_events \
         WHERE action = 'GATEWAY_REQUEST'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!((timed, wrong), (2499, 0));
    type Row = (
        String,
        Option<String>,
        Option<String>,
        Option<uuid::Uuid>,
        String,
        Option<uuid::Uuid>,
        Option<String>,
        Option<String>,
        Option<i32>,
        Option<String>,
    );
    let row = |corr: &'static str| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_as::<_, Row>(
                "SELECT actor_type, actor_id, actor_label, owner_id, outcome, provider_id, request_method, request_path, \
                 status_code, detail FROM audit_events WHERE correlation_id = $1 AND action = 'GATEWAY_REQUEST'",
            )
            .bind(corr)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let app = Some(application.to_string());
    assert_eq!(
        row("corr-15").await,
        (
            "APPLICATION".into(),
            app.clone(),
            None,
            Some(owner),
            "DENIED".into(),
            None,
            Some("GET".into()),
            Some("/gateway/x/15".into()),
            None,
            Some("MISS".into())
        )
    );
    assert_eq!(
        row("corr-8").await,
        (
            "APPLICATION".into(),
            app,
            None,
            Some(owner),
            "SUCCESS".into(),
            Some(provider),
            Some("GET".into()),
            Some("/gateway/x/8".into()),
            Some(200),
            None
        )
    );
    db.drop().await;
}
