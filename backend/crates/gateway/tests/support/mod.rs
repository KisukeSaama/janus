//! A scripted upstream on 127.0.0.1, and a whole Janus stack in front of it with the gateway's
//! registry and secret store held in memory.
#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use janus_core::application_tokens::{self, ApplicationTokenResolver};
use janus_core::auth::applications::GatewayPrincipal;
use janus_core::config::Config;
use janus_core::state::AppState;
use janus_gateway::model::{AuthType, Credential, Grant, Provider};
use janus_gateway::registry::MemoryRegistry;
use janus_gateway::secrets::MemorySecrets;
use janus_gateway::traffic::Gateway;
use tower::ServiceExt;
use uuid::Uuid;

pub const TOKEN: &str = "janus-test-application-token";
pub const SECRET: &str = "upstream-secret-0123456789";

/// One request the upstream received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: Method,
    pub path: String,
    pub query: Option<String>,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
    }
}

pub type Script = Arc<dyn Fn(usize, &Seen) -> Response + Send + Sync>;

pub struct Upstream {
    pub url: String,
    pub address: SocketAddr,
    pub seen: Arc<Mutex<Vec<Seen>>>,
}

impl Upstream {
    pub fn hits(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    pub fn last(&self) -> Seen {
        self.seen.lock().unwrap().last().cloned().expect("the upstream was called")
    }
}

pub fn answer(status: u16, headers: &[(&str, &str)], body: impl Into<Body>) -> Response {
    let mut response = Response::new(body.into());
    *response.status_mut() = StatusCode::from_u16(status).unwrap();
    for (name, value) in headers {
        response.headers_mut().append(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            value.parse().unwrap(),
        );
    }
    response
}

/// An upstream answering every request through `script` (given the call's index from 0).
pub async fn upstream(script: impl Fn(usize, &Seen) -> Response + Send + Sync + 'static) -> Upstream {
    upstream_router(script, Router::new()).await
}

pub async fn upstream_router(
    script: impl Fn(usize, &Seen) -> Response + Send + Sync + 'static,
    extra: Router,
) -> Upstream {
    let script: Script = Arc::new(script);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let counter = Arc::new(AtomicUsize::new(0));
    let recorded = seen.clone();
    let app = extra.fallback(move |request: Request| {
        let script = script.clone();
        let recorded = recorded.clone();
        let counter = counter.clone();
        async move {
            let (parts, body) = request.into_parts();
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap_or_default();
            let seen = Seen {
                method: parts.method,
                path: parts.uri.path().to_string(),
                query: parts.uri.query().map(str::to_string),
                headers: parts.headers,
                body,
            };
            recorded.lock().unwrap().push(seen.clone());
            let index = counter.fetch_add(1, Ordering::SeqCst);
            script(index, &seen)
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Upstream { url: format!("http://{address}"), address, seen }
}

struct Tokens(HashMap<String, GatewayPrincipal>);

impl ApplicationTokenResolver for Tokens {
    fn resolve(&self, token: &str) -> Option<GatewayPrincipal> {
        self.0.get(token).cloned()
    }
}

pub fn principal() -> GatewayPrincipal {
    GatewayPrincipal {
        application_id: Uuid::new_v4(),
        application_name: "billing-app".into(),
        owner_id: Uuid::new_v4(),
        owner_username: "owner".into(),
        allowed_origins: BTreeSet::new(),
    }
}

/// A pool that fails at once: the journal is written and its failure logged.
pub fn pool() -> sqlx::PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://janus:janus@127.0.0.1:1/none")
        .unwrap()
}

pub fn config(extra: &[(&str, &str)]) -> Config {
    let mut vars = vec![
        ("JANUS_ALLOW_PRIVATE_DESTINATIONS", "true"),
        ("JANUS_RETRY_INITIAL_BACKOFF_MILLIS", "1"),
        ("JANUS_RETRY_MAX_BACKOFF_MILLIS", "20"),
        ("JANUS_THROTTLE_MAX_WAIT_MILLIS", "0"),
        ("JANUS_RESPONSE_TIMEOUT_SECONDS", "5"),
    ];
    vars.extend_from_slice(extra);
    janus_core::testing::config(&vars)
}

/// The whole stack: core middleware, the gateway's routes, the gateway itself.
pub struct Janus {
    pub state: AppState,
    pub gateway: Arc<Gateway>,
    pub registry: Arc<MemoryRegistry>,
    pub secrets: Arc<MemorySecrets>,
    pub principal: GatewayPrincipal,
    pub app: Router,
}

/// What one call needs: a destination, a credential for it, and a grant to the application.
pub struct Fixture {
    pub provider: Provider,
    pub credential: Credential,
    pub grant: Grant,
}

impl Janus {
    pub fn start(extra: &[(&str, &str)]) -> Self {
        let state = janus_core::testing::state_with(config(extra), pool());
        let principal = principal();
        let mut tokens = HashMap::new();
        tokens.insert(TOKEN.to_string(), principal.clone());
        application_tokens::install(&state, Arc::new(Tokens(tokens)));
        let registry = Arc::new(MemoryRegistry::default());
        let secrets = Arc::new(MemorySecrets::default());
        let gateway = janus_gateway::install(
            &state,
            Gateway::new(&state.config.gateway, registry.clone(), secrets.clone()),
        );
        let app = janus_core::http::app(state.clone(), janus_gateway::routes(), None);
        Self { state, gateway, registry, secrets, principal, app }
    }

    /// A destination at `base_url` with a bearer credential holding [`SECRET`].
    pub fn fixture(&self, slug: &str, base_url: &str, auth: AuthType) -> Fixture {
        let provider = Provider::new(slug, base_url);
        let credential = Credential::new(&provider, auth);
        let grant = Grant::new(self.principal.application_id, &provider, credential.clone());
        Fixture { provider, credential, grant }
    }

    pub fn register(&self, fixture: &Fixture) {
        self.secrets.values.insert(fixture.credential.secret_path.clone(), SECRET.to_string());
        self.registry.providers.lock().unwrap().push(fixture.provider.clone());
        self.registry.grants.lock().unwrap().push(fixture.grant.clone());
    }

    /// Registers a default bearer destination named `billing` in front of `upstream`.
    pub fn billing(&self, upstream: &Upstream) -> Fixture {
        let fixture = self.fixture("billing", &upstream.url, AuthType::Bearer);
        self.register(&fixture);
        fixture
    }

    pub async fn call(&self, request: axum::http::Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(request).await.unwrap();
        Reply::read(response).await
    }

    pub async fn get(&self, path: &str) -> Reply {
        self.call(request(Method::GET, path).body(Body::empty()).unwrap()).await
    }
}

pub fn request(method: Method, path: &str) -> axum::http::request::Builder {
    axum::http::Request::builder().method(method).uri(path).header("authorization", format!("Bearer {TOKEN}"))
}

#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Reply {
    pub async fn read(response: Response) -> Self {
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Self { status, headers, body }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
    }

    /// The problem document's `code`, and the header that says Janus refused.
    pub fn code(&self) -> String {
        let code = self.json()["code"].as_str().unwrap_or_default().to_string();
        assert_eq!(self.header("x-janus-error"), Some(code.as_str()), "{}", self.text());
        code
    }

    pub fn cache(&self) -> Option<&str> {
        self.header("x-janus-cache")
    }
}
