//! The token exchange end to end: `OAuthTokenServiceTest` and `RefreshRotationIT`, against a real
//! database and through the HTTP stack. Skipped without `JANUS_TEST_DATABASE_URL`.

mod common;

use axum::http::{Method, StatusCode};
use base64::Engine;
use common::{World, request, world};
use janus_core::application_tokens;
use janus_core::events::RegistryEvent;
use serde_json::Value;
use uuid::Uuid;

async fn sign_in(w: &World, id: Uuid, key: &str) -> Value {
    let reply =
        w.form("/oauth/token", &format!("grant_type=client_credentials&client_id={id}&client_secret={key}")).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    reply.body
}

async fn refresh(w: &World, token: &str) -> common::Reply {
    w.form("/oauth/token", &format!("grant_type=refresh_token&refresh_token={token}")).await
}

async fn held(w: &World, refresh_token: &str) -> bool {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM application_refresh_tokens WHERE token_hash = $1")
        .bind(janus_oauth::digest(refresh_token))
        .fetch_one(&w.db.pool)
        .await
        .unwrap()
        == 1
}

#[tokio::test]
async fn exchanges_client_credentials_for_a_bearer_token_that_resolves() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let body = sign_in(&w, id, &key).await;
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["expires_in"], 900);
    let access = body["access_token"].as_str().unwrap();
    assert!(access.starts_with("jnt_"));
    assert!(body["refresh_token"].as_str().unwrap().starts_with("jnr_"));
    let principal = application_tokens::resolve(&w.state, access).expect("the gateway accepts it");
    assert_eq!(principal.application_id, id);
    assert_eq!(principal.owner_id, janus_core::auth::BOOTSTRAP_ID);
    // The gateway journal is written off the request path.
    let mut issued = 0;
    for _ in 0..100 {
        issued = w
            .count(
                "SELECT count(*) FROM audit_events WHERE actor_id = $1::text AND request_path = '/oauth/token' \
                 AND action = 'GATEWAY_REQUEST' AND outcome = 'SUCCESS' AND detail = 'Issued an access token valid for 900s'",
                id,
            )
            .await;
        if issued > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(issued, 1);
    w.done().await;
}

#[tokio::test]
async fn basic_credentials_win_over_the_body() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let header = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{id}:{key}")));
    let reply = w
        .send(
            request(Method::POST, "/oauth/token")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("authorization", header)
                .body(format!("grant_type=client_credentials&client_id={}&client_secret=wrong", Uuid::new_v4()).into())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    w.done().await;
}

#[tokio::test]
async fn refused_credentials_are_invalid_client_and_nothing_more() {
    let Some(w) = world(&[]).await else { return };
    let (id, _) = w.application().await;
    let reply =
        w.form("/oauth/token", &format!("grant_type=client_credentials&client_id={id}&client_secret=jns_wrong")).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(reply.headers["www-authenticate"], "Basic realm=\"janus\"");
    assert_eq!(reply.headers["content-type"], "application/json");
    assert_eq!(reply.body["error"], "invalid_client");
    assert_eq!(reply.body["error_description"], "Client authentication failed");
    assert!(reply.body["correlationId"].is_string());
    assert!(!reply.text.contains(&id.to_string()) && !reply.text.contains("rotation-"));
    let denied = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM audit_events WHERE action = 'OAUTH_TOKEN_ISSUED' AND outcome = 'DENIED' AND status_code = 401",
    )
    .fetch_one(&w.db.pool)
    .await
    .unwrap();
    assert_eq!(denied, 1);

    // A client id that is not an identifier fails as a credential; a missing one is malformed.
    let reply = w.form("/oauth/token", "grant_type=client_credentials&client_id=not-a-uuid&client_secret=x").await;
    assert_eq!(reply.body["error"], "invalid_client");
    let reply = w.form("/oauth/token", "grant_type=client_credentials&client_secret=x").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["error"], "invalid_request");
    w.done().await;
}

#[tokio::test]
async fn malformed_requests_are_problem_documents_or_oauth_errors_as_in_java() {
    let Some(w) = world(&[]).await else { return };
    let reply = w.form("/oauth/token", "client_id=x").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.headers["content-type"], "application/problem+json");
    assert_eq!(reply.body["detail"], "Parameter 'grant_type' is required");
    let reply = w.form("/oauth/token", "grant_type=password").await;
    assert_eq!(reply.body["error"], "unsupported_grant_type");
    assert_eq!(
        reply.body["error_description"],
        "Supported grant types are client_credentials, refresh_token and urn:ietf:params:oauth:grant-type:device_code, not password"
    );
    let reply = w
        .send(
            request(Method::POST, "/oauth/token").header("content-type", "application/json").body("{}".into()).unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let reply = w.form("/oauth/revoke", "").await;
    assert_eq!(reply.body["detail"], "Parameter 'token' is required");
    let reply = w.form("/oauth/revoke", "token=jnt_never-issued").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.text, "");
    w.done().await;
}

