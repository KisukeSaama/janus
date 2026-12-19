//! The journal and the notifications against a real PostgreSQL, through the full HTTP stack where a
//! controller is concerned (`AuditAdminControllerTest`, `AuditWindowIT`, `AuditRetentionSweepIT`,
//! `NotificationAdminControllerTest`, `CredentialExpiryMonitorTest`). Every test skips without
//! `JANUS_TEST_DATABASE_URL`.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use janus_audit::journal::{self, Window};
use janus_audit::notifications::mailer::ExpiryMailer;
use janus_audit::notifications::monitor::{CredentialExpiryMonitor, Thresholds};
use janus_audit::notifications::{ExpiryStage, Notification};
use janus_audit::retention::{self, Retention};
use janus_core::prelude::*;
use janus_core::testing::{self, TestDb};
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const PASSWORD: &str = "Sturdy-Passw0rd";
const KISUKE: Uuid = Uuid::from_u128(1);

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }
    fn text(&self) -> String {
        String::from_utf8(self.bytes.clone()).unwrap()
    }
}

struct Harness {
    db: TestDb,
    state: AppState,
    app: Router,
}

async fn harness() -> Option<Harness> {
    let db = TestDb::create().await?;
    let state = testing::state_with(testing::config(&[("JANUS_ADMIN_EMAIL", "ops@example.com")]), db.pool.clone());
    janus_core::auth::bootstrap::initialize(&state.db, &state.passwords, PASSWORD, &state.config.admin.email)
        .await
        .unwrap();
    let app = janus_core::http::app(state.clone(), janus_audit::routes(), None);
    Some(Harness { db, state, app })
}

impl Harness {
    async fn send(&self, method: Method, path: &str, user: &str) -> Reply {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{PASSWORD}"));
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:8080")
            .header("authorization", format!("Basic {auth}"))
            .body(Body::empty())
            .unwrap();
        let response = self.app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes().to_vec();
        Reply { status, headers, bytes }
    }

    async fn get(&self, path: &str) -> Reply {
        self.send(Method::GET, path, "kisuke").await
    }

    async fn account(&self, username: &str) -> Uuid {
        let id = Uuid::new_v4();
        let hash = self.state.passwords.hash(PASSWORD).await.unwrap();
        sqlx::query(
            "INSERT INTO accounts (id, username, display_name, email, password_hash, role) VALUES ($1, $2, $2, $3, $4, 'USER')",
        )
        .bind(id)
        .bind(username)
        .bind(format!("{username}@example.com"))
        .bind(hash)
        .execute(&self.db.pool)
        .await
        .unwrap();
        id
    }
}

fn assert_problem(reply: &Reply, status: u16, code: &str) {
    assert_eq!(reply.status.as_u16(), status, "{}", reply.text());
    assert_eq!(reply.headers["content-type"], "application/problem+json");
    assert_eq!(reply.json()["code"], code);
}

async fn event(db: &PgPool, owner: Option<Uuid>, action: &str, outcome: &str, occurred_at: DateTime<Utc>) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO audit_events (id, occurred_at, actor_type, action, outcome, request_method, request_path, \
         status_code, correlation_id, owner_id) VALUES ($1, $2, 'APPLICATION', $3, $4, 'GET', '/spotify/v1/me', 200, $5, $6)",
    )
    .bind(id)
    .bind(occurred_at)
    .bind(action)
    .bind(outcome)
    .bind(format!("correlation-{id}"))
    .bind(owner)
    .execute(db)
    .await
    .unwrap();
    id
}

async fn ids(db: &PgPool, owner: Uuid) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM audit_events WHERE owner_id = $1").bind(owner).fetch_all(db).await.unwrap();
    ids.sort();
    ids
}

fn sorted(mut v: Vec<Uuid>) -> Vec<Uuid> {
    v.sort();
    v
}

// --- AuditWindowIT ---------------------------------------------------------------------------------

fn wide(owner: Uuid, outcome: Option<&str>) -> Window {
    Window {
        outcome: outcome.map(str::to_string),
        ..Window::of(owner, Utc::now() - Duration::hours(1), Utc::now() + Duration::hours(1))
    }
}

#[tokio::test]
async fn the_window_reads_an_owners_events_and_narrows_by_outcome_and_time() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let owner = Uuid::new_v4();
    let success = event(db, Some(owner), "GATEWAY_REQUEST", "SUCCESS", Utc::now()).await;
    let denied = event(db, Some(owner), "GATEWAY_REQUEST", "DENIED", Utc::now()).await;
    event(db, Some(Uuid::new_v4()), "GATEWAY_REQUEST", "SUCCESS", Utc::now()).await;

    let page = journal::page(db, &wide(owner, None), 0, 50).await.unwrap();
    assert_eq!(page.total_elements, 2);
    assert_eq!(sorted(page.content.iter().map(|e| e.id).collect()), sorted(vec![success, denied]));

    let page = journal::page(db, &wide(owner, Some("DENIED")), 0, 50).await.unwrap();
    assert_eq!(page.content.iter().map(|e| e.id).collect::<Vec<_>>(), vec![denied]);

    // The upper bound is exclusive, so a window that ends before an event stops short of it.
    let early = Window { until: Utc::now() - Duration::minutes(30), ..wide(owner, None) };
    assert!(journal::page(db, &early, 0, 50).await.unwrap().content.is_empty());

    let rows = journal::search(db, &wide(owner, None), journal::MAX_EXPORT_ROWS, 0).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(janus_audit::csv::render(&rows).lines().count(), 3);
    h.db.drop().await;
}

