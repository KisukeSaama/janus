//! The MCP authorisation server: `McpOAuthServiceTest` against a real database, and the whole flow
//! through the HTTP stack (discovery, registration, consent, tokens, `/mcp`). Skipped without
//! `JANUS_TEST_DATABASE_URL`.

mod common;

use axum::http::{Method, StatusCode};
use common::{World, query_param, request, world};
use janus_core::prelude::*;
use janus_oauth::mcp::oauth::{self, AuthorizeRequest, McpOAuth};
use janus_oauth::token::service::TokenResponse;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

const REDIRECT: &str = "http://127.0.0.1:33418/callback";
const VERIFIER: &str = "a-verifier-that-is-long-enough-to-satisfy-rfc-7636-rules-0123";
const VARS: &[(&str, &str)] =
    &[("JANUS_PUBLIC_URL", "https://janus.example.com/"), ("JANUS_CONSOLE_URL", "https://console.example.com")];

fn service() -> McpOAuth {
    McpOAuth::new(
        "https://janus.example.com/",
        "https://console.example.com",
        Duration::from_secs(3600),
        Duration::from_secs(30 * 86400),
    )
}

async fn register(w: &World) -> String {
    oauth::register(&w.state, Some("Claude Code"), Some(&[REDIRECT.to_string()])).await.unwrap().client_id
}

fn request_for(client: &str, redirect: &str) -> AuthorizeRequest {
    AuthorizeRequest {
        response_type: Some("code".into()),
        client_id: Some(client.into()),
        redirect_uri: Some(redirect.into()),
        code_challenge: Some(oauth::s256(VERIFIER)),
        code_challenge_method: Some("S256".into()),
        state: Some("state-1".into()),
        resource: None,
    }
}

async fn pending_request(w: &World, client: &str) -> String {
    let target = oauth::authorize(&w.state, &service(), &request_for(client, REDIRECT)).await.unwrap();
    query_param(&target, "request").expect("a request id")
}

async fn approved_code(w: &World, user: &ConsoleUser, client: &str) -> String {
    let request = pending_request(w, client).await;
    let decision = oauth::approve(&w.state, &service(), user, &request, &[]).await.unwrap();
    query_param(&decision.redirect_url, "code").expect("a code")
}

async fn exchange(w: &World, code: &str, client: &str, verifier: &str) -> Result<TokenResponse, oauth::Refusal> {
    oauth::exchange_code(&w.state, &service(), Some(code), Some(REDIRECT), Some(client), Some(verifier), None).await
}

fn error_of(r: Result<TokenResponse, oauth::Refusal>) -> String {
    match r {
        Err(oauth::Refusal::OAuth(e)) => e.error,
        other => panic!("expected an OAuth refusal, got {:?}", other.map(|t| t.access_token)),
    }
}

/* ── Discovery and registration ────────────────────────────────────── */

#[tokio::test]
async fn registration_accepts_loopback_https_and_native_schemes_and_refuses_the_rest() {
    let Some(w) = world(&[]).await else { return };
    let uris =
        [REDIRECT, "https://claude.ai/api/mcp/auth_callback", "cursor://anysphere.cursor/oauth"].map(String::from);
    let registered = oauth::register(&w.state, Some("Claude Code"), Some(&uris)).await.unwrap();
    assert_eq!(registered.client_name, "Claude Code");
    assert_eq!(registered.redirect_uris.len(), 3);
    for refused in [
        "http://attacker.example.com/callback",
        "javascript:alert(1)",
        "https://example.com/callback#fragment",
        "not a uri",
    ] {
        let r = oauth::register(&w.state, Some("x"), Some(&[refused.to_string()])).await;
        assert!(matches!(r, Err(oauth::Refusal::OAuth(ref e)) if e.error == "invalid_redirect_uri"), "{refused}");
    }
    assert!(oauth::register(&w.state, Some("x"), Some(&[])).await.is_err());
    assert_eq!(
        oauth::register(&w.state, Some("evil\nname"), Some(&[REDIRECT.into()])).await.unwrap().client_name,
        "evilname"
    );
    assert_eq!(
        oauth::register(&w.state, None, Some(&[REDIRECT.into()])).await.unwrap().client_name,
        "Unnamed MCP client"
    );
    w.done().await;
}