#[tokio::test]
async fn refused_attempts_are_throttled_with_retry_after() {
    let Some(w) = world(&[("JANUS_MAX_AUTH_FAILURES", "2")]).await else { return };
    let (id, key) = w.application().await;
    for _ in 0..2 {
        let reply = w.form("/oauth/token", "grant_type=refresh_token&refresh_token=jnr_never").await;
        assert_eq!(reply.body["error"], "invalid_grant");
    }
    let reply =
        w.form("/oauth/token", &format!("grant_type=client_credentials&client_id={id}&client_secret={key}")).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(reply.body["error"], "invalid_request");
    assert!(reply.headers["retry-after"].to_str().unwrap().parse::<u64>().unwrap() > 0);
    // The console's own throttle is not touched.
    assert!(!w.state.throttle.is_blocked("admin:127.0.0.1"));
    w.done().await;
}

#[tokio::test]
async fn refreshing_issues_a_new_pair_within_the_same_family() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let first = sign_in(&w, id, &key).await;
    let second = refresh(&w, first["refresh_token"].as_str().unwrap()).await;
    assert_eq!(second.status, StatusCode::OK, "{}", second.text);
    assert_ne!(second.body["access_token"], first["access_token"]);
    assert_ne!(second.body["refresh_token"], first["refresh_token"]);
    let families =
        w.count("SELECT count(DISTINCT family_id) FROM application_refresh_tokens WHERE application_id = $1", id).await;
    assert_eq!(families, 1);
    assert!(application_tokens::resolve(&w.state, second.body["access_token"].as_str().unwrap()).is_some());
    w.done().await;
}

/// `aReplayedRefreshTokenLosesItsWholeFamilyForGood`.
#[tokio::test]
async fn a_replayed_refresh_token_loses_its_whole_family_for_good() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let first = sign_in(&w, id, &key).await;
    let first_refresh = first["refresh_token"].as_str().unwrap();
    let second = refresh(&w, first_refresh).await;
    let second_refresh = second.body["refresh_token"].as_str().unwrap().to_string();
    assert!(held(&w, &second_refresh).await, "the successor the legitimate rotation issued");
    let replay = refresh(&w, first_refresh).await;
    assert_eq!(replay.status, StatusCode::BAD_REQUEST);
    assert_eq!(replay.body["error"], "invalid_grant");
    assert_eq!(replay.body["error_description"], "The refresh token has already been used");
    assert!(!held(&w, &second_refresh).await, "no token of the family survives a detected replay");
    assert!(application_tokens::resolve(&w.state, first["access_token"].as_str().unwrap()).is_none());
    assert!(application_tokens::resolve(&w.state, second.body["access_token"].as_str().unwrap()).is_none());
    let journalled =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_events WHERE action = 'OAUTH_TOKEN_REPLAYED'")
            .fetch_one(&w.db.pool)
            .await
            .unwrap();
    assert_eq!(journalled, 1);
    w.done().await;
}

/// `anExpiredTokenAndADisabledServiceBothLoseTheirRowsForGood`.
#[tokio::test]
async fn an_expired_token_and_a_disabled_service_both_lose_their_rows_for_good() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let issued = sign_in(&w, id, &key).await;
    sqlx::query(
        "UPDATE application_refresh_tokens SET expires_at = now() - interval '1 hour' WHERE application_id = $1",
    )
    .bind(id)
    .execute(&w.db.pool)
    .await
    .unwrap();
    let reply = refresh(&w, issued["refresh_token"].as_str().unwrap()).await;
    assert_eq!(reply.body["error_description"], "The refresh token has expired");
    assert!(!held(&w, issued["refresh_token"].as_str().unwrap()).await);

    let again = sign_in(&w, id, &key).await;
    sqlx::query("UPDATE applications SET enabled = false WHERE id = $1").bind(id).execute(&w.db.pool).await.unwrap();
    let reply = refresh(&w, again["refresh_token"].as_str().unwrap()).await;
    assert_eq!(reply.body["error"], "invalid_grant");
    assert!(!held(&w, again["refresh_token"].as_str().unwrap()).await);

    let reply = refresh(&w, "jnr_never-issued").await;
    assert_eq!(reply.body["error_description"], "The refresh token is not valid");
    let reply = w.form("/oauth/token", "grant_type=refresh_token").await;
    assert_eq!(reply.body["error"], "invalid_request");
    w.done().await;
}

/// `twoRequestsPresentingTheSameTokenAtOnceDoNotBothGetASuccessor`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_requests_presenting_the_same_token_at_once_do_not_both_get_a_successor() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let issued = sign_in(&w, id, &key).await;
    let token = issued["refresh_token"].as_str().unwrap().to_string();
    let (a, b) = tokio::join!(refresh(&w, &token), refresh(&w, &token));
    let succeeded = [a.status, b.status].iter().filter(|s| **s == StatusCode::OK).count();
    assert_eq!(succeeded, 1, "exactly one of two simultaneous rotations is honoured: {} / {}", a.text, b.text);
    let left = w.count("SELECT count(*) FROM application_refresh_tokens WHERE application_id = $1", id).await;
    assert_eq!(left, 0, "the family goes with the replay, whichever request was the one that lost");
    w.done().await;
}