// --- AuditAdminControllerTest, end to end ---------------------------------------------------------

#[tokio::test]
async fn the_console_reads_its_own_journal_a_page_at_a_time() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let base = DateTime::parse_from_rfc3339("2026-08-01T08:30:00Z").unwrap().with_timezone(&Utc);
    let newest = event(db, Some(KISUKE), "GATEWAY_REQUEST", "DENIED", base).await;
    let older = event(db, Some(KISUKE), "GATEWAY_REQUEST", "SUCCESS", base - Duration::hours(2)).await;
    event(db, Some(Uuid::new_v4()), "GATEWAY_REQUEST", "DENIED", base).await;
    event(db, None, "CREDENTIAL_EXPIRED", "SUCCESS", base).await; // a system event: nobody's

    let r = h.get("/api/admin/audit-events").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = r.json();
    assert_eq!(body["totalElements"], 2);
    assert_eq!(body["totalPages"], 1);
    assert_eq!(body["page"], 0);
    assert_eq!(body["size"], 50);
    let first = &body["content"][0];
    assert_eq!(first["id"], newest.to_string());
    assert_eq!(first["occurredAt"], "2026-08-01T08:30:00Z");
    assert_eq!(first["actorType"], "APPLICATION");
    assert_eq!(first["requestPath"], "/spotify/v1/me");
    assert_eq!(first["statusCode"], 200);
    assert!(first.get("actorId").is_none() && first.get("providerId").is_none() && first.get("ownerId").is_none());
    // Journalled without a duration: the field is there and says so.
    assert_eq!(first.get("durationMs"), Some(&Value::Null));
    assert_eq!(body["content"][1]["id"], older.to_string());

    let r = h.get("/api/admin/audit-events?page=1&size=1").await;
    let body = r.json();
    assert_eq!(body["content"][0]["id"], older.to_string());
    assert_eq!(body["totalPages"], 2);
    assert_eq!(body["size"], 1);

    let r = h.get("/api/admin/audit-events?from=2026-08-01T08:00:00Z&to=2026-08-01T09:00:00Z&outcome=DENIED").await;
    assert_eq!(r.json()["totalElements"], 1);
    let r = h.get("/api/admin/audit-events?from=2026-08-01T08:00:00Z&outcome=SUCCESS").await;
    assert_eq!(r.json()["totalElements"], 0);
    let r = h.get("/api/admin/audit-events?outcome=%20").await;
    assert_eq!(r.json()["totalElements"], 2);

    // Somebody else sees nothing of it.
    h.account("ada").await;
    let r = h.send(Method::GET, "/api/admin/audit-events", "ada").await;
    assert_eq!(r.json()["totalElements"], 0);
    h.db.drop().await;
}

#[tokio::test]
async fn the_console_is_told_what_is_wrong_with_a_window() {
    let Some(h) = harness().await else { return };
    let r = h.get("/api/admin/audit-events?from=2026-08-02T00:00:00Z&to=2026-08-01T00:00:00Z").await;
    assert_problem(&r, 400, "bad_request");
    assert_eq!(r.json()["detail"], "The range must start before it ends");
    let r = h.get("/api/admin/audit-events/export?from=2026-08-02T00:00:00Z&to=2026-08-01T00:00:00Z").await;
    assert_problem(&r, 400, "bad_request");

    let r = h.get("/api/admin/audit-events?size=500").await;
    assert_problem(&r, 400, "validation_failed");
    assert_eq!(r.json()["errors"]["list.size"], "must be less than or equal to 200");
    let r = h.get("/api/admin/audit-events?from=tomorrow").await;
    assert_problem(&r, 400, "validation_failed");
    assert_eq!(r.json()["detail"], "Parameter 'from' has an unusable value");
    h.db.drop().await;
}

#[tokio::test]
async fn the_export_carries_the_same_window_as_a_file() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let base = DateTime::parse_from_rfc3339("2026-08-01T08:30:00Z").unwrap().with_timezone(&Utc);
    event(db, Some(KISUKE), "GATEWAY_REQUEST", "ERROR", base).await;
    event(db, Some(KISUKE), "GATEWAY_REQUEST", "ERROR", base - Duration::days(1)).await;
    event(db, Some(KISUKE), "GATEWAY_REQUEST", "SUCCESS", base).await;

    let r = h.get("/api/admin/audit-events/export?from=2026-08-01T08:00:00Z&outcome=ERROR").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "text/csv;charset=UTF-8");
    let disposition = r.headers["content-disposition"].to_str().unwrap();
    assert!(disposition.starts_with("attachment; filename=\"janus-activity-"), "{disposition}");
    assert!(disposition.ends_with(".csv\""));
    let text = r.text();
    assert!(text.starts_with("\u{FEFF}occurred_at,"));
    assert!(text.contains("/spotify/v1/me"));
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(text.contains("\"2026-08-01T08:30:00Z\",\"APPLICATION\",,,\"GATEWAY_REQUEST\",\"ERROR\""));
    h.db.drop().await;
}