/* ── Authorisation ─────────────────────────────────────────────────── */

#[tokio::test]
async fn bad_requests_go_to_the_console_or_back_to_the_client_as_java_decides() {
    let Some(w) = world(&[]).await else { return };
    let s = service();
    let target = oauth::authorize(&w.state, &s, &request_for(&Uuid::new_v4().to_string(), REDIRECT)).await.unwrap();
    assert!(target.starts_with("https://console.example.com/mcp/authorize?error=invalid_client"), "{target}");

    let client = register(&w).await;
    let target =
        oauth::authorize(&w.state, &s, &request_for(&client, "https://attacker.example.com/cb")).await.unwrap();
    assert_eq!(target, "https://console.example.com/mcp/authorize?error=invalid_redirect_uri");

    let target =
        oauth::authorize(&w.state, &s, &request_for(&client, "http://127.0.0.1:50123/callback")).await.unwrap();
    assert!(target.starts_with("https://console.example.com/mcp/authorize?request="), "{target}");

    let mut no_pkce = request_for(&client, REDIRECT);
    no_pkce.code_challenge = None;
    no_pkce.state = Some("xyz".into());
    let target = oauth::authorize(&w.state, &s, &no_pkce).await.unwrap();
    assert!(
        target.starts_with(REDIRECT) && target.contains("error=invalid_request") && target.contains("state=xyz"),
        "{target}"
    );

    let mut other = request_for(&client, REDIRECT);
    other.resource = Some("https://other.example.com/mcp".into());
    assert!(oauth::authorize(&w.state, &s, &other).await.unwrap().contains("error=invalid_target"));
    w.done().await;
}

#[tokio::test]
async fn the_console_describes_where_the_code_will_go_and_a_request_is_decided_once() {
    let Some(w) = world(&[]).await else { return };
    let user = w.account(AccountRole::User).await;
    let client = register(&w).await;
    let request = pending_request(&w, &client).await;
    let pending = oauth::describe(&w.state, &request).await.unwrap();
    assert_eq!(pending.client_name, "Claude Code");
    assert_eq!(pending.redirect_host, "127.0.0.1");
    assert!(pending.loopback);

    oauth::approve(&w.state, &service(), &user, &request, &[]).await.unwrap();
    let again = oauth::approve(&w.state, &service(), &user, &request, &[]).await.unwrap_err();
    assert_eq!(again.status(), StatusCode::NOT_FOUND);

    let denied = pending_request(&w, &client).await;
    let decision = oauth::deny(&w.state, &service(), &denied).await.unwrap();
    assert!(decision.redirect_url.starts_with(REDIRECT) && decision.redirect_url.contains("error=access_denied"));
    assert!(oauth::describe(&w.state, &denied).await.is_err());
    w.done().await;
}

/* ── Tokens ────────────────────────────────────────────────────────── */

#[tokio::test]
async fn the_whole_flow_issues_a_token_that_acts_as_the_person_who_agreed() {
    let Some(w) = world(&[]).await else { return };
    let user = w.account(AccountRole::Admin).await;
    let client = register(&w).await;
    let code = approved_code(&w, &user, &client).await;
    let tokens = oauth::exchange_code(
        &w.state,
        &service(),
        Some(&code),
        Some(REDIRECT),
        Some(&client),
        Some(VERIFIER),
        Some("https://janus.example.com/mcp/"),
    )
    .await
    .unwrap();
    assert!(tokens.access_token.starts_with("jma_"));
    assert!(tokens.refresh_token.as_deref().unwrap().starts_with("jmr_"));
    assert_eq!(tokens.expires_in, 3600);
    let caller = oauth::authenticate(&w.state, &tokens.access_token).await.unwrap().unwrap();
    assert_eq!(caller.id, user.id);
    assert_eq!(caller.role, AccountRole::Admin);
    assert_eq!(caller.assistant.as_ref().unwrap().client_name, "Claude Code");
    let audited = w
        .count(
            "SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'MCP_CLIENT_AUTHORIZED' AND detail = 'Claude Code'",
            user.id,
        )
        .await;
    assert_eq!(audited, 1);
    let listed = oauth::list(&w.state, &user).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].last_used_at.is_some());
    w.done().await;
}

