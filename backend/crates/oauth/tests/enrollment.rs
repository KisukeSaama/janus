//! RFC 8628 device authorization: a service fetching its own key, the console deciding, and every
//! answer a device can be given, against a real database and through the HTTP stack. Skipped
//! without `JANUS_TEST_DATABASE_URL`.

mod common;

use axum::body::Body;
use axum::http::{Method, StatusCode};
use common::{Reply, World, request, world};
use janus_core::prelude::*;
use serde_json::Value;
use uuid::Uuid;

const VARS: &[(&str, &str)] =
    &[("JANUS_PUBLIC_URL", "https://janus.example.com/"), ("JANUS_CONSOLE_URL", "https://console.example.com")];
const DEVICE: &str = "urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code";

async fn ask(w: &World, application: Uuid) -> Reply {
    w.send(
        request(Method::POST, "/oauth/device_authorization")
            .header("content-type", "application/x-www-form-urlencoded")
            .header("user-agent", "orders/1.4 (first boot)")
            .body(Body::from(format!("client_id={application}")))
            .unwrap(),
    )
    .await
}

async fn asked(w: &World, application: Uuid) -> (String, String) {
    let reply = ask(w, application).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    (reply.body["device_code"].as_str().unwrap().to_string(), reply.body["user_code"].as_str().unwrap().to_string())
}

async fn poll(w: &World, application: Uuid, device_code: &str) -> Reply {
    w.form("/oauth/token", &format!("grant_type={DEVICE}&device_code={device_code}&client_id={application}")).await
}

/// As if the device had waited its interval since its last poll.
async fn wait_interval(w: &World, device_code: &str) {
    sqlx::query(
        "UPDATE application_enrollments SET last_polled_at = now() - interval '1 minute' WHERE device_code_hash = $1",
    )
    .bind(janus_oauth::digest(device_code))
    .execute(&w.db.pool)
    .await
    .unwrap();
}

async fn notifications(w: &World, owner: Uuid, kind: &str) -> Vec<(Option<String>, Option<String>)> {
    sqlx::query_as("SELECT application_name, detail FROM notifications WHERE owner_id = $1 AND kind = $2")
        .bind(owner)
        .bind(kind)
        .fetch_all(&w.db.pool)
        .await
        .unwrap()
}