// --- The redesigned console's filters, summary and durations --------------------------------------

/// One event, stated in full.
struct Stated<'a> {
    owner: Uuid,
    actor_type: &'a str,
    actor_id: Option<String>,
    actor_label: Option<&'a str>,
    action: &'a str,
    outcome: &'a str,
    provider: Option<Uuid>,
    path: Option<&'a str>,
    detail: Option<&'a str>,
    duration_ms: Option<i32>,
    at: DateTime<Utc>,
}

impl Stated<'_> {
    fn call(owner: Uuid, application: Uuid, provider: Option<Uuid>, at: DateTime<Utc>) -> Stated<'static> {
        Stated {
            owner,
            actor_type: "APPLICATION",
            actor_id: Some(application.to_string()),
            actor_label: None,
            action: "GATEWAY_REQUEST",
            outcome: "SUCCESS",
            provider,
            path: Some("/v1/charges"),
            detail: Some("MISS"),
            duration_ms: Some(12),
            at,
        }
    }

    fn change(owner: Uuid, action: &'static str, at: DateTime<Utc>) -> Stated<'static> {
        Stated {
            owner,
            actor_type: "ADMIN",
            actor_id: Some(owner.to_string()),
            actor_label: Some("kisuke"),
            action,
            outcome: "SUCCESS",
            provider: None,
            path: None,
            detail: None,
            duration_ms: None,
            at,
        }
    }

    async fn write(self, db: &PgPool) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO audit_events (id, occurred_at, actor_type, actor_id, actor_label, owner_id, action, outcome, \
             provider_id, request_method, request_path, status_code, detail, correlation_id, duration_ms) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'GET', $10, 200, $11, $12, $13)",
        )
        .bind(id)
        .bind(self.at)
        .bind(self.actor_type)
        .bind(self.actor_id)
        .bind(self.actor_label)
        .bind(self.owner)
        .bind(self.action)
        .bind(self.outcome)
        .bind(self.provider)
        .bind(self.path)
        .bind(self.detail)
        .bind(format!("correlation-{id}"))
        .bind(self.duration_ms)
        .execute(db)
        .await
        .unwrap();
        id
    }
}

async fn application(db: &PgPool, owner: Uuid, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO applications (id, name, api_key_hash, owner_id) VALUES ($1, $2, 'x', $3)")
        .bind(id)
        .bind(name)
        .bind(owner)
        .execute(db)
        .await
        .unwrap();
    id
}

async fn provider(db: &PgPool, slug: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO providers (id, name, slug, base_url, auth_type) VALUES ($1, $2, $2, 'https://api.example.com', 'BEARER')",
    )
    .bind(id)
    .bind(slug)
    .execute(db)
    .await
    .unwrap();
    id
}

const NONE: Vec<Uuid> = Vec::new();

/// The identifiers a listing answers, in its order.
fn listed(reply: &Reply) -> Vec<Uuid> {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let body = reply.json();
    let ids: Vec<Uuid> =
        body["content"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().parse().unwrap()).collect();
    assert_eq!(body["totalElements"], ids.len(), "the count is filtered like the page");
    ids
}