#[tokio::test]
async fn a_code_is_one_attempt_and_only_for_its_client_and_address() {
    let Some(w) = world(&[]).await else { return };
    let user = w.account(AccountRole::User).await;
    let client = register(&w).await;
    let code = approved_code(&w, &user, &client).await;
    assert_eq!(error_of(exchange(&w, &code, &client, "wrong-verifier").await), "invalid_grant");
    assert_eq!(error_of(exchange(&w, &code, &client, VERIFIER).await), "invalid_grant");

    let other = register(&w).await;
    let code = approved_code(&w, &user, &client).await;
    assert_eq!(error_of(exchange(&w, &code, &other, VERIFIER).await), "invalid_grant");
    let code = approved_code(&w, &user, &client).await;
    let wrong_address = oauth::exchange_code(
        &w.state,
        &service(),
        Some(&code),
        Some("http://127.0.0.1:1/callback"),
        Some(&client),
        Some(VERIFIER),
        None,
    )
    .await;
    assert_eq!(error_of(wrong_address), "invalid_grant");
    w.done().await;
}

#[tokio::test]
async fn refreshing_rotates_both_tokens_and_a_replay_ends_the_connection() {
    let Some(w) = world(&[]).await else { return };
    let user = w.account(AccountRole::User).await;
    let client = register(&w).await;
    let first = exchange(&w, &approved_code(&w, &user, &client).await, &client, VERIFIER).await.unwrap();
    let s = service();
    let second = oauth::refresh(&w.state, &s, first.refresh_token.as_deref(), Some(&client), None).await.unwrap();
    assert_ne!(second.access_token, first.access_token);
    assert!(oauth::authenticate(&w.state, &first.access_token).await.unwrap().is_none());
    assert!(oauth::authenticate(&w.state, &second.access_token).await.unwrap().is_some());

    let replay = oauth::refresh(&w.state, &s, first.refresh_token.as_deref(), Some(&client), None).await;
    assert_eq!(error_of(replay), "invalid_grant");
    assert_eq!(w.count("SELECT count(*) FROM mcp_connections WHERE account_id = $1", user.id).await, 0);
    assert!(oauth::authenticate(&w.state, &second.access_token).await.unwrap().is_none());
    w.done().await;
}

#[tokio::test]
async fn a_disabled_account_or_a_changed_password_ends_its_assistants() {
    let Some(w) = world(&[]).await else { return };
    let user = w.account(AccountRole::User).await;
    let client = register(&w).await;
    let tokens = exchange(&w, &approved_code(&w, &user, &client).await, &client, VERIFIER).await.unwrap();
    sqlx::query("UPDATE accounts SET enabled = false WHERE id = $1").bind(user.id).execute(&w.db.pool).await.unwrap();
    assert!(oauth::authenticate(&w.state, &tokens.access_token).await.unwrap().is_none());

    sqlx::query("UPDATE accounts SET enabled = true WHERE id = $1").bind(user.id).execute(&w.db.pool).await.unwrap();
    assert!(oauth::authenticate(&w.state, &tokens.access_token).await.unwrap().is_some());
    tokio::time::sleep(Duration::from_millis(5)).await;
    sqlx::query("UPDATE accounts SET password_changed_at = now() WHERE id = $1")
        .bind(user.id)
        .execute(&w.db.pool)
        .await
        .unwrap();
    assert!(oauth::authenticate(&w.state, &tokens.access_token).await.unwrap().is_none());
    let refused = oauth::refresh(&w.state, &service(), tokens.refresh_token.as_deref(), Some(&client), None).await;
    assert_eq!(error_of(refused), "invalid_grant");
    w.done().await;
}

#[tokio::test]
async fn revoking_either_token_ends_the_connection_and_other_tokens_are_not_looked_up() {
    let Some(w) = world(&[]).await else { return };
    let user = w.account(AccountRole::User).await;
    let client = register(&w).await;
    let tokens = exchange(&w, &approved_code(&w, &user, &client).await, &client, VERIFIER).await.unwrap();
    oauth::revoke(&w.state, tokens.refresh_token.as_deref()).await.unwrap();
    assert!(oauth::authenticate(&w.state, &tokens.access_token).await.unwrap().is_none());
    assert!(oauth::authenticate(&w.state, "jns_an-application-key").await.unwrap().is_none());
    w.done().await;
}

