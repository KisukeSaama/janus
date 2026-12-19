//! `ProviderAdminControllerTest` and `ProviderDeletionIT`: the catalogue through the surface an
//! administrator uses, against a real database. Skipped without `JANUS_TEST_DATABASE_URL`.
//!
//! The Java unit test mocked the gateway's `TrafficPolicyRegistry`; here every write is observed as
//! the `RegistryEvent` the gateway subscribes to.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use janus_core::module::ModuleContext;
use janus_core::prelude::*;
use janus_core::provider_cache::ProviderCachePurger;
use janus_core::scheduler::Scheduler;
use janus_core::testing::{self, TestDb};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const PASSWORD: &str = "Sturdy-Passw0rd";
const BOOTSTRAP: Uuid = Uuid::from_u128(1);

struct Harness {
    db: TestDb,
    state: AppState,
    app: Router,
    events: Arc<Mutex<Vec<RegistryEvent>>>,
}

struct Reply {
    status: StatusCode,
    body: Value,
}

/// Private destinations allowed by default, which is what stops the validator from resolving the
/// host: an ordinary test must not need working DNS. The SSRF rules get their own harness.
async fn harness(vars: &[(&str, &str)]) -> Option<Harness> {
    let db = TestDb::create().await?;
    let state = testing::state_with(testing::config(vars), db.pool.clone());
    janus_core::auth::bootstrap::initialize(&state.db, &state.passwords, PASSWORD, &state.config.admin.email)
        .await
        .unwrap();
    let mut scheduler = Scheduler::new(state.shutdown.clone());
    janus_providers::init(&mut ModuleContext { state: state.clone(), scheduler: &mut scheduler }).unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    state.events.subscribe("test", move |e| seen.lock().unwrap().push(e.clone()));
    let app = janus_core::http::app(state.clone(), janus_providers::routes(), None);
    Some(Harness { db, state, app, events })
}

async fn permissive() -> Option<Harness> {
    harness(&[("JANUS_ALLOW_PRIVATE_DESTINATIONS", "true")]).await
}