#[tokio::test]
async fn the_journal_narrows_by_kind_service_and_api() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let at = DateTime::parse_from_rfc3339("2026-08-01T08:30:00Z").unwrap().with_timezone(&Utc);
    let (billing, mailer) = (application(db, KISUKE, "billing").await, application(db, KISUKE, "mailer").await);
    let (stripe, sendgrid) = (provider(db, "stripe").await, provider(db, "sendgrid").await);
    let billing_stripe = Stated::call(KISUKE, billing, Some(stripe), at).write(db).await;
    let billing_sendgrid =
        Stated { outcome: "DENIED", ..Stated::call(KISUKE, billing, Some(sendgrid), at - Duration::minutes(1)) }
            .write(db)
            .await;
    let mailer_sendgrid = Stated::call(KISUKE, mailer, Some(sendgrid), at - Duration::minutes(2)).write(db).await;
    let unrouted = Stated::call(KISUKE, mailer, None, at - Duration::minutes(3)).write(db).await;
    let created = Stated::change(KISUKE, "APPLICATION_CREATED", at - Duration::minutes(4)).write(db).await;
    let granted =
        Stated { provider: Some(stripe), ..Stated::change(KISUKE, "GRANT_CREATED", at - Duration::minutes(5)) }
            .write(db)
            .await;

    let r = h.get("/api/admin/audit-events?kind=gateway").await;
    assert_eq!(listed(&r), vec![billing_stripe, billing_sendgrid, mailer_sendgrid, unrouted]);
    let first = &r.json()["content"][0];
    assert_eq!(first["durationMs"], 12);
    assert_eq!(first["providerId"], stripe.to_string());
    let r = h.get("/api/admin/audit-events?kind=admin").await;
    assert_eq!(listed(&r), vec![created, granted]);
    assert_eq!(r.json()["content"][0]["durationMs"], Value::Null);
    assert_eq!(r.json()["content"][0]["actorLabel"], "kisuke");

    let r = h.get(&format!("/api/admin/audit-events?applicationId={billing}")).await;
    assert_eq!(listed(&r), vec![billing_stripe, billing_sendgrid]);
    // An API's events are the calls made to it and the changes that named it.
    let r = h.get(&format!("/api/admin/audit-events?providerId={stripe}")).await;
    assert_eq!(listed(&r), vec![billing_stripe, granted]);
    let r = h.get(&format!("/api/admin/audit-events?providerId={stripe}&kind=gateway")).await;
    assert_eq!(listed(&r), vec![billing_stripe]);

    // Every filter combines with every other, with the outcome, the span and the paging.
    let r = h.get(&format!("/api/admin/audit-events?applicationId={billing}&providerId={sendgrid}")).await;
    assert_eq!(listed(&r), vec![billing_sendgrid]);
    let r = h.get(&format!("/api/admin/audit-events?providerId={sendgrid}&outcome=SUCCESS")).await;
    assert_eq!(listed(&r), vec![mailer_sendgrid]);
    let r = h.get(&format!("/api/admin/audit-events?applicationId={mailer}&kind=admin")).await;
    assert_eq!(listed(&r), NONE);
    let r = h.get(&format!("/api/admin/audit-events?applicationId={mailer}&from=2026-08-01T08:27:30Z")).await;
    assert_eq!(listed(&r), vec![mailer_sendgrid]);
    let r = h.get("/api/admin/audit-events?kind=gateway&page=1&size=3").await;
    let body = r.json();
    assert_eq!((body["totalElements"].as_i64(), body["totalPages"].as_i64()), (Some(4), Some(2)));
    assert_eq!(body["content"][0]["id"], unrouted.to_string());

    // The file carries the same filters as the page.
    let r = h.get(&format!("/api/admin/audit-events/export?applicationId={billing}&kind=gateway")).await;
    assert_eq!(r.text().lines().count(), 3, "{}", r.text());

    for bad in ["kind=traffic", "applicationId=billing", "providerId=1"] {
        let r = h.get(&format!("/api/admin/audit-events?{bad}")).await;
        assert_problem(&r, 400, "validation_failed");
    }
    h.db.drop().await;
}

#[tokio::test]
async fn the_journal_is_searched_as_text_and_never_as_a_pattern() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let at = DateTime::parse_from_rfc3339("2026-08-01T08:30:00Z").unwrap().with_timezone(&Utc);
    let billing = application(db, KISUKE, "Billing worker").await;
    let stripe = provider(db, "stripe-eu").await;
    let by_path =
        Stated { path: Some("/v1/Invoices/42"), ..Stated::call(KISUKE, Uuid::new_v4(), None, at) }.write(db).await;
    let by_detail = Stated {
        detail: Some("grant_missing: 100% of_quota"),
        ..Stated::call(KISUKE, Uuid::new_v4(), None, at - Duration::minutes(1))
    }
    .write(db)
    .await;
    let by_label =
        Stated { actor_label: Some("Urahara"), ..Stated::change(KISUKE, "SETTINGS_UPDATED", at) }.write(db).await;
    let by_service = Stated::call(KISUKE, billing, None, at - Duration::minutes(2)).write(db).await;
    let by_api = Stated::call(KISUKE, Uuid::new_v4(), Some(stripe), at - Duration::minutes(3)).write(db).await;

    let find = async |q: &str| {
        let mut ids = listed(&h.get(&format!("/api/admin/audit-events?q={q}")).await);
        ids.sort();
        ids
    };
    // Case is ignored, and the text may sit anywhere in the value.
    assert_eq!(find("invoices").await, vec![by_path]);
    assert_eq!(find("GRANT_MISSING").await, vec![by_detail]);
    assert_eq!(find("rahar").await, vec![by_label]);
    assert_eq!(find("billing%20w").await, vec![by_service]);
    assert_eq!(find("STRIPE").await, vec![by_api]);
    assert_eq!(find("%20%20v1/invoices%20").await, vec![by_path], "surrounding blanks are not searched for");
    assert_eq!(find("nothing-like-it").await, NONE);

    // The operator's own characters are searched for, not obeyed: `%` and `_` match themselves.
    assert_eq!(find("%25").await, vec![by_detail], "a percent sign matches only itself");
    assert_eq!(find("100%25").await, vec![by_detail]);
    assert_eq!(find("of_quota").await, vec![by_detail]);
    assert_eq!(find("of%25quota").await, NONE);
    assert_eq!(find("v1_Invoices").await, NONE, "an underscore is not any character");
    assert_eq!(find("%5C").await, NONE, "the escape character is text too");
    // And a quote ends nothing: the text is a bound parameter.
    assert_eq!(find("'%20OR%20'1'='1").await, NONE);
    assert_eq!(find("');%20DROP%20TABLE%20audit_events;%20--").await, NONE);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events").fetch_one(db).await.unwrap();
    assert_eq!(left, 5);

    // It combines with the other filters, and its length is bounded.
    let r = h.get("/api/admin/audit-events?q=v1&kind=admin").await;
    assert_eq!(listed(&r), NONE);
    let r = h.get(&format!("/api/admin/audit-events?q=charges&applicationId={billing}")).await;
    assert_eq!(listed(&r), vec![by_service]);
    let r = h.get(&format!("/api/admin/audit-events?q={}", "a".repeat(100))).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = h.get(&format!("/api/admin/audit-events?q={}", "a".repeat(101))).await;
    assert_problem(&r, 400, "validation_failed");
    assert_eq!(r.json()["detail"], "Parameter 'q' must be at most 100 characters");
    h.db.drop().await;
}