fn error(reply: &Reply) -> &str {
    reply.body["error"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn a_service_is_handed_its_key_once_through_the_device_flow() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let bob = w.console_account(AccountRole::User).await;
    let app = w.application_of(ana.id, "orders").await;

    let reply = ask(&w, app).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(reply.headers["cache-control"], "no-store");
    let device_code = reply.body["device_code"].as_str().unwrap().to_string();
    let user_code = reply.body["user_code"].as_str().unwrap().to_string();
    assert!(device_code.starts_with("jnd_") && device_code.len() > 40);
    assert_eq!(user_code.len(), 9);
    assert_eq!(&user_code[4..5], "-");
    assert_eq!(reply.body["verification_uri"], "https://console.example.com/enroll");
    assert_eq!(reply.body["verification_uri_complete"], format!("https://console.example.com/enroll?code={user_code}"));
    assert_eq!(reply.body["expires_in"], 900);
    assert_eq!(reply.body["interval"], 5);
    assert_eq!(
        w.count("SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'ENROLLMENT_REQUESTED'", ana.id)
            .await,
        1
    );

    // Nobody has decided: pending, then too fast.
    assert_eq!(error(&poll(&w, app, &device_code).await), "authorization_pending");
    let fast = poll(&w, app, &device_code).await;
    assert_eq!(error(&fast), "slow_down", "{}", fast.text);
    let interval: i32 =
        sqlx::query_scalar("SELECT poll_interval_seconds FROM application_enrollments WHERE application_id = $1")
            .bind(app)
            .fetch_one(&w.db.pool)
            .await
            .unwrap();
    assert_eq!(interval, 10, "RFC 8628 §3.5: five seconds more");

    // The console shows what asked, to its owner only, under the code with or without its dash.
    let lower = user_code.replace('-', "").to_ascii_lowercase();
    let view = w.console(&ana, Method::GET, &format!("/api/admin/enrollments/{lower}"), None).await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.text);
    assert_eq!(view.body["applicationId"], app.to_string());
    assert_eq!(view.body["applicationName"], "orders");
    assert_eq!(view.body["status"], "pending");
    assert_eq!(view.body["requesterAgent"], "orders/1.4 (first boot)");
    assert!(view.body["requesterAddress"].is_string());
    assert_eq!(view.body["otherPending"], 0);
    assert_eq!(view.body["alreadyEnrolled"], false);
    assert!(!view.text.contains(&device_code));
    let theirs = w.console(&bob, Method::GET, &format!("/api/admin/enrollments/{user_code}"), None).await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);
    assert_eq!(
        w.console(&bob, Method::POST, &format!("/api/admin/enrollments/{user_code}/approve"), None).await.status,
        StatusCode::NOT_FOUND
    );

    let approved = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{user_code}/approve"), None).await;
    assert_eq!(approved.status, StatusCode::NO_CONTENT, "{}", approved.text);
    assert_eq!(
        w.count("SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'ENROLLMENT_APPROVED'", ana.id)
            .await,
        1
    );
    let again = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{user_code}/approve"), None).await;
    assert_eq!(again.status, StatusCode::CONFLICT);

    // The key, once, with a token beside it, and never cached on the way.
    wait_interval(&w, &device_code).await;
    let delivered = poll(&w, app, &device_code).await;
    assert_eq!(delivered.status, StatusCode::OK, "{}", delivered.text);
    assert_eq!(delivered.headers["cache-control"], "no-store");
    let key = delivered.body["client_secret"].as_str().unwrap().to_string();
    assert!(key.starts_with("jns_"));
    assert_eq!(delivered.body["client_id"], app.to_string());
    assert!(delivered.body["access_token"].as_str().unwrap().starts_with("jnt_"));
    let signed_in =
        w.form("/oauth/token", &format!("grant_type=client_credentials&client_id={app}&client_secret={key}")).await;
    assert_eq!(signed_in.status, StatusCode::OK, "the delivered key is the service's key: {}", signed_in.text);
    let enrolled: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT enrolled_at FROM applications WHERE id = $1")
            .bind(app)
            .fetch_one(&w.db.pool)
            .await
            .unwrap();
    assert!(enrolled.is_some());
    let told = notifications(&w, ana.id, "ENROLLMENT_DELIVERED").await;
    assert_eq!(told.len(), 1);
    assert!(told[0].1.as_deref().unwrap().starts_with("Key delivered to "), "{told:?}");
    let shown = w.console(&ana, Method::GET, &format!("/api/admin/enrollments/{user_code}"), None).await;
    assert_eq!(shown.body["status"], "delivered");

    // Presented again: refused, journalled each time, and the owner told once.
    assert_eq!(error(&poll(&w, app, &device_code).await), "invalid_grant");
    assert_eq!(error(&poll(&w, app, &device_code).await), "invalid_grant");
    assert_eq!(
        w.count("SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'ENROLLMENT_REPLAYED'", ana.id)
            .await,
        2
    );
    assert_eq!(notifications(&w, ana.id, "ENROLLMENT_REPLAYED").await.len(), 1);

    // A service that already has its key asking again is worth a word to its owner.
    asked(&w, app).await;
    let again = notifications(&w, ana.id, "ENROLLMENT_REQUESTED_AGAIN").await;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].0.as_deref(), Some("orders"));
    w.done().await;
}