#[tokio::test]
async fn the_console_lists_and_disconnects_only_its_own_assistants() {
    let Some(w) = world(&[]).await else { return };
    let ana = w.account(AccountRole::User).await;
    let bob = w.account(AccountRole::Admin).await;
    let client = register(&w).await;
    exchange(&w, &approved_code(&w, &ana, &client).await, &client, VERIFIER).await.unwrap();
    let mine = oauth::list(&w.state, &ana).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert!(oauth::list(&w.state, &bob).await.unwrap().is_empty());
    let refused = oauth::disconnect(&w.state, &bob, mine[0].id).await.unwrap_err();
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    oauth::disconnect(&w.state, &ana, mine[0].id).await.unwrap();
    assert!(oauth::list(&w.state, &ana).await.unwrap().is_empty());
    let audited = w
        .count("SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'MCP_CLIENT_REVOKED'", ana.id)
        .await;
    assert_eq!(audited, 1);
    oauth::sweep(&w.db.pool).await.unwrap();
    w.done().await;
}

/* ── Over HTTP ─────────────────────────────────────────────────────── */

#[tokio::test]
async fn an_mcp_client_finds_its_way_in_over_http() {
    let Some(w) = world(VARS).await else { return };
    let user = w.account(AccountRole::User).await;

    // Unauthenticated: the challenge that points at the metadata.
    let reply = w
        .send(request(Method::POST, "/mcp").header("content-type", "application/json").body("{}".into()).unwrap())
        .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert!(reply.headers["www-authenticate"].to_str().unwrap().contains("/.well-known/oauth-protected-resource/mcp"));

    let reply =
        w.send(request(Method::GET, "/.well-known/oauth-protected-resource/mcp").body("".into()).unwrap()).await;
    assert_eq!(reply.body["resource"], "https://janus.example.com/mcp");
    assert_eq!(reply.body["authorization_servers"][0], "https://janus.example.com");
    let reply = w.send(request(Method::GET, "/.well-known/openid-configuration").body("".into()).unwrap()).await;
    assert_eq!(reply.body["token_endpoint"], "https://janus.example.com/oauth/mcp/token");
    assert_eq!(reply.body["code_challenge_methods_supported"], json!(["S256"]));

    let reply = w
        .send(
            request(Method::POST, "/oauth/mcp/register")
                .header("content-type", "application/json")
                .body(json!({ "client_name": "Claude Code", "redirect_uris": [REDIRECT], "token_endpoint_auth_method": "client_secret_basic" }).to_string().into())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text);
    assert_eq!(reply.body["token_endpoint_auth_method"], "none");
    assert!(reply.body["client_id_issued_at"].is_i64());
    let client = reply.body["client_id"].as_str().unwrap().to_string();

    let refused = w
        .send(
            request(Method::POST, "/oauth/mcp/register")
                .header("content-type", "application/json")
                .body(json!({ "redirect_uris": ["http://evil.example.com/cb"] }).to_string().into())
                .unwrap(),
        )
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.body["error"], "invalid_redirect_uri");
    assert_eq!(refused.headers["cache-control"], "no-store");

    let challenge = oauth::s256(VERIFIER);
    let reply = w
        .send(
            request(
                Method::GET,
                &format!(
                    "/oauth/mcp/authorize?response_type=code&client_id={client}&redirect_uri=http%3A%2F%2F127.0.0.1%3A33418%2Fcallback&code_challenge={challenge}&code_challenge_method=S256&state=s1"
                ),
            )
            .body("".into())
            .unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::FOUND);
    let location = reply.headers["location"].to_str().unwrap().to_string();
    assert!(location.starts_with("https://console.example.com/mcp/authorize?request="), "{location}");
    let request_id = query_param(&location, "request").unwrap();
    let decision = oauth::approve(&w.state, &McpOAuth::from_state(&w.state), &user, &request_id, &[]).await.unwrap();
    assert_eq!(query_param(&decision.redirect_url, "state").as_deref(), Some("s1"));
    assert_eq!(query_param(&decision.redirect_url, "iss").as_deref(), Some("https://janus.example.com"));
    let code = query_param(&decision.redirect_url, "code").unwrap();

    let reply = w
        .form(
            "/oauth/mcp/token",
            &format!("grant_type=authorization_code&code={code}&redirect_uri=http%3A%2F%2F127.0.0.1%3A33418%2Fcallback&client_id={client}&code_verifier={VERIFIER}&resource=https%3A%2F%2Fjanus.example.com%2Fmcp"),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(reply.headers["cache-control"], "no-store");
    assert_eq!(reply.headers["pragma"], "no-cache");
    let access = reply.body["access_token"].as_str().unwrap().to_string();

    let reply = w
        .send(
            request(Method::POST, "/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {access}"))
                .body(
                    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#
                        .into(),
                )
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(reply.body["result"]["protocolVersion"], "2025-06-18");
    let reply = w
        .send(
            request(Method::POST, "/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {access}"))
                .body(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#.into())
                .unwrap(),
        )
        .await;
    assert!(reply.body["result"]["tools"].is_array(), "{}", reply.text);

    let reply = w.form("/oauth/mcp/token", "grant_type=password").await;
    assert_eq!(reply.body["error"], "unsupported_grant_type");
    let reply = w.form("/oauth/mcp/revoke", &format!("token={access}")).await;
    assert_eq!(reply.status, StatusCode::OK);
    let reply = w
        .send(
            request(Method::POST, "/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {access}"))
                .body(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#.into())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert!(reply.headers["www-authenticate"].to_str().unwrap().contains("error=\"invalid_token\""));
    let _: Value = reply.body;
    w.done().await;
}

/* ── What a person grants beyond acting as them ────────────────────── */

#[tokio::test]
async fn the_consent_offers_enroll_unticked_and_the_connection_remembers_what_was_granted_and_declared() {
    let Some(w) = world(VARS).await else { return };
    let user = w.console_account(AccountRole::User).await;
    let client = register(&w).await;

    // Offered, over the console's own endpoint, and granted only when ticked.
    let request_id = pending_request(&w, &client).await;
    let offered = w.console(&user, Method::GET, &format!("/api/admin/mcp/authorizations/{request_id}"), None).await;
    assert_eq!(offered.body["capabilities"], json!([{ "name": "enroll" }]), "{}", offered.text);
    let refused = w
        .console(
            &user,
            Method::POST,
            &format!("/api/admin/mcp/authorizations/{request_id}/approve"),
            Some(json!({"capabilities": ["everything"]})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.text);
    let approved = w
        .console(
            &user,
            Method::POST,
            &format!("/api/admin/mcp/authorizations/{request_id}/approve"),
            Some(json!({"capabilities": ["enroll"]})),
        )
        .await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.text);
    let code = query_param(approved.body["redirectUrl"].as_str().unwrap(), "code").unwrap();
    let tokens = exchange(&w, &code, &client, VERIFIER).await.unwrap();

    // Without a body nothing is granted.
    let plain_request = pending_request(&w, &client).await;
    let plain =
        w.console(&user, Method::POST, &format!("/api/admin/mcp/authorizations/{plain_request}/approve"), None).await;
    assert_eq!(plain.status, StatusCode::OK, "{}", plain.text);
    let plain_code = query_param(plain.body["redirectUrl"].as_str().unwrap(), "code").unwrap();
    exchange(&w, &plain_code, &client, VERIFIER).await.unwrap();

    // The client declares URL elicitation at initialize; it is remembered on its connection.
    let reply = w
        .send(
            request(Method::POST, "/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {}", tokens.access_token))
                .body(
                    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{"elicitation":{"form":{},"url":{}}}}}"#
                        .into(),
                )
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    let listed = w.console(&user, Method::GET, "/api/admin/mcp/connections", None).await;
    let connections = listed.body.as_array().unwrap();
    assert_eq!(connections.len(), 2, "{}", listed.text);
    let granted: Vec<&Value> =
        connections.iter().filter(|c| c["capabilities"] == json!([{ "name": "enroll" }])).collect();
    assert_eq!(granted.len(), 1);
    assert_eq!(granted[0]["urlElicitation"], true);
    let other = connections.iter().find(|c| c["capabilities"] == json!([])).unwrap();
    assert_eq!(other["urlElicitation"], false);
    let audited = w
        .count("SELECT count(*) FROM audit_events WHERE owner_id = $1 AND action = 'MCP_CLIENT_AUTHORIZED' AND detail = 'Claude Code (may: enroll)'", user.id)
        .await;
    assert_eq!(audited, 1);
    w.done().await;
}
