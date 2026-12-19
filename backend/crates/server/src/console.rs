//! The built console (`frontend/dist`), embedded in the binary and served as the nginx image of the
//! Java deployment served it:
//!
//! - `/robots.txt`: `User-agent: *` / `Disallow: /`, as text.
//! - `/assets/*`: content-hashed files, `Cache-Control: public, max-age=31536000, immutable`; a
//!   missing one is 404, never `index.html`.
//! - anything else: the file if it exists, else `index.html` (the SPA's own routes), always
//!   `Cache-Control: no-store`.
//!
//! Backend paths never get here (see `janus_core::http::chains::is_backend_path`). When the crate
//! is built without `frontend/dist` (CI's backend job, `cargo check`), a placeholder page says so.

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../../frontend/dist"]
#[allow_missing = true]
struct Dist;

const ROBOTS: &str = "User-agent: *\nDisallow: /\n";
const PLACEHOLDER: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"robots\" content=\"noindex\"><title>Janus</title></head><body><p>The Janus console was not built into this binary (frontend/dist was missing at build time).</p></body></html>";

pub fn router() -> Router {
    Router::new().fallback(serve)
}

/// Whether a console build was embedded.
pub fn is_embedded() -> bool {
    Dist::get("index.html").is_some()
}

async fn serve(req: Request) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed").into_response();
    }
    let path = req.uri().path();
    if path == "/robots.txt" {
        return with(StatusCode::OK, "text/plain", None, Body::from(ROBOTS));
    }
    let relative = path.trim_start_matches('/');
    if path.starts_with("/assets/") {
        return match Dist::get(relative) {
            Some(file) => with(
                StatusCode::OK,
                file.metadata.mimetype(),
                Some("public, max-age=31536000, immutable"),
                Body::from(file.data.into_owned()),
            ),
            None => with(StatusCode::NOT_FOUND, "text/plain", None, Body::from("Not Found")),
        };
    }
    let file = if relative.is_empty() { None } else { Dist::get(relative) };
    let file = file.or_else(|| {
        Dist::get(&format!("{}/index.html", relative.trim_end_matches('/'))).filter(|_| !relative.is_empty())
    });
    match file.or_else(|| Dist::get("index.html")) {
        Some(file) => {
            with(StatusCode::OK, file.metadata.mimetype(), Some("no-store"), Body::from(file.data.into_owned()))
        }
        None => with(StatusCode::OK, "text/html", Some("no-store"), Body::from(PLACEHOLDER)),
    }
}

fn with(status: StatusCode, content_type: &str, cache: Option<&'static str>, body: Body) -> Response {
    let mut response = (status, body).into_response();
    let headers = response.headers_mut();
    let content_type = if content_type.starts_with("text/") && !content_type.contains("charset") {
        format!("{content_type}; charset=utf-8")
    } else {
        content_type.to_string()
    };
    if let Ok(v) = HeaderValue::from_str(&content_type) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    if let Some(cache) = cache {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    response
}