#[tokio::test]
async fn the_summary_counts_the_calls_of_a_span_and_those_that_failed() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let at = DateTime::parse_from_rfc3339("2026-08-01T08:30:00Z").unwrap().with_timezone(&Utc);
    let app = Uuid::new_v4();
    for (outcome, minutes) in [("SUCCESS", 0), ("SUCCESS", 1), ("DENIED", 2), ("THROTTLED", 3), ("ERROR", 4)] {
        Stated { outcome, ..Stated::call(KISUKE, app, None, at - Duration::minutes(minutes)) }.write(db).await;
    }
    // Not calls: a change, and a refused sign-in.
    Stated::change(KISUKE, "GRANT_CREATED", at).write(db).await;
    Stated { outcome: "DENIED", ..Stated::change(KISUKE, "ADMIN_AUTHENTICATION", at) }.write(db).await;

    let r = h.get("/api/admin/audit-events/summary").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.text(), r#"{"calls":5,"failed":3}"#);
    // From inclusive, to exclusive, like the listing.
    let r = h.get("/api/admin/audit-events/summary?from=2026-08-01T08:27:00Z&to=2026-08-01T08:30:00Z").await;
    assert_eq!(r.json(), serde_json::json!({"calls": 3, "failed": 2}));
    let r = h.get("/api/admin/audit-events/summary?from=2027-01-01T00:00:00Z").await;
    assert_eq!(r.json(), serde_json::json!({"calls": 0, "failed": 0}));

    let r = h.get("/api/admin/audit-events/summary?from=2026-08-02T00:00:00Z&to=2026-08-01T00:00:00Z").await;
    assert_problem(&r, 400, "bad_request");
    let r = h.get("/api/admin/audit-events/summary?to=soon").await;
    assert_problem(&r, 400, "validation_failed");
    h.db.drop().await;
}

#[tokio::test]
async fn nobody_reads_or_counts_somebody_elses_events_through_a_filter() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let ada = h.account("ada").await;
    let at = Utc::now() - Duration::minutes(5);
    let theirs = application(db, KISUKE, "billing").await;
    let stripe = provider(db, "stripe").await;
    let call = Stated {
        outcome: "ERROR",
        actor_label: Some("billing-secret-label"),
        ..Stated::call(KISUKE, theirs, Some(stripe), at)
    }
    .write(db)
    .await;

    // Its owner finds it every way there is.
    for filter in [
        format!("applicationId={theirs}"),
        format!("providerId={stripe}"),
        "kind=gateway".into(),
        "q=billing".into(),
        "q=charges".into(),
        "q=stripe".into(),
    ] {
        assert_eq!(listed(&h.get(&format!("/api/admin/audit-events?{filter}")).await), vec![call], "{filter}");
    }
    assert_eq!(h.get("/api/admin/audit-events/summary").await.json(), serde_json::json!({"calls": 1, "failed": 1}));

    // Somebody else, naming the same service, API and text, finds nothing and counts nothing: not
    // even with a service of the same name, or with an event of their own that names the service.
    application(db, ada, "billing").await;
    let own = Stated::change(ada, "SETTINGS_UPDATED", at).write(db).await;
    for filter in [
        format!("applicationId={theirs}"),
        format!("providerId={stripe}"),
        "kind=gateway".into(),
        "q=billing".into(),
        "q=charges".into(),
        "q=stripe".into(),
        "q=%25".into(),
    ] {
        let r = h.send(Method::GET, &format!("/api/admin/audit-events?{filter}"), "ada").await;
        assert_eq!(listed(&r), NONE, "{filter}");
        let r = h.send(Method::GET, &format!("/api/admin/audit-events/export?{filter}"), "ada").await;
        assert_eq!(r.text().lines().count(), 1, "{filter}: {}", r.text());
    }
    let r = h.send(Method::GET, "/api/admin/audit-events", "ada").await;
    assert_eq!(listed(&r), vec![own]);
    let r = h.send(Method::GET, "/api/admin/audit-events/summary", "ada").await;
    assert_eq!(r.json(), serde_json::json!({"calls": 0, "failed": 0}));

    // A service that changed hands keeps its past with whoever owned it then: its new owner does
    // not find the old calls by its name, and its old owner no longer finds them by a name that is
    // no longer theirs to read.
    sqlx::query("UPDATE applications SET owner_id = $2, name = 'renamed-by-ada' WHERE id = $1")
        .bind(theirs)
        .bind(ada)
        .execute(db)
        .await
        .unwrap();
    let r = h.send(Method::GET, "/api/admin/audit-events?q=renamed", "ada").await;
    assert_eq!(listed(&r), NONE);
    assert_eq!(listed(&h.get("/api/admin/audit-events?q=renamed").await), NONE);
    assert_eq!(listed(&h.get(&format!("/api/admin/audit-events?applicationId={theirs}")).await), vec![call]);

    // Signed out, there is nothing to ask.
    let anonymous = Request::builder()
        .uri("/api/admin/audit-events/summary")
        .header("host", "localhost:8080")
        .body(Body::empty())
        .unwrap();
    assert_eq!(h.app.clone().oneshot(anonymous).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    h.db.drop().await;
}