impl Harness {
    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Reply {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("kisuke:{PASSWORD}"));
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:8080")
            .header("authorization", format!("Basic {auth}"));
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let response = self.app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply { status, body }
    }

    async fn create(&self, body: Value) -> Reply {
        self.send(Method::POST, "/api/admin/providers", Some(body)).await
    }

    async fn existing(&self) -> Uuid {
        let r = self.create(body("Spotify", "spotify", "https://api.spotify.com")).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        self.events.lock().unwrap().clear();
        r.body["id"].as_str().unwrap().parse().unwrap()
    }

    fn events(&self) -> Vec<RegistryEvent> {
        self.events.lock().unwrap().clone()
    }

    async fn audit(&self, action: &str) -> Vec<(Option<Uuid>, Option<String>)> {
        sqlx::query_as("SELECT provider_id, detail FROM audit_events WHERE action = $1 ORDER BY occurred_at")
            .bind(action)
            .fetch_all(&self.state.db)
            .await
            .unwrap()
    }

    async fn count(&self, table: &str, id: Uuid) -> i64 {
        sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE id = $1"))
            .bind(id)
            .fetch_one(&self.state.db)
            .await
            .unwrap()
    }

    async fn providers(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM providers").fetch_one(&self.state.db).await.unwrap()
    }

    /// An application, a credential of `auth_type` and a grant joining them to `provider`.
    async fn connect(&self, provider: Uuid, auth_type: &str) -> (Uuid, Uuid, Uuid) {
        let (application, credential, grant) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO applications (id, name, api_key_hash, owner_id) VALUES ($1, $2, $3, $4)")
            .bind(application)
            .bind(format!("connected-{application}"))
            .bind("$2a$10$deletion.probe.hash")
            .bind(BOOTSTRAP)
            .execute(&self.state.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(credential)
        .bind(format!("connected-{credential}"))
        .bind(provider)
        .bind(auth_type)
        .bind(format!("janus/{credential}/credential"))
        .bind(BOOTSTRAP)
        .execute(&self.state.db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO grants (id, application_id, provider_id, credential_id) VALUES ($1, $2, $3, $4)")
            .bind(grant)
            .bind(application)
            .bind(provider)
            .bind(credential)
            .execute(&self.state.db)
            .await
            .unwrap();
        (application, credential, grant)
    }

    async fn finish(self) {
        self.db.drop().await;
    }
}

fn body(name: &str, slug: &str, base_url: &str) -> Value {
    json!({"name": name, "slug": slug, "baseUrl": base_url, "enabled": true, "authType": "NONE"})
}

fn assert_code(r: &Reply, status: u16, code: &str) {
    assert_eq!(r.status.as_u16(), status, "{:?}", r.body);
    assert_eq!(r.body["code"], code, "{:?}", r.body);
}

// --- registering ---------------------------------------------------------------------------------

#[tokio::test]
async fn registers_a_destination() {
    let Some(h) = permissive().await else { return };
    let r = h.create(body("Spotify", "spotify", "https://api.spotify.com")).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["slug"], "spotify");
    assert_eq!(r.body["activated"], false);
    assert_eq!(r.body["authType"], "NONE");
    assert!(r.body.get("headerName").is_none(), "nulls are omitted");
    let id: Uuid = r.body["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(h.audit("PROVIDER_CREATED").await, vec![(Some(id), Some("spotify".into()))]);
    assert_eq!(h.events(), vec![RegistryEvent::ProviderChanged { provider_id: id }]);
    h.finish().await;
}

/// A slug identifies one shared catalogue entry across the deployment.
#[tokio::test]
async fn refuses_a_slug_already_in_use() {
    let Some(h) = permissive().await else { return };
    h.existing().await;
    let r = h.create(body("Spotify", "spotify", "https://api.spotify.com")).await;
    assert_code(&r, 400, "bad_request");
    assert_eq!(r.body["detail"], "An API with that slug already exists");
    assert_eq!(h.providers().await, 1);
    h.finish().await;
}

#[tokio::test]
async fn stores_the_destination_without_its_trailing_slash() {
    let Some(h) = permissive().await else { return };
    let r = h.create(body("Spotify", "spotify", "https://api.spotify.com/v1/")).await;
    assert_eq!(r.body["baseUrl"], "https://api.spotify.com/v1");
    h.finish().await;
}

/// One that could reach inside the deployment is refused where it is written. None of these needs
/// a resolver: a loopback name resolves locally and the rest are refused on their shape.
#[tokio::test]
async fn refuses_a_destination_that_is_not_a_public_https_url() {
    let Some(h) = harness(&[]).await else { return };
    for url in [
        "http://api.spotify.com",
        "https://localhost/v1",
        "https://127.0.0.1/v1",
        "not-a-url",
        "https://user:pass@api.spotify.com",
        "https://api.spotify.com/../x",
    ] {
        let r = h.create(body("Spotify", "spotify", url)).await;
        assert_code(&r, 400, "bad_request");
    }
    assert_eq!(h.providers().await, 0);
    h.finish().await;
}

#[tokio::test]
async fn refuses_a_slug_that_is_not_in_the_accepted_shape() {
    let Some(h) = permissive().await else { return };
    let r = h.create(body("Spotify", "Spotify Web API", "https://api.spotify.com")).await;
    assert_code(&r, 400, "validation_failed");
    assert_eq!(r.body["errors"]["slug"], "must be lowercase letters, digits, and hyphens");
    h.finish().await;
}

#[tokio::test]
async fn bean_validation_names_every_field() {
    let Some(h) = permissive().await else { return };
    let r = h
        .create(json!({"name": " ", "slug": "ok-slug", "baseUrl": "https://a.example", "enabled": true,
                       "cacheTtlSeconds": 90000, "graphqlMaxDepth": -1}))
        .await;
    assert_code(&r, 400, "validation_failed");
    assert_eq!(r.body["errors"]["name"], "must not be blank");
    assert_eq!(r.body["errors"]["authType"], "must not be null");
    assert_eq!(r.body["errors"]["cacheTtlSeconds"], "must be less than or equal to 86400");
    assert_eq!(r.body["errors"]["graphqlMaxDepth"], "must be greater than or equal to 0");
    let r = h
        .create(
            json!({"name": "x", "slug": "abc", "baseUrl": "https://a.example", "enabled": true, "authType": "NOPE"}),
        )
        .await;
    assert_code(&r, 400, "validation_failed");
    assert_eq!(r.body["errors"]["authType"], "has an unusable value");
    h.finish().await;
}

/// An unstated traffic policy takes the documented default rather than zero.
#[tokio::test]
async fn applies_the_documented_defaults_when_no_traffic_policy_is_stated() {
    let Some(h) = permissive().await else { return };
    let r = h.create(body("Spotify", "spotify", "https://api.spotify.com")).await;
    assert_eq!(r.body["cacheEnabled"], true);
    assert_eq!(r.body["cacheTtlSeconds"], 0);
    assert_eq!(r.body["rateLimitPerMinute"], 0);
    assert_eq!(r.body["allowPrivateDestination"], false);
    assert_eq!(r.body["normalizeJson"], false);
    h.finish().await;
}

#[tokio::test]
async fn a_burst_without_an_allowance_is_refused() {
    let Some(h) = permissive().await else { return };
    let mut b = body("Spotify", "spotify", "https://api.spotify.com");
    b["rateLimitBurst"] = json!(10);
    let r = h.create(b).await;
    assert_code(&r, 400, "bad_request");
    assert_eq!(r.body["detail"], "A burst is only meaningful with a per-minute rate limit");
    assert_eq!(h.providers().await, 0);
    h.finish().await;
}

#[tokio::test]
async fn a_burst_within_an_allowance_is_accepted() {
    let Some(h) = permissive().await else { return };
    let mut b = body("Spotify", "spotify", "https://api.spotify.com");
    b["rateLimitPerMinute"] = json!(600);
    b["rateLimitBurst"] = json!(60);
    let r = h.create(b).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["rateLimitBurst"], 60);
    h.finish().await;
}