#[tokio::test]
async fn a_denied_or_expired_enrolment_is_answered_once() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let app = w.application_of(ana.id, "orders").await;

    let (device_code, user_code) = asked(&w, app).await;
    let denied = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{user_code}/deny"), None).await;
    assert_eq!(denied.status, StatusCode::NO_CONTENT, "{}", denied.text);
    assert_eq!(error(&poll(&w, app, &device_code).await), "access_denied");
    assert_eq!(error(&poll(&w, app, &device_code).await), "invalid_grant");
    assert_eq!(notifications(&w, ana.id, "ENROLLMENT_REPLAYED").await.len(), 1);
    assert_eq!(
        w.count("SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'ENROLLMENT_DENIED'", ana.id).await,
        1
    );

    let (device_code, user_code) = asked(&w, app).await;
    sqlx::query(
        "UPDATE application_enrollments SET expires_at = now() - interval '1 second' WHERE device_code_hash = $1",
    )
    .bind(janus_oauth::digest(&device_code))
    .execute(&w.db.pool)
    .await
    .unwrap();
    let gone = w.console(&ana, Method::GET, &format!("/api/admin/enrollments/{user_code}"), None).await;
    assert_eq!(gone.status, StatusCode::OK, "{}", gone.text);
    assert_eq!(gone.body["status"], "expired");
    let late = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{user_code}/approve"), None).await;
    assert_eq!(late.status, StatusCode::CONFLICT);
    let unknown = w.console(&ana, Method::GET, "/api/admin/enrollments/BBBB-BBBB", None).await;
    assert_eq!(unknown.body["code"], "not_found");
    assert_eq!(error(&poll(&w, app, &device_code).await), "expired_token");
    assert_eq!(error(&poll(&w, app, &device_code).await), "invalid_grant");
    let key_untouched: i64 =
        w.count("SELECT count(*) FROM applications WHERE id = $1 AND enrolled_at IS NULL", app).await;
    assert_eq!(key_untouched, 1);
    w.done().await;
}

#[tokio::test]
async fn two_enrolments_at_once_are_a_contest_nobody_wins_until_one_is_denied() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let app = w.application_of(ana.id, "orders").await;
    let (_, first) = asked(&w, app).await;
    let (_, second) = asked(&w, app).await;
    let view = w.console(&ana, Method::GET, &format!("/api/admin/enrollments/{first}"), None).await;
    assert_eq!(view.body["otherPending"], 1);
    let refused = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{first}/approve"), None).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    assert_eq!(refused.body["code"], "conflict");
    assert_eq!(notifications(&w, ana.id, "ENROLLMENT_CONTESTED").await.len(), 1);
    assert_eq!(
        w.count(
            "SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'ENROLLMENT_APPROVED' AND outcome = 'DENIED'",
            ana.id
        )
        .await,
        1
    );
    assert_eq!(
        w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{second}/deny"), None).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{first}/approve"), None).await.status,
        StatusCode::NO_CONTENT
    );
    w.done().await;
}

#[tokio::test]
async fn only_a_live_service_may_ask_and_only_its_own_code_is_redeemed() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let app = w.application_of(ana.id, "orders").await;
    let other = w.application_of(ana.id, "billing").await;

    let unknown = ask(&w, Uuid::new_v4()).await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
    assert_eq!(error(&unknown), "invalid_client");
    let reply = w.form("/oauth/device_authorization", "client_id=not-a-uuid").await;
    assert_eq!(error(&reply), "invalid_client");
    let reply = w.form("/oauth/device_authorization", "").await;
    assert_eq!((reply.status, error(&reply)), (StatusCode::BAD_REQUEST, "invalid_request"));
    sqlx::query("UPDATE applications SET enabled = false WHERE id = $1").bind(other).execute(&w.db.pool).await.unwrap();
    assert_eq!(error(&ask(&w, other).await), "invalid_client");

    let (device_code, _) = asked(&w, app).await;
    assert_eq!(error(&poll(&w, other, &device_code).await), "invalid_grant");
    assert_eq!(error(&poll(&w, app, "jnd_not-a-code").await), "invalid_grant");
    let reply = w.form("/oauth/token", &format!("grant_type={DEVICE}&client_id={app}")).await;
    assert_eq!(error(&reply), "invalid_request");

    // Somebody flooding a known identifier meets a ceiling rather than filling the table.
    for _ in 0..4 {
        asked(&w, app).await;
    }
    let flooded = ask(&w, app).await;
    assert_eq!((flooded.status, error(&flooded)), (StatusCode::BAD_REQUEST, "invalid_request"), "{}", flooded.text);
    let _: Value = flooded.body;
    janus_oauth::enrollment::sweep(&w.db.pool).await.unwrap();
    w.done().await;
}