// --- AuditRetentionSweepIT -------------------------------------------------------------------------

fn keeping(traffic: u32, administrative: u32, batch: u32) -> Retention {
    Retention::new(traffic, administrative, batch).unwrap()
}

#[tokio::test]
async fn the_trim_removes_by_age_and_by_nothing_else() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let now = Utc::now();
    let ago = |days: i64| now - Duration::days(days);

    // Traffic past its age goes, recent traffic stays.
    let owner = Uuid::new_v4();
    event(db, Some(owner), "GATEWAY_REQUEST", "SUCCESS", ago(45)).await;
    let recent = event(db, Some(owner), "GATEWAY_REQUEST", "DENIED", ago(5)).await;
    retention::trim(db, keeping(30, 365, 5000), now).await.unwrap();
    assert_eq!(ids(db, owner).await, vec![recent]);

    // Administrative history outlives the traffic around it.
    let owner = Uuid::new_v4();
    event(db, Some(owner), "GATEWAY_REQUEST", "SUCCESS", ago(120)).await;
    event(db, Some(owner), "ADMIN_AUTHENTICATION", "DENIED", ago(120)).await;
    let created = event(db, Some(owner), "CREDENTIAL_CREATED", "SUCCESS", ago(120)).await;
    let purge = event(db, Some(owner), "GATEWAY_CACHE_PURGED", "SUCCESS", ago(120)).await;
    let signed_in = event(db, Some(owner), "ACCOUNT_SIGNED_IN", "SUCCESS", ago(120)).await;
    retention::trim(db, keeping(30, 365, 5000), now).await.unwrap();
    assert_eq!(ids(db, owner).await, sorted(vec![created, purge, signed_in]));

    // ...until it ages out too.
    let owner = Uuid::new_v4();
    event(db, Some(owner), "CREDENTIAL_CREATED", "SUCCESS", ago(400)).await;
    let last_year = event(db, Some(owner), "CREDENTIAL_CREATED", "SUCCESS", ago(300)).await;
    retention::trim(db, keeping(30, 365, 5000), now).await.unwrap();
    assert_eq!(ids(db, owner).await, vec![last_year]);
    h.db.drop().await;
}

#[tokio::test]
async fn the_trim_leaves_everything_alone_when_both_ages_are_zero() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let owner = Uuid::new_v4();
    event(db, Some(owner), "GATEWAY_REQUEST", "SUCCESS", Utc::now() - Duration::days(1000)).await;
    event(db, Some(owner), "CREDENTIAL_CREATED", "SUCCESS", Utc::now() - Duration::days(1000)).await;
    assert_eq!(retention::trim(db, keeping(0, 0, 5000), Utc::now()).await.unwrap(), 0);
    assert_eq!(ids(db, owner).await.len(), 2);
    h.db.drop().await;
}

#[tokio::test]
async fn the_trim_removes_a_backlog_a_batch_at_a_time() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let owner = Uuid::new_v4();
    for i in 0..7 {
        event(db, Some(owner), "GATEWAY_REQUEST", "SUCCESS", Utc::now() - Duration::days(45 + i)).await;
    }
    assert_eq!(retention::trim(db, keeping(30, 0, 2), Utc::now()).await.unwrap(), 7);
    assert!(ids(db, owner).await.is_empty());
    h.db.drop().await;
}

// --- notifications ---------------------------------------------------------------------------------

struct Secret {
    credential: Uuid,
    provider: Uuid,
}

async fn secret(db: &PgPool, owner: Uuid, name: &str, expires_at: DateTime<Utc>) -> Secret {
    let provider = Uuid::new_v4();
    let credential = Uuid::new_v4();
    sqlx::query("INSERT INTO providers (id, name, slug, base_url, auth_type) VALUES ($1, 'Payments', $2, 'https://api.example.com', 'BEARER')")
        .bind(provider)
        .bind(format!("payments-{}", provider.simple()))
        .execute(db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id, expires_at) \
         VALUES ($1, $2, $3, 'BEARER', $4, $5, $6)",
    )
    .bind(credential)
    .bind(name)
    .bind(provider)
    .bind(format!("janus/{credential}"))
    .bind(owner)
    .bind(expires_at)
    .execute(db)
    .await
    .unwrap();
    Secret { credential, provider }
}

fn monitor(db: &PgPool) -> CredentialExpiryMonitor {
    let mailer = ExpiryMailer::new(None, testing::config(&[]).notifications.email, chrono_tz::Tz::UTC);
    CredentialExpiryMonitor::new(db.clone(), Thresholds::new(30, 7).unwrap(), mailer)
}

fn fixed_now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-08-10T09:00:00Z").unwrap().with_timezone(&Utc)
}

async fn announce(h: &Harness, now: DateTime<Utc>) -> Vec<Notification> {
    monitor(&h.db.pool).announce_committed(&h.state.audit, now).await.unwrap()
}