#[tokio::test]
async fn trims_surrounding_space_out_of_a_name() {
    let Some(h) = permissive().await else { return };
    let r = h.create(body("  Spotify  ", "spotify", "https://api.spotify.com")).await;
    assert_eq!(r.body["name"], "Spotify");
    h.finish().await;
}

/// The strategy-specific settings are checked, normalised, and stored only where they belong.
#[tokio::test]
async fn each_strategy_keeps_only_its_own_settings() {
    let Some(h) = permissive().await else { return };
    let mut b = body("Twitch", "twitch", "https://api.twitch.tv/helix");
    b["authType"] = json!("OAUTH2_CLIENT_CREDENTIALS");
    let r = h.create(b.clone()).await;
    assert_eq!(r.body["detail"], "A token endpoint is required");
    b["tokenUrl"] = json!(" https://id.twitch.tv/oauth2/token ");
    b["headerName"] = json!("X-Ignored");
    b["clientIdHeader"] = json!("Client-Id");
    b["tokenScopes"] = json!("  ");
    let r = h.create(b).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["tokenUrl"], "https://id.twitch.tv/oauth2/token");
    assert_eq!(r.body["tokenClientAuth"], "BASIC");
    assert_eq!(r.body["clientIdHeader"], "Client-Id");
    assert!(r.body.get("headerName").is_none());
    assert!(r.body.get("tokenScopes").is_none());

    let mut b = body("Coinbase", "coinbase", "https://api.coinbase.com");
    b["authType"] = json!("HMAC_SIGNATURE");
    b["signatureAlgorithm"] = json!("HMAC_SHA256");
    b["signatureTemplate"] = json!("{timestamp}{secret}");
    let r = h.create(b.clone()).await;
    assert_code(&r, 400, "bad_request");
    assert!(r.body["detail"].as_str().unwrap().starts_with("Unknown placeholder {secret}"));
    b["signatureTemplate"] = json!("{timestamp}{method}{path}{body}");
    let r = h.create(b.clone()).await;
    assert_eq!(r.body["detail"], "A signature travels either in a header or in a query parameter; state exactly one");
    b["signatureHeader"] = json!("CB-ACCESS-SIGN");
    b["headerName"] = json!("CB-ACCESS-KEY");
    let r = h.create(b).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["signatureEncoding"], "HEX");
    assert_eq!(r.body["headerName"], "CB-ACCESS-KEY");

    let mut b = body("Half", "half", "https://api.half.com");
    b["connectionAuthorizationUrl"] = json!("https://half.com/authorize");
    let r = h.create(b).await;
    assert_eq!(r.body["detail"], "A token endpoint is required for an account connection");

    let mut b = body("Gql", "gql", "https://api.gql.com");
    b["graphqlPath"] = json!("graphql/");
    b["graphqlMaxDepth"] = json!(8);
    let r = h.create(b).await;
    assert_eq!(r.body["graphqlPath"], "/graphql");
    assert_eq!(r.body["graphqlMaxDepth"], 8);
    h.finish().await;
}