#[tokio::test]
async fn revoking_a_refresh_token_drops_the_family_and_the_access_tokens_with_it() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let first = sign_in(&w, id, &key).await;
    let reply = w.form("/oauth/revoke", &format!("token={}", first["refresh_token"].as_str().unwrap())).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(w.count("SELECT count(*) FROM application_refresh_tokens WHERE application_id = $1", id).await, 0);
    assert!(application_tokens::resolve(&w.state, first["access_token"].as_str().unwrap()).is_none());
    w.done().await;
}

#[tokio::test]
async fn revoking_an_access_token_drops_that_token_only() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let first = sign_in(&w, id, &key).await;
    let second = sign_in(&w, id, &key).await;
    w.form("/oauth/revoke", &format!("token={}", first["access_token"].as_str().unwrap())).await;
    assert!(application_tokens::resolve(&w.state, first["access_token"].as_str().unwrap()).is_none());
    assert!(application_tokens::resolve(&w.state, second["access_token"].as_str().unwrap()).is_some());
    assert_eq!(w.count("SELECT count(*) FROM application_refresh_tokens WHERE application_id = $1", id).await, 2);
    w.done().await;
}

/// What the registry announces when a key is rotated or an application disabled or handed over.
#[tokio::test]
async fn an_application_change_revokes_its_tokens_at_once() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let mine = sign_in(&w, id, &key).await;
    let (other, other_key) = w.application().await;
    let theirs = sign_in(&w, other, &other_key).await;
    w.state.events.publish(RegistryEvent::ApplicationChanged { application_id: id });
    assert!(application_tokens::resolve(&w.state, mine["access_token"].as_str().unwrap()).is_none());
    assert!(application_tokens::resolve(&w.state, theirs["access_token"].as_str().unwrap()).is_some());
    w.state.events.publish(RegistryEvent::RecordsTransferred {
        from_account: janus_core::auth::BOOTSTRAP_ID,
        to_account: Uuid::new_v4(),
    });
    assert!(application_tokens::resolve(&w.state, theirs["access_token"].as_str().unwrap()).is_none());
    w.done().await;
}

/// A disabled account's services are refused everywhere a service proves itself: the bearer tokens
/// they hold go with the announcement, their refresh chains are dropped on the next use, and the
/// client credentials exchange answers as for an unknown service.
#[tokio::test]
async fn a_disabled_accounts_services_lose_their_tokens_and_cannot_sign_in() {
    let Some(w) = world(&[]).await else { return };
    let (id, key) = w.application().await;
    let issued = sign_in(&w, id, &key).await;
    let owner: Uuid = sqlx::query_scalar("SELECT owner_id FROM applications WHERE id = $1")
        .bind(id)
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET enabled = false WHERE id = $1").bind(owner).execute(&w.db.pool).await.unwrap();
    w.state.events.publish(RegistryEvent::AccountChanged { account_id: owner });
    assert!(application_tokens::resolve(&w.state, issued["access_token"].as_str().unwrap()).is_none());
    let reply = refresh(&w, issued["refresh_token"].as_str().unwrap()).await;
    assert_eq!(reply.body["error"], "invalid_grant", "{}", reply.text);
    assert!(!held(&w, issued["refresh_token"].as_str().unwrap()).await);
    let reply =
        w.form("/oauth/token", &format!("grant_type=client_credentials&client_id={id}&client_secret={key}")).await;
    assert_eq!(reply.body["error"], "invalid_client", "{}", reply.text);
    w.done().await;
}

#[tokio::test]
async fn refresh_tokens_can_be_switched_off_and_expired_rows_are_swept() {
    let Some(w) = world(&[("JANUS_REFRESH_TOKENS_ENABLED", "false")]).await else { return };
    let (id, key) = w.application().await;
    let body = sign_in(&w, id, &key).await;
    assert!(body.get("refresh_token").is_none());
    assert_eq!(w.count("SELECT count(*) FROM application_refresh_tokens WHERE application_id = $1", id).await, 0);
    sqlx::query(
        "INSERT INTO application_refresh_tokens (id, application_id, token_hash, family_id, expires_at) \
         VALUES ($1, $2, 'x', $3, now() - interval '1 minute')",
    )
    .bind(Uuid::new_v4())
    .bind(id)
    .bind(Uuid::new_v4())
    .execute(&w.db.pool)
    .await
    .unwrap();
    assert!(janus_oauth::token::service::sweep_expired(&w.db.pool).await.unwrap() >= 1);
    w.done().await;
}