async fn standing(db: &PgPool) -> Vec<(Uuid, String)> {
    sqlx::query_as("SELECT credential_id, stage FROM notifications ORDER BY created_at").fetch_all(db).await.unwrap()
}

async fn claimed(db: &PgPool, credential: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT expiry_stage_notified FROM credentials WHERE id = $1")
        .bind(credential)
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_sweep_announces_the_stage_once_and_journals_it() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let now = fixed_now();
    let s = secret(db, KISUKE, "payments-live", now + Duration::days(5)).await;

    let raised = announce(&h, now).await;
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].stage, ExpiryStage::Warning);
    assert_eq!(raised[0].credential_name, "payments-live");
    assert_eq!(raised[0].provider_name, "Payments");
    assert_eq!(raised[0].owner_id, KISUKE);
    assert_eq!(claimed(db, s.credential).await.as_deref(), Some("WARNING"));
    let (action, provider, detail, actor): (String, Option<Uuid>, Option<String>, String) =
        sqlx::query_as("SELECT action, provider_id, detail, actor_type FROM audit_events").fetch_one(db).await.unwrap();
    assert_eq!(action, "CREDENTIAL_EXPIRY_WARNING");
    assert_eq!(provider, Some(s.provider));
    assert_eq!(detail.as_deref(), Some("payments-live expires in 5 day(s)"));
    assert_eq!(actor, "SYSTEM");

    // The claim is the whole idempotency story: a second sweep moves no row, so it says nothing.
    assert!(announce(&h, now).await.is_empty());
    let audits: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events").fetch_one(db).await.unwrap();
    assert_eq!(audits, 1);
    assert_eq!(standing(db).await.len(), 1);
    h.db.drop().await;
}

#[tokio::test]
async fn the_sweep_ignores_far_deadlines_and_disabled_secrets() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let now = fixed_now();
    let far = secret(db, KISUKE, "far", now + Duration::days(45)).await;
    let off = secret(db, KISUKE, "off", now + Duration::days(2)).await;
    sqlx::query("UPDATE credentials SET enabled = false WHERE id = $1").bind(off.credential).execute(db).await.unwrap();

    assert!(announce(&h, now).await.is_empty());
    assert_eq!(claimed(db, far.credential).await, None);
    assert_eq!(claimed(db, off.credential).await, None);
    h.db.drop().await;
}

#[tokio::test]
async fn a_stage_reached_again_restates_its_row() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let now = fixed_now();
    let s = secret(db, KISUKE, "payments-live", now + Duration::days(5)).await;
    let first = announce(&h, now).await.remove(0);
    // Read, then its claim given back (as a withdrawal elsewhere would have done).
    sqlx::query("UPDATE notifications SET read_at = $1, created_at = $1")
        .bind(now - Duration::days(40))
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE credentials SET expiry_stage_notified = NULL").execute(db).await.unwrap();

    let later = now + Duration::hours(1);
    let raised = announce(&h, later).await;
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].id, first.id);
    assert_eq!(raised[0].created_at, later);
    assert_eq!(raised[0].read_at, None);
    assert_eq!(standing(db).await, vec![(s.credential, "WARNING".to_string())]);
    h.db.drop().await;
}

#[tokio::test]
async fn a_moved_or_disabled_deadline_withdraws_its_announcement_and_rearms_it() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let now = fixed_now();
    let s = secret(db, KISUKE, "payments-live", now + Duration::days(5)).await;
    announce(&h, now).await;

    // Postponed: the warning is wrong now, and the claim is given back.
    sqlx::query("UPDATE credentials SET expires_at = $2 WHERE id = $1")
        .bind(s.credential)
        .bind(now + Duration::days(120))
        .execute(db)
        .await
        .unwrap();
    assert!(announce(&h, now).await.is_empty());
    assert!(standing(db).await.is_empty());
    assert_eq!(claimed(db, s.credential).await, None);

    // Brought back in, then disabled: withdrawn again, and announced again once switched back on.
    sqlx::query("UPDATE credentials SET expires_at = $2 WHERE id = $1")
        .bind(s.credential)
        .bind(now + Duration::days(3))
        .execute(db)
        .await
        .unwrap();
    assert_eq!(announce(&h, now).await.len(), 1);
    sqlx::query("UPDATE credentials SET enabled = false WHERE id = $1").bind(s.credential).execute(db).await.unwrap();
    assert!(announce(&h, now).await.is_empty());
    assert!(standing(db).await.is_empty());
    assert_eq!(claimed(db, s.credential).await, None);
    sqlx::query("UPDATE credentials SET enabled = true WHERE id = $1").bind(s.credential).execute(db).await.unwrap();
    assert_eq!(announce(&h, now).await.len(), 1);
    h.db.drop().await;
}

#[tokio::test]
async fn a_worse_stage_replaces_the_earlier_one() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let now = fixed_now();
    let s = secret(db, KISUKE, "payments-live", now + Duration::days(25)).await;
    assert_eq!(announce(&h, now).await[0].stage, ExpiryStage::Notice);

    // Still true the next day: left alone.
    assert!(announce(&h, now + Duration::days(1)).await.is_empty());
    assert_eq!(standing(db).await, vec![(s.credential, "NOTICE".to_string())]);

    let raised = announce(&h, now + Duration::days(22)).await;
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].stage, ExpiryStage::Warning);
    assert_eq!(standing(db).await, vec![(s.credential, "WARNING".to_string())]);

    let raised = announce(&h, now + Duration::days(26)).await;
    assert_eq!(raised[0].stage, ExpiryStage::Expired);
    assert_eq!(standing(db).await, vec![(s.credential, "EXPIRED".to_string())]);
    h.db.drop().await;
}