#[tokio::test]
async fn a_deployment_that_does_not_offer_local_networks_refuses_the_setting() {
    let Some(h) = harness(&[]).await else { return };
    let r = h.send(Method::GET, "/api/admin/providers/capabilities", None).await;
    assert_eq!(r.body, json!({"privateDestinations": false}));
    let mut b = body("Plex", "plex", "http://192.168.1.10:32400");
    b["allowPrivateDestination"] = json!(true);
    let r = h.create(b).await;
    assert_eq!(r.body["detail"], "This deployment does not allow destinations on a local network");
    h.finish().await;

    let Some(h) = harness(&[("JANUS_PRIVATE_DESTINATIONS_ENABLED", "true")]).await else { return };
    let r = h.send(Method::GET, "/api/admin/providers/capabilities", None).await;
    assert_eq!(r.body, json!({"privateDestinations": true}));
    let mut b = body("Plex", "plex", "http://192.168.1.10:32400");
    b["allowPrivateDestination"] = json!(true);
    let r = h.create(b).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["allowPrivateDestination"], true);
    h.finish().await;
}

// --- changing and removing -----------------------------------------------------------------------

#[tokio::test]
async fn an_edit_drops_what_the_gateway_holds_for_that_destination() {
    let Some(h) = permissive().await else { return };
    let id = h.existing().await;
    let r = h
        .send(
            Method::PUT,
            &format!("/api/admin/providers/{id}"),
            Some(body("Spotify", "spotify", "https://api.other.com")),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["baseUrl"], "https://api.other.com");
    assert_eq!(h.events(), vec![RegistryEvent::ProviderChanged { provider_id: id }]);
    assert_eq!(h.audit("PROVIDER_UPDATED").await, vec![(Some(id), Some("spotify".into()))]);
    h.finish().await;
}