#[tokio::test]
async fn an_approved_enrolment_not_yet_collected_still_contends() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let app = w.application_of(ana.id, "orders").await;
    let (device_code, first) = asked(&w, app).await;
    let approved = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{first}/approve"), None).await;
    assert_eq!(approved.status, StatusCode::NO_CONTENT, "{}", approved.text);

    // A second one arriving before the first service collected its key is the race itself.
    let (_, second) = asked(&w, app).await;
    let view = w.console(&ana, Method::GET, &format!("/api/admin/enrollments/{second}"), None).await;
    assert_eq!(view.body["otherPending"], 1, "{}", view.text);
    let refused = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{second}/approve"), None).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    assert_eq!(notifications(&w, ana.id, "ENROLLMENT_CONTESTED").await.len(), 1);

    // Once the first is collected, nothing contends any more: the second is a person's re-key.
    wait_interval(&w, &device_code).await;
    assert_eq!(poll(&w, app, &device_code).await.status, StatusCode::OK);
    let view = w.console(&ana, Method::GET, &format!("/api/admin/enrollments/{second}"), None).await;
    assert_eq!(view.body["otherPending"], 0, "{}", view.text);
    w.done().await;
}

#[tokio::test]
async fn of_two_approved_enrolments_only_the_first_collected_gets_a_key() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let app = w.application_of(ana.id, "orders").await;
    let (first, _) = asked(&w, app).await;
    let (second, _) = asked(&w, app).await;
    // As two approvals racing past each other would leave them.
    sqlx::query("UPDATE application_enrollments SET status = 'APPROVED', decided_at = now(), decided_by = $2, decided_via = 'console' WHERE application_id = $1")
        .bind(app)
        .bind(ana.id)
        .execute(&w.db.pool)
        .await
        .unwrap();
    wait_interval(&w, &first).await;
    wait_interval(&w, &second).await;
    let delivered = poll(&w, app, &first).await;
    assert_eq!(delivered.status, StatusCode::OK, "{}", delivered.text);
    let key = delivered.body["client_secret"].as_str().unwrap().to_string();

    let late = poll(&w, app, &second).await;
    assert_eq!((late.status, error(&late)), (StatusCode::BAD_REQUEST, "access_denied"), "{}", late.text);
    assert!(late.body.get("client_secret").is_none());
    assert_eq!(notifications(&w, ana.id, "ENROLLMENT_CONTESTED").await.len(), 1);
    assert_eq!(
        w.count("SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'ENROLLMENT_DELIVERED' AND outcome = 'DENIED'", ana.id)
            .await,
        1
    );
    // The service that collected first keeps working.
    let signed_in =
        w.form("/oauth/token", &format!("grant_type=client_credentials&client_id={app}&client_secret={key}")).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{}", signed_in.text);
    // And the closed one is a replay from now on.
    assert_eq!(error(&poll(&w, app, &second).await), "invalid_grant");
    w.done().await;
}

#[tokio::test]
async fn a_key_is_still_handed_over_when_its_journal_line_cannot_be_written() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let app = w.application_of(ana.id, "orders").await;
    let (device_code, user_code) = asked(&w, app).await;
    let approved = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{user_code}/approve"), None).await;
    assert_eq!(approved.status, StatusCode::NO_CONTENT, "{}", approved.text);

    // The journal is unreachable once the delivery has committed: the service must still get the key
    // it will never be offered again.
    sqlx::query("ALTER TABLE audit_events RENAME TO audit_events_away").execute(&w.db.pool).await.unwrap();
    wait_interval(&w, &device_code).await;
    let delivered = poll(&w, app, &device_code).await;
    sqlx::query("ALTER TABLE audit_events_away RENAME TO audit_events").execute(&w.db.pool).await.unwrap();
    assert_eq!(delivered.status, StatusCode::OK, "{}", delivered.text);
    let key = delivered.body["client_secret"].as_str().unwrap().to_string();
    assert!(delivered.body["access_token"].as_str().unwrap().starts_with("jnt_"));
    let signed_in =
        w.form("/oauth/token", &format!("grant_type=client_credentials&client_id={app}&client_secret={key}")).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{}", signed_in.text);
    w.done().await;
}