// --- NotificationAdminControllerTest, end to end --------------------------------------------------

#[tokio::test]
async fn the_feed_carries_the_stage_its_tone_and_the_unread_count() {
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let now = Utc::now();
    secret(db, KISUKE, "payments-live", now + Duration::days(4)).await;
    let ada = h.account("ada").await;
    secret(db, ada, "their-key", now + Duration::days(2)).await;
    announce(&h, now).await;

    let r = h.get("/api/admin/notifications").await;
    assert_eq!(r.status, StatusCode::OK);
    let body = r.json();
    assert_eq!(body["unread"], 1);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    let item = &body["items"][0];
    assert_eq!(item["stage"], "WARNING");
    assert_eq!(item["severity"], "WARN");
    assert_eq!(item["credentialName"], "payments-live");
    assert_eq!(item["providerName"], "Payments");
    assert!(item["expiresAt"].is_string());
    assert!(item.get("readAt").is_none());
    assert!(item.get("daysRemaining").is_none());
    let mine = item["id"].as_str().unwrap().to_string();

    // Reading one stamps it once.
    let r = h.send(Method::POST, &format!("/api/admin/notifications/{mine}/read"), "kisuke").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let stamped = r.json()["readAt"].as_str().unwrap().to_string();
    let r = h.send(Method::POST, &format!("/api/admin/notifications/{mine}/read"), "kisuke").await;
    assert_eq!(r.json()["readAt"], stamped);

    let r = h.get("/api/admin/notifications?unreadOnly=true").await;
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 0);
    assert_eq!(r.json()["unread"], 0);
    let r = h.get("/api/admin/notifications?unreadOnly=false").await;
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 1);

    // Somebody else's announcement does not exist from here, and acting on it changes nothing.
    let theirs: Uuid =
        sqlx::query_scalar("SELECT id FROM notifications WHERE owner_id = $1").bind(ada).fetch_one(db).await.unwrap();
    let r = h.send(Method::POST, &format!("/api/admin/notifications/{theirs}/read"), "kisuke").await;
    assert_problem(&r, 404, "not_found");
    assert_eq!(r.json()["detail"], "Notification not found");
    let r = h.send(Method::DELETE, &format!("/api/admin/notifications/{theirs}"), "kisuke").await;
    assert_problem(&r, 404, "not_found");
    let r = h.send(Method::GET, "/api/admin/notifications", "ada").await;
    assert_eq!(r.json()["unread"], 1);

    let r = h.send(Method::POST, &format!("/api/admin/notifications/{}/read", Uuid::new_v4()), "kisuke").await;
    assert_problem(&r, 404, "not_found");
    let r = h.send(Method::DELETE, "/api/admin/notifications/not-a-uuid", "kisuke").await;
    assert_problem(&r, 400, "validation_failed");

    // Marking everything read answers the fresh feed.
    let r = h.send(Method::POST, "/api/admin/notifications/read", "ada").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["unread"], 0);
    assert!(r.json()["items"][0]["readAt"].is_string());

    // Dismissing removes it: 200, no body.
    let r = h.send(Method::DELETE, &format!("/api/admin/notifications/{mine}"), "kisuke").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.bytes.is_empty());
    let r = h.get("/api/admin/notifications").await;
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 0);
    h.db.drop().await;
}

#[tokio::test]
async fn an_alert_reaches_its_owner_beside_the_expiry_announcements_and_the_sweep_leaves_it_alone() {
    use janus_core::alerts::{Alert, AlertKind, raise};
    let Some(h) = harness().await else { return };
    let db = &h.db.pool;
    let now = Utc::now();
    secret(db, KISUKE, "payments-live", now + Duration::days(4)).await;
    raise(db, &Alert::new(AlertKind::EnrollmentReplayed, KISUKE).detail("203.0.113.7")).await.unwrap();
    // The expiry sweep withdraws what the dates no longer support; an alert has no date to read.
    announce(&h, now).await;
    announce(&h, now).await;

    let body = h.get("/api/admin/notifications").await.json();
    assert_eq!(body["unread"], 2);
    let kinds: Vec<&str> = body["items"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"CREDENTIAL_EXPIRY") && kinds.contains(&"ENROLLMENT_REPLAYED"), "{kinds:?}");
    let alert = body["items"].as_array().unwrap().iter().find(|i| i["kind"] == "ENROLLMENT_REPLAYED").unwrap();
    assert_eq!(alert["severity"], "CRITICAL");
    assert_eq!(alert["detail"], "203.0.113.7");
    assert!(alert.get("stage").is_none());
    let id = alert["id"].as_str().unwrap().to_string();
    let r = h.send(Method::POST, &format!("/api/admin/notifications/{id}/read"), "kisuke").await;
    assert_eq!(r.json()["kind"], "ENROLLMENT_REPLAYED");
    h.db.drop().await;
}