/// Keeping your own slug is not a conflict with yourself.
#[tokio::test]
async fn an_edit_that_keeps_the_same_slug_is_not_a_conflict_with_itself() {
    let Some(h) = permissive().await else { return };
    let id = h.existing().await;
    let r = h
        .send(
            Method::PUT,
            &format!("/api/admin/providers/{id}"),
            Some(body("Spotify", "spotify", "https://api.spotify.com")),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    h.finish().await;
}

#[tokio::test]
async fn refuses_to_rename_onto_a_slug_already_in_use() {
    let Some(h) = permissive().await else { return };
    let id = h.existing().await;
    h.create(body("Deezer", "deezer", "https://api.deezer.com")).await;
    let r = h
        .send(
            Method::PUT,
            &format!("/api/admin/providers/{id}"),
            Some(body("Deezer", "deezer", "https://api.deezer.com")),
        )
        .await;
    assert_code(&r, 400, "bad_request");
    h.finish().await;
}

/// A changed strategy disables every credential held for it and, when the API stops storing
/// anything, queues the stored values for destruction.
#[tokio::test]
async fn a_changed_strategy_reaches_every_credential_held_for_it() {
    let Some(h) = permissive().await else { return };
    let mut b = body("TMDB", "tmdb", "https://api.themoviedb.org");
    b["authType"] = json!("BEARER");
    let id: Uuid = h.create(b).await.body["id"].as_str().unwrap().parse().unwrap();
    let (_, credential, _) = h.connect(id, "BEARER").await;
    h.events.lock().unwrap().clear();

    let r = h
        .send(
            Method::PUT,
            &format!("/api/admin/providers/{id}"),
            Some(body("TMDB", "tmdb", "https://api.themoviedb.org")),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let (auth_type, enabled, reprovision): (String, bool, bool) =
        sqlx::query_as("SELECT auth_type, enabled, requires_reprovision FROM credentials WHERE id = $1")
            .bind(credential)
            .fetch_one(&h.state.db)
            .await
            .unwrap();
    assert_eq!((auth_type.as_str(), enabled, reprovision), ("NONE", false, false));
    let queued: Vec<String> =
        sqlx::query_scalar("SELECT secret_path FROM pending_secret_deletions").fetch_all(&h.state.db).await.unwrap();
    assert_eq!(queued, vec![format!("janus/{credential}/credential")]);
    assert!(
        h.events().contains(&RegistryEvent::CredentialChanged { credential_id: credential, provider_id: Some(id) })
    );
    h.finish().await;
}

/// Withdrawing an account connection destroys what only the connection used: its own OAuth client
/// and the connected account's refresh token. The API's own value stays: it is still sent.
#[tokio::test]
async fn withdrawing_a_connection_destroys_its_client_and_the_account_token() {
    let Some(h) = permissive().await else { return };
    let mut b = body("Spotify", "spotify-connected", "https://api.spotify.com");
    b["authType"] = json!("BEARER");
    b["connectionAuthorizationUrl"] = json!("https://accounts.spotify.com/authorize");
    b["connectionTokenUrl"] = json!("https://accounts.spotify.com/api/token");
    let created = h.create(b.clone()).await;
    assert_eq!(created.status, StatusCode::OK, "{:?}", created.body);
    let id: Uuid = created.body["id"].as_str().unwrap().parse().unwrap();
    let (_, credential, _) = h.connect(id, "BEARER").await;

    b["connectionAuthorizationUrl"] = Value::Null;
    b["connectionTokenUrl"] = Value::Null;
    let r = h.send(Method::PUT, &format!("/api/admin/providers/{id}"), Some(b)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let mut queued: Vec<String> =
        sqlx::query_scalar("SELECT secret_path FROM pending_secret_deletions").fetch_all(&h.state.db).await.unwrap();
    queued.sort();
    let base = format!("janus/{credential}/credential");
    assert_eq!(queued, vec![format!("{base}/connection"), format!("{base}/refresh")]);
    h.finish().await;
}

#[tokio::test]
async fn removes_a_destination_and_what_the_gateway_held_for_it() {
    let Some(h) = permissive().await else { return };
    let id = h.existing().await;
    let r = h.send(Method::DELETE, &format!("/api/admin/providers/{id}"), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(h.count("providers", id).await, 0);
    assert_eq!(h.events(), vec![RegistryEvent::ProviderChanged { provider_id: id }]);
    assert_eq!(h.audit("PROVIDER_DELETED").await, vec![(Some(id), Some("spotify".into()))]);
    h.finish().await;
}

/// `ProviderDeletionIT`: an API an application is connected to goes with its grant and credential.
#[tokio::test]
async fn removes_an_api_that_an_application_is_connected_to() {
    let Some(h) = permissive().await else { return };
    let id = h.existing().await;
    let (application, credential, grant) = h.connect(id, "NONE").await;
    let r = h.send(Method::DELETE, &format!("/api/admin/providers/{id}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(h.count("grants", grant).await, 0);
    assert_eq!(h.count("credentials", credential).await, 0);
    assert_eq!(h.count("providers", id).await, 0);
    assert_eq!(h.count("applications", application).await, 1);
    let events = h.events();
    assert!(events.contains(&RegistryEvent::GrantChanged {
        grant_id: grant,
        application_id: application,
        provider_id: id
    }));
    assert!(events.contains(&RegistryEvent::CredentialChanged { credential_id: credential, provider_id: Some(id) }));
    // An open API stores no value, but its connection may have kept a client secret and the
    // account's refresh token beside the base path: all three go, so nothing outlives the record.
    let mut queued: Vec<String> =
        sqlx::query_scalar("SELECT secret_path FROM pending_secret_deletions").fetch_all(&h.state.db).await.unwrap();
    queued.sort();
    let base = format!("janus/{credential}/credential");
    assert_eq!(queued, vec![base.clone(), format!("{base}/connection"), format!("{base}/refresh")]);
    h.finish().await;
}

/// The durable cleanup request is committed with the metadata deletion.
#[tokio::test]
async fn queues_stored_values_for_destruction_when_removing_an_api() {
    let Some(h) = permissive().await else { return };
    let id = h.existing().await;
    let (_, credential, _) = h.connect(id, "BEARER").await;
    let r = h.send(Method::DELETE, &format!("/api/admin/providers/{id}"), None).await;
    assert_eq!(r.status, StatusCode::OK);
    // OpenBao is not running, so the queued rows stay for the retry job: the value, the
    // connection's own OAuth client and the connected account's refresh token.
    let mut queued: Vec<String> =
        sqlx::query_scalar("SELECT secret_path FROM pending_secret_deletions").fetch_all(&h.state.db).await.unwrap();
    queued.sort();
    let base = format!("janus/{credential}/credential");
    assert_eq!(queued, vec![base.clone(), format!("{base}/connection"), format!("{base}/refresh")]);
    h.finish().await;
}

#[tokio::test]
async fn purging_reports_how_much_was_dropped() {
    let Some(h) = permissive().await else { return };
    let id = h.existing().await;
    // Nothing installed: nothing to drop, still answered.
    let r = h.send(Method::DELETE, &format!("/api/admin/providers/{id}/cache"), None).await;
    assert_eq!(r.body, json!({"purged": 0}));
    h.state.extensions.insert(ProviderCachePurger::new(|_| 17));
    let r = h.send(Method::DELETE, &format!("/api/admin/providers/{id}/cache"), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, json!({"purged": 17}));
    assert!(h.events().contains(&RegistryEvent::ProviderCachePurged { provider_id: id }));
    let audit = h.audit("PROVIDER_CACHE_PURGED").await;
    assert_eq!(audit.last().unwrap().1.as_deref(), Some("spotify (17 entries)"));
    h.finish().await;
}

// --- is it still there ---------------------------------------------------------------------------

/// A refusal is still an answer: an API that says 401 to an unauthenticated HEAD is running.
#[tokio::test]
async fn reports_what_the_destination_answered() {
    let Some(h) = permissive().await else { return };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n").await;
        }
    });
    let id: Uuid = h.create(body("Local", "local", &format!("http://127.0.0.1:{port}"))).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let r = h.send(Method::POST, &format!("/api/admin/providers/{id}/ping"), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["reachable"], true);
    assert_eq!(r.body["status"], 401);
    assert_eq!(r.body["reason"], "ANSWERED");
    assert!(r.body["millis"].is_u64());
    h.finish().await;
}

/// A destination that cannot be reached names its cause rather than failing the request.
#[tokio::test]
async fn names_why_a_destination_could_not_be_reached() {
    let Some(h) = harness(&[("JANUS_ALLOW_PRIVATE_DESTINATIONS", "true"), ("JANUS_PING_TIMEOUT_SECONDS", "0")]).await
    else {
        return;
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let id: Uuid = h.create(body("Silent", "silent", &format!("http://127.0.0.1:{port}"))).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let r = h.send(Method::POST, &format!("/api/admin/providers/{id}/ping"), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["reachable"], false);
    assert_eq!(r.body["status"], 0);
    assert_eq!(r.body["reason"], "TIMED_OUT");
    drop(listener);
    h.finish().await;
}

/// Nothing leaves the process for an identifier that names no catalogue entry.
#[tokio::test]
async fn does_not_probe_a_destination_that_does_not_exist() {
    let Some(h) = permissive().await else { return };
    let r = h.send(Method::POST, &format!("/api/admin/providers/{}/ping", Uuid::new_v4()), None).await;
    assert_code(&r, 404, "not_found");
    assert_eq!(r.body["detail"], "Provider not found");
    h.finish().await;
}

// --- the shared catalogue ------------------------------------------------------------------------

#[tokio::test]
async fn lists_the_shared_catalogue_as_a_page() {
    let Some(h) = permissive().await else { return };
    let id = h.existing().await;
    h.create(body("Deezer", "deezer", "https://api.deezer.com")).await;
    h.connect(id, "NONE").await;

    let r = h.send(Method::GET, "/api/admin/providers", None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["content"].as_array().unwrap().len(), 2);
    assert_eq!(r.body["content"][0]["slug"], "deezer");
    assert_eq!(r.body["content"][0]["activated"], false);
    assert_eq!(r.body["content"][1]["activated"], true);
    assert_eq!((r.body["page"].clone(), r.body["size"].clone()), (json!(0), json!(20)));
    assert_eq!((r.body["totalElements"].clone(), r.body["totalPages"].clone()), (json!(2), json!(1)));

    let r = h.send(Method::GET, "/api/admin/providers?q=%20SPOT%20&size=1&page=0", None).await;
    assert_eq!(r.body["content"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["content"][0]["slug"], "spotify");
    let r = h.send(Method::GET, "/api/admin/providers?size=1000&page=-3", None).await;
    assert_eq!((r.body["page"].clone(), r.body["size"].clone()), (json!(0), json!(100)));
    let r = h.send(Method::GET, "/api/admin/providers?size=1&page=1", None).await;
    assert_eq!(r.body["content"][0]["slug"], "spotify");
    assert_eq!(r.body["totalPages"], 2);
    let r = h.send(Method::GET, "/api/admin/providers?page=x", None).await;
    assert_code(&r, 400, "validation_failed");
    h.finish().await;
}

/// An unknown identifier answers "not found" rather than "not allowed".
#[tokio::test]
async fn an_unknown_destination_is_not_found_rather_than_forbidden() {
    let Some(h) = permissive().await else { return };
    let id = Uuid::new_v4();
    assert_code(&h.send(Method::DELETE, &format!("/api/admin/providers/{id}"), None).await, 404, "not_found");
    let r = h
        .send(
            Method::PUT,
            &format!("/api/admin/providers/{id}"),
            Some(body("Spotify", "spotify", "https://api.spotify.com")),
        )
        .await;
    assert_code(&r, 404, "not_found");
    assert_code(&h.send(Method::DELETE, &format!("/api/admin/providers/{id}/cache"), None).await, 404, "not_found");
    assert_code(&h.send(Method::DELETE, "/api/admin/providers/not-a-uuid", None).await, 400, "validation_failed");
    h.finish().await;
}

/// Only administrators manage the catalogue; anybody signed in may read it.
#[tokio::test]
async fn an_ordinary_account_reads_the_catalogue_and_changes_nothing() {
    let Some(h) = permissive().await else { return };
    let id = h.existing().await;
    let hash = h.state.passwords.hash(PASSWORD).await.unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, username, display_name, email, password_hash, role, enabled) \
         VALUES ($1, 'reader', 'Reader', 'reader@example.com', $2, 'USER', TRUE)",
    )
    .bind(Uuid::new_v4())
    .bind(hash)
    .execute(&h.state.db)
    .await
    .unwrap();
    let as_reader = |method: Method, path: String| {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("reader:{PASSWORD}"));
        Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Basic {auth}"))
            .body(Body::empty())
            .unwrap()
    };
    let r = h.app.clone().oneshot(as_reader(Method::GET, "/api/admin/providers".into())).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = h.app.clone().oneshot(as_reader(Method::DELETE, format!("/api/admin/providers/{id}"))).await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = h.app.clone().oneshot(as_reader(Method::POST, format!("/api/admin/providers/{id}/ping"))).await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(h.count("providers", id).await, 1);
    h.finish().await;
}