#[tokio::test]
async fn somebody_hammering_a_service_identifier_raises_one_alert_an_hour() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let app = w.application_of(ana.id, "orders").await;
    let other = w.application_of(ana.id, "billing").await;
    sqlx::query("UPDATE applications SET enrolled_at = now() WHERE id IN ($1, $2)")
        .bind(app)
        .bind(other)
        .execute(&w.db.pool)
        .await
        .unwrap();

    // Anybody who knows the identifier can ask; nobody has to be told five times.
    let mut codes = Vec::new();
    for _ in 0..3 {
        codes.push(asked(&w, app).await.1);
    }
    assert_eq!(notifications(&w, ana.id, "ENROLLMENT_REQUESTED_AGAIN").await.len(), 1);
    assert_eq!(
        w.count("SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'ENROLLMENT_REQUESTED'", ana.id)
            .await,
        3
    );
    for code in &codes {
        let refused = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{code}/approve"), None).await;
        assert_eq!(refused.status, StatusCode::CONFLICT);
    }
    assert_eq!(notifications(&w, ana.id, "ENROLLMENT_CONTESTED").await.len(), 1);
    assert_eq!(
        w.count("SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'ENROLLMENT_APPROVED' AND outcome = 'DENIED'", ana.id)
            .await,
        3
    );

    // Another service is another alert, and so is the same one an hour later.
    asked(&w, other).await;
    assert_eq!(notifications(&w, ana.id, "ENROLLMENT_REQUESTED_AGAIN").await.len(), 2);
    sqlx::query("UPDATE notifications SET created_at = now() - interval '61 minutes' WHERE owner_id = $1")
        .bind(ana.id)
        .execute(&w.db.pool)
        .await
        .unwrap();
    asked(&w, app).await;
    assert_eq!(notifications(&w, ana.id, "ENROLLMENT_REQUESTED_AGAIN").await.len(), 3);
    w.done().await;
}

#[tokio::test]
async fn the_ceiling_on_waiting_enrolments_holds_when_they_arrive_at_once() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let app = w.application_of(ana.id, "orders").await;
    let asking: Vec<_> = (0..20)
        .map(|_| {
            let state = w.state.clone();
            tokio::spawn(async move {
                janus_oauth::enrollment::authorize_device(&state, Some(&app.to_string()), "203.0.113.9", None)
                    .await
                    .is_ok()
            })
        })
        .collect();
    let mut opened = 0;
    for task in asking {
        opened += usize::from(task.await.unwrap());
    }
    assert_eq!(opened, 5);
    assert_eq!(w.count("SELECT count(*) FROM application_enrollments WHERE application_id = $1", app).await, 5);
    w.done().await;
}

/// Every spelling of the two codes of an enrolment, and what is stored of them.
fn secrets_of(device_code: &str, user_code: &str) -> Vec<String> {
    let bare = janus_oauth::enrollment::normalise_user_code(user_code).expect("a user code");
    vec![
        device_code.to_string(),
        janus_oauth::digest(device_code),
        user_code.to_string(),
        bare.clone(),
        bare.to_lowercase(),
        janus_oauth::digest(&bare),
    ]
}

