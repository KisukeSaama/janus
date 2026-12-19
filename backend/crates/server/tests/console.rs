//! The assembled application: every module router merges without a clash, and the console is
//! served the way nginx served it.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn app() -> axum::Router {
    let state = janus_core::testing::state(janus_core::testing::lazy_pool());
    // As `run` does: the modules' own state has to exist before their handlers are reached.
    let mut scheduler = janus_core::scheduler::Scheduler::new(state.shutdown.clone());
    janus_server::init_modules(&mut janus_core::module::ModuleContext {
        state: state.clone(),
        scheduler: &mut scheduler,
    })
    .expect("modules initialise");
    janus_server::app(state)
}

async fn get(path: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    let response = app()
        .oneshot(
            Request::builder().method(Method::GET).uri(path).header("host", "localhost").body(Body::empty()).unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn robots_are_turned_away() {
    let (status, headers, body) = get("/robots.txt").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "User-agent: *\nDisallow: /\n");
    assert!(headers["content-type"].to_str().unwrap().starts_with("text/plain"));
    assert_eq!(headers["x-robots-tag"], "noindex, nofollow, noarchive, nosnippet");
}

#[tokio::test]
async fn console_routes_get_the_page_uncached_with_the_console_policy() {
    for path in ["/", "/applications", "/documentation/gateway"] {
        let (status, headers, body) = get(path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers["cache-control"], "no-store", "{path}");
        assert!(headers["content-type"].to_str().unwrap().starts_with("text/html"));
        assert!(headers["content-security-policy"].to_str().unwrap().starts_with("default-src 'self'"));
        assert!(headers.get("pragma").is_none());
        assert!(body.contains("<html"), "{path}");
    }
}

#[tokio::test]
async fn a_missing_asset_is_not_the_page() {
    let (status, _, body) = get("/assets/index-missing.js").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!body.contains("<html"));
}

#[tokio::test]
async fn backend_paths_are_never_the_page() {
    for path in ["/oauth/missing", "/.well-known/missing", "/gateway/x"] {
        let (status, headers, _) = get(path).await;
        assert_ne!(status, StatusCode::OK, "{path}");
        assert_eq!(headers["content-type"], "application/problem+json", "{path}");
    }
}