#[tokio::test]
async fn the_console_lists_what_waits_without_any_code() {
    let Some(w) = world(VARS).await else { return };
    let ana = w.console_account(AccountRole::User).await;
    let orders = w.application_of(ana.id, "orders").await;
    let mailer = w.application_of(ana.id, "mailer").await;
    let none = w.console(&ana, Method::GET, "/api/admin/enrollments", None).await;
    assert_eq!((none.status, none.text.as_str()), (StatusCode::OK, "[]"));

    let (orders_device, orders_user) = asked(&w, orders).await;
    let (mailer_device, mailer_user) = asked(&w, mailer).await;
    let approved = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{mailer_user}/approve"), None).await;
    assert_eq!(approved.status, StatusCode::NO_CONTENT, "{}", approved.text);

    let listed = w.console(&ana, Method::GET, "/api/admin/enrollments", None).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text);
    let items = listed.body.as_array().unwrap();
    assert_eq!(items.len(), 2, "{}", listed.text);
    let of = |application: Uuid| items.iter().find(|i| i["applicationId"] == application.to_string()).unwrap();
    assert_eq!(of(orders)["applicationName"], "orders");
    assert_eq!(of(orders)["status"], "pending");
    assert_eq!(of(mailer)["status"], "approved");
    assert!(of(orders)["requesterAddress"].is_string(), "{}", listed.text);
    for item in items {
        // Exactly the six fields: nothing that names the enrolment, let alone opens it.
        let mut fields: Vec<&str> = item.as_object().unwrap().keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            ["applicationId", "applicationName", "expiresAt", "requestedAt", "requesterAddress", "status"]
        );
        let requested = chrono::DateTime::parse_from_rfc3339(item["requestedAt"].as_str().unwrap()).unwrap();
        let expires = chrono::DateTime::parse_from_rfc3339(item["expiresAt"].as_str().unwrap()).unwrap();
        assert!(expires > requested);
    }

    // No code, in any spelling, and no hash of one: the person still has to type what their
    // service printed.
    let stored: Vec<(Uuid, String, String)> =
        sqlx::query_as("SELECT id, device_code_hash, user_code_hash FROM application_enrollments")
            .fetch_all(&w.db.pool)
            .await
            .unwrap();
    assert_eq!(stored.len(), 2);
    let mut forbidden = secrets_of(&orders_device, &orders_user);
    forbidden.extend(secrets_of(&mailer_device, &mailer_user));
    for (id, device_hash, user_hash) in stored {
        forbidden.extend([id.to_string(), device_hash, user_hash]);
    }
    let answered = listed.text.to_lowercase();
    for secret in &forbidden {
        assert!(!answered.contains(&secret.to_lowercase()), "the list carries {secret}: {}", listed.text);
    }
    for word in ["code", "hash", "device"] {
        assert!(!answered.contains(word), "the list names a {word}: {}", listed.text);
    }

    // Somebody else sees none of it, and an administrator is somebody else.
    let bo = w.console_account(AccountRole::User).await;
    let root = w.console_account(AccountRole::SuperAdmin).await;
    for other in [&bo, &root] {
        let theirs = w.console(other, Method::GET, "/api/admin/enrollments", None).await;
        assert_eq!((theirs.status, theirs.text.as_str()), (StatusCode::OK, "[]"));
    }
    let anonymous = w.send(request(Method::GET, "/api/admin/enrollments").body(Body::empty()).unwrap()).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);

    // What is collected, denied or expired no longer waits.
    wait_interval(&w, &mailer_device).await;
    assert_eq!(poll(&w, mailer, &mailer_device).await.status, StatusCode::OK);
    let listed = w.console(&ana, Method::GET, "/api/admin/enrollments", None).await;
    assert_eq!(listed.body.as_array().unwrap().len(), 1, "{}", listed.text);
    assert_eq!(listed.body[0]["applicationId"], orders.to_string());
    sqlx::query(
        "UPDATE application_enrollments SET expires_at = now() - interval '1 second' WHERE device_code_hash = $1",
    )
    .bind(janus_oauth::digest(&orders_device))
    .execute(&w.db.pool)
    .await
    .unwrap();
    assert_eq!(w.console(&ana, Method::GET, "/api/admin/enrollments", None).await.text, "[]");
    let (_, again) = asked(&w, orders).await;
    assert_eq!(w.console(&ana, Method::GET, "/api/admin/enrollments", None).await.body.as_array().unwrap().len(), 1);
    let denied = w.console(&ana, Method::POST, &format!("/api/admin/enrollments/{again}/deny"), None).await;
    assert_eq!(denied.status, StatusCode::NO_CONTENT, "{}", denied.text);
    assert_eq!(w.console(&ana, Method::GET, "/api/admin/enrollments", None).await.text, "[]");
    w.done().await;
}
