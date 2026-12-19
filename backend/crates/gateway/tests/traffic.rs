//! End to end through the whole stack, against a scripted upstream on 127.0.0.1
//! (`GatewayControllerTest`, `GatewayTrafficServiceTest`, `GatewayRequestSizeFilterTest`).

mod support;

use std::time::Duration;

use axum::body::Body;
use axum::http::Method;
use base64::Engine;
use janus_gateway::model::{AuthType, GrantScope};
use support::*;

fn ok_json(body: &'static str) -> axum::response::Response {
    answer(200, &[("content-type", "application/json")], body)
}

// ---- who may call ----

#[tokio::test]
async fn refuses_a_call_without_application_credentials() {
    let janus = Janus::start(&[]);
    let reply = janus.call(axum::http::Request::get("/gateway/billing/v1").body(Body::empty()).unwrap()).await;
    assert_eq!(reply.status, 401);
    assert_eq!(reply.code(), "authentication_required");
    assert_eq!(reply.json()["detail"], "Valid Janus application credentials are required");
}

#[tokio::test]
async fn refuses_an_unknown_bearer_token() {
    let janus = Janus::start(&[]);
    let reply = janus
        .call(
            axum::http::Request::get("/gateway/billing/v1")
                .header("authorization", "Bearer nope")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, 401);
}

#[tokio::test]
async fn refuses_a_browser_origin_the_application_did_not_declare() {
    let mut janus = Janus::start(&[]);
    let mut principal = janus.principal.clone();
    principal.allowed_origins.insert("https://app.example".into());
    janus.principal = principal.clone();
    let mut tokens = std::collections::HashMap::new();
    tokens.insert("scoped".to_string(), principal);
    struct T(std::collections::HashMap<String, janus_core::auth::applications::GatewayPrincipal>);
    impl janus_core::application_tokens::ApplicationTokenResolver for T {
        fn resolve(&self, t: &str) -> Option<janus_core::auth::applications::GatewayPrincipal> {
            self.0.get(t).cloned()
        }
    }
    janus_core::application_tokens::install(&janus.state, std::sync::Arc::new(T(tokens)));
    let up = upstream(|_, _| ok_json("{}")).await;
    janus.billing(&up);
    let reply = janus
        .call(
            axum::http::Request::get("/gateway/billing/v1")
                .header("authorization", "Bearer scoped")
                .header("origin", "https://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, 401);
    let reply = janus
        .call(
            axum::http::Request::get("/gateway/billing/v1")
                .header("authorization", "Bearer scoped")
                .header("origin", "https://app.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.text());
}

#[tokio::test]
async fn blocks_a_client_after_too_many_failed_attempts() {
    let janus = Janus::start(&[("JANUS_MAX_AUTH_FAILURES", "2")]);
    for _ in 0..3 {
        janus.call(axum::http::Request::get("/gateway/billing/v1").body(Body::empty()).unwrap()).await;
    }
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 429);
    assert_eq!(reply.code(), "authentication_throttled");
    assert!(reply.header("retry-after").is_some());
}

// ---- admission ----

#[tokio::test]
async fn an_unknown_destination_is_not_available() {
    let janus = Janus::start(&[]);
    let reply = janus.get("/gateway/nowhere/v1").await;
    assert_eq!(reply.status, 404);
    assert_eq!(reply.code(), "provider_unavailable");
}

#[tokio::test]
async fn an_api_created_after_a_refusal_answers_at_once() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    assert_eq!(janus.get("/gateway/billing/v1").await.code(), "provider_unavailable");
    assert_eq!(janus.get("/gateway/billing/v1").await.code(), "provider_unavailable");
    let fixture = janus.billing(&up);
    // Still remembered as unknown until the creation is announced.
    assert_eq!(janus.get("/gateway/billing/v1").await.code(), "provider_unavailable");
    janus.state.events.publish(janus_core::events::RegistryEvent::ProviderChanged { provider_id: fixture.provider.id });
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(up.hits(), 1);
}

#[tokio::test]
async fn a_destination_without_a_grant_is_refused() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let fixture = janus.fixture("billing", &up.url, AuthType::Bearer);
    janus.registry.providers.lock().unwrap().push(fixture.provider.clone());
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.code(), "grant_missing");
    assert_eq!(up.hits(), 0);
}

#[tokio::test]
async fn a_disabled_credential_is_refused() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::Bearer);
    let mut credential = fixture.credential.clone();
    credential.enabled = false;
    fixture.grant.credential = std::sync::Arc::new(credential);
    janus.register(&fixture);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.code(), "credential_disabled");
}

#[tokio::test]
async fn a_credential_not_provided_is_refused_before_the_vault_is_read() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::Bearer);
    let mut credential = fixture.credential.clone();
    credential.awaiting_provision = true;
    fixture.grant.credential = std::sync::Arc::new(credential);
    janus.register(&fixture);
    // Were the vault consulted, this would answer 503 instead.
    janus.secrets.unavailable.store(true, std::sync::atomic::Ordering::SeqCst);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.code(), "credential_not_provided");
    assert_eq!(up.hits(), 0);
}

#[tokio::test]
async fn a_narrowed_grant_admits_only_its_path_and_methods() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::Bearer);
    fixture.grant.scope = GrantScope::of(Some("/v1/invoices"), Some("GET"), true, None, None);
    janus.register(&fixture);
    assert_eq!(janus.get("/gateway/billing/v1/invoices/7").await.status, 200);
    let reply = janus.get("/gateway/billing/v1/customers").await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.code(), "path_not_granted");
    assert_eq!(reply.json()["detail"], "This grant admits only /v1/invoices and what is under it");
    let reply =
        janus.call(request(Method::DELETE, "/gateway/billing/v1/invoices/7").body(Body::empty()).unwrap()).await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.code(), "method_not_granted");
    assert_eq!(reply.json()["detail"], "This grant does not admit DELETE on this API");
}

#[tokio::test]
async fn an_unsupported_method_is_refused() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    janus.billing(&up);
    let reply = janus.call(request(Method::TRACE, "/gateway/billing/v1").body(Body::empty()).unwrap()).await;
    assert_eq!(reply.status, 405);
    assert_eq!(reply.code(), "method_not_supported");
}

#[tokio::test]
async fn an_encoded_separator_is_refused_before_anything_is_looked_up() {
    let janus = Janus::start(&[]);
    let reply = janus.get("/gateway/billing/v1%2F..%2Fadmin").await;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.code(), "path_invalid");
}

#[tokio::test]
async fn a_misconfigured_destination_is_reported_as_such() {
    let janus = Janus::start(&[]);
    let fixture = janus.fixture("billing", "ftp://files.example", AuthType::Bearer);
    janus.register(&fixture);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 502);
    assert_eq!(reply.code(), "provider_misconfigured");
}

#[tokio::test]
async fn a_destination_on_a_disallowed_address_is_never_contacted() {
    let janus = Janus::start(&[("JANUS_ALLOW_PRIVATE_DESTINATIONS", "false")]);
    let fixture = janus.fixture("billing", "https://127.0.0.1:9/", AuthType::Bearer);
    janus.register(&fixture);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 502);
    assert_eq!(reply.code(), "destination_blocked");
}

#[tokio::test]
async fn an_unreachable_destination_is_a_gateway_error() {
    let janus = Janus::start(&[]);
    let fixture = janus.fixture("billing", "http://127.0.0.1:9", AuthType::Bearer);
    janus.register(&fixture);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 502);
    assert_eq!(reply.code(), "upstream_unreachable");
}

#[tokio::test]
async fn an_unreadable_vault_sends_nothing() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    janus.billing(&up);
    janus.secrets.unavailable.store(true, std::sync::atomic::Ordering::SeqCst);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 503);
    assert_eq!(reply.code(), "secret_store_unavailable");
    assert_eq!(up.hits(), 0);
}

#[tokio::test]
async fn a_body_past_the_limit_is_refused() {
    let janus = Janus::start(&[("JANUS_MAX_REQUEST_BYTES", "16")]);
    let up = upstream(|_, _| ok_json("{}")).await;
    janus.billing(&up);
    let declared =
        janus.call(request(Method::POST, "/gateway/billing/v1").body(Body::from(vec![b'x'; 64])).unwrap()).await;
    assert_eq!(declared.status, 413);
    let chunks = futures::stream::iter(vec![Ok::<_, std::io::Error>(bytes::Bytes::from(vec![b'x'; 64]))]);
    let streamed =
        janus.call(request(Method::POST, "/gateway/billing/v1").body(Body::from_stream(chunks)).unwrap()).await;
    assert_eq!(streamed.status, 413);
    assert_eq!(streamed.code(), "payload_too_large");
    assert_eq!(up.hits(), 0);
}

#[tokio::test]
async fn an_identity_header_is_read_strictly() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    janus.billing(&up);
    let reply = janus
        .call(
            request(Method::GET, "/gateway/billing/v1")
                .header("x-janus-identity", "robot")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, 400);
    let reply = janus
        .call(
            request(Method::GET, "/gateway/billing/v1")
                .header("x-janus-identity", "ACCOUNT")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.code(), "connection_not_authorised");
}

// ---- presenting the credential ----

#[tokio::test]
async fn presents_a_bearer_token_and_forwards_the_call_as_made() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| answer(201, &[("content-type", "text/plain"), ("x-upstream", "1")], "made")).await;
    janus.billing(&up);
    let reply = janus
        .call(
            request(Method::POST, "/gateway/billing/v1/invoices?draft=true")
                .header("content-type", "text/plain")
                .header("cookie", "session=caller")
                .body(Body::from("payload"))
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, 201);
    assert_eq!(reply.text(), "made");
    assert_eq!(reply.header("x-upstream"), Some("1"));
    assert_eq!(reply.header("x-janus-identity"), Some("app"));
    assert!(reply.header("x-janus-correlation-id").is_some());
    let seen = up.last();
    assert_eq!(seen.method, Method::POST);
    assert_eq!(seen.path, "/v1/invoices");
    assert_eq!(seen.query.as_deref(), Some("draft=true"));
    assert_eq!(seen.header("authorization"), Some(format!("Bearer {SECRET}")));
    assert_eq!(seen.header("cookie"), None);
    assert!(seen.header("x-correlation-id").is_some());
    assert_eq!(&seen.body[..], b"payload");
}

#[tokio::test]
async fn presents_an_api_key_in_the_header_the_provider_expects() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::ApiKeyHeader);
    let mut credential = fixture.credential.clone();
    credential.header_name = Some("X-Api-Key".into());
    fixture.grant.credential = std::sync::Arc::new(credential.clone());
    fixture.credential = credential;
    janus.register(&fixture);
    janus.get("/gateway/billing/v1").await;
    assert_eq!(up.last().header("x-api-key").as_deref(), Some(SECRET));
    assert_eq!(up.last().header("authorization"), None);
}

#[tokio::test]
async fn presents_an_api_key_in_the_query_string_encoded() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::ApiKeyQuery);
    let mut credential = fixture.credential.clone();
    credential.query_parameter = Some("key".into());
    fixture.grant.credential = std::sync::Arc::new(credential.clone());
    fixture.credential = credential;
    janus.register(&fixture);
    janus.secrets.values.insert(fixture.credential.secret_path.clone(), "a b&c=d".into());
    janus.get("/gateway/billing/v1?page=2").await;
    assert_eq!(up.last().query.as_deref(), Some("page=2&key=a%20b%26c%3Dd"));
}

#[tokio::test]
async fn encodes_a_basic_credential_the_way_the_standard_requires() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let fixture = janus.fixture("billing", &up.url, AuthType::Basic);
    janus.register(&fixture);
    janus.secrets.values.insert(fixture.credential.secret_path.clone(), "user:pässword".into());
    janus.get("/gateway/billing/v1").await;
    let expected = base64::engine::general_purpose::STANDARD.encode("user:pässword".as_bytes());
    assert_eq!(up.last().header("authorization"), Some(format!("Basic {expected}")));
}

#[tokio::test]
async fn sends_the_client_id_on_the_header_the_destination_named() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::HmacSignature);
    let mut credential = fixture.credential.clone();
    credential.header_name = Some("X-Key".into());
    credential.client_id_header = Some("X-Client".into());
    credential.signature = janus_gateway::model::signature_settings(
        AuthType::HmacSignature,
        Some("HMAC_SHA256"),
        Some("{timestamp}{method}{path}{body}"),
        Some("HEX"),
        Some("X-Signature".into()),
        None,
        Some("X-Timestamp".into()),
        None,
    );
    fixture.grant.credential = std::sync::Arc::new(credential.clone());
    fixture.credential = credential;
    janus.register(&fixture);
    janus.secrets.values.insert(fixture.credential.secret_path.clone(), "client-7:signing-secret".into());
    let reply = janus.get("/gateway/billing/v1/orders").await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    let seen = up.last();
    assert_eq!(seen.header("x-client").as_deref(), Some("client-7"));
    assert_eq!(seen.header("x-key").as_deref(), Some("client-7"));
    assert_eq!(seen.header("x-signature").map(|s| s.len()), Some(64));
    assert!(seen.header("x-timestamp").is_some());
}

#[tokio::test]
async fn reads_no_secret_for_a_destination_that_needs_none() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let fixture = janus.fixture("billing", &up.url, AuthType::None);
    janus.registry.providers.lock().unwrap().push(fixture.provider.clone());
    janus.registry.grants.lock().unwrap().push(fixture.grant.clone());
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(up.last().header("authorization"), None);
}

// ---- what comes back ----

#[tokio::test]
async fn does_not_return_the_providers_session_or_authentication_headers() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| {
        answer(
            200,
            &[
                ("set-cookie", "upstream=1"),
                ("www-authenticate", "Bearer"),
                ("x-janus-cache", "forged"),
                ("x-kept", "yes"),
            ],
            "{}",
        )
    })
    .await;
    janus.billing(&up);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.header("set-cookie"), None);
    assert_eq!(reply.header("www-authenticate"), None);
    assert_eq!(reply.header("x-kept"), Some("yes"));
    assert_ne!(reply.cache(), Some("forged"));
}

#[tokio::test]
async fn scrubs_the_credential_out_of_anything_the_provider_echoes_back() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, seen| {
        let echoed = seen.header("authorization").unwrap_or_default();
        answer(200, &[("content-type", "application/json"), ("x-echo", &echoed)], format!("{{\"auth\":\"{echoed}\"}}"))
    })
    .await;
    janus.billing(&up);
    let reply = janus.get("/gateway/billing/v1").await;
    assert!(!reply.text().contains(SECRET), "{}", reply.text());
    assert!(reply.text().contains("[REDACTED]"));
    assert!(!reply.header("x-echo").unwrap_or_default().contains(SECRET));
}

#[tokio::test]
async fn restates_an_xml_answer_as_json_where_the_destination_asks_for_it() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| {
        answer(200, &[("content-type", "application/xml"), ("etag", "\"v1\"")], "<invoice><id>7</id></invoice>")
    })
    .await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::Bearer);
    fixture.provider.normalize_json = true;
    janus.register(&fixture);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.header("content-type"), Some("application/json"));
    assert_eq!(reply.json()["invoice"]["id"], "7");
    assert_eq!(reply.header("etag"), None);
    assert!(reply.header("x-janus-transform").is_some());
    assert!(reply.headers.get_all("vary").iter().any(|v| v == "Accept"));
}

// ---- the shared cache ----

fn cacheable(_: usize, _: &Seen) -> axum::response::Response {
    answer(
        200,
        &[("content-type", "application/json"), ("cache-control", "max-age=60"), ("etag", "\"v1\"")],
        "{\"n\":1}",
    )
}

#[tokio::test]
async fn a_stored_answer_is_served_without_calling_again() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    janus.billing(&up);
    let first = janus.get("/gateway/billing/v1/plans").await;
    assert_eq!(first.cache(), Some("MISS"));
    let second = janus.get("/gateway/billing/v1/plans").await;
    assert_eq!(second.cache(), Some("HIT"));
    assert_eq!(second.text(), "{\"n\":1}");
    assert!(second.header("age").is_some());
    assert_eq!(up.hits(), 1);
}

#[tokio::test]
async fn a_caller_asking_for_a_fresh_copy_gets_one() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    janus.billing(&up);
    janus.get("/gateway/billing/v1/plans").await;
    let reply = janus
        .call(
            request(Method::GET, "/gateway/billing/v1/plans")
                .header("cache-control", "no-cache")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.cache(), Some("MISS"));
    assert_eq!(up.hits(), 2);
}

#[tokio::test]
async fn a_write_is_never_answered_from_the_store_and_drops_what_was_stored() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    janus.billing(&up);
    janus.get("/gateway/billing/v1/plans").await;
    let write = janus.call(request(Method::PUT, "/gateway/billing/v1/plans").body(Body::from("{}")).unwrap()).await;
    assert_eq!(write.cache(), Some("BYPASS"));
    let again = janus.get("/gateway/billing/v1/plans").await;
    assert_eq!(again.cache(), Some("MISS"));
    assert_eq!(up.hits(), 3);
}

#[tokio::test]
async fn stores_nothing_for_a_provider_that_does_not_allow_it() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::Bearer);
    fixture.provider.cache_enabled = false;
    janus.register(&fixture);
    janus.get("/gateway/billing/v1/plans").await;
    let reply = janus.get("/gateway/billing/v1/plans").await;
    assert_eq!(reply.cache(), Some("BYPASS"));
    assert_eq!(up.hits(), 2);
}

#[tokio::test]
async fn a_confirmed_stored_answer_is_returned_without_its_body_being_sent_again() {
    let janus = Janus::start(&[]);
    let up = upstream(|index, seen| {
        if index == 0 {
            answer(200, &[("cache-control", "max-age=0"), ("etag", "\"v1\"")], "original")
        } else {
            assert_eq!(seen.header("if-none-match").as_deref(), Some("\"v1\""));
            answer(304, &[("cache-control", "max-age=30")], "")
        }
    })
    .await;
    janus.billing(&up);
    janus.get("/gateway/billing/v1/plans").await;
    let reply = janus.get("/gateway/billing/v1/plans").await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.cache(), Some("REVALIDATED"));
    assert_eq!(reply.text(), "original");
    assert_eq!(janus.get("/gateway/billing/v1/plans").await.cache(), Some("HIT"));
}

#[tokio::test]
async fn announces_the_freshness_a_provider_policy_granted() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::Bearer);
    fixture.provider.cache_ttl_seconds = 45;
    janus.register(&fixture);
    let reply = janus.get("/gateway/billing/v1/plans").await;
    assert_eq!(reply.header("cache-control"), Some("private, max-age=45"));
}

#[tokio::test]
async fn answers_a_callers_own_if_none_match_from_the_store() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    janus.billing(&up);
    janus.get("/gateway/billing/v1/plans").await;
    let reply = janus
        .call(
            request(Method::GET, "/gateway/billing/v1/plans")
                .header("if-none-match", "W/\"v1\"")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, 304);
    assert!(reply.body.is_empty());
    assert_eq!(up.hits(), 1);
}

#[tokio::test]
async fn never_answers_a_range_from_the_store() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    janus.billing(&up);
    janus.get("/gateway/billing/v1/plans").await;
    let reply = janus
        .call(
            request(Method::GET, "/gateway/billing/v1/plans").header("range", "bytes=0-1").body(Body::empty()).unwrap(),
        )
        .await;
    assert_ne!(reply.cache(), Some("HIT"));
    assert_eq!(up.hits(), 2);
}

#[tokio::test]
async fn identical_concurrent_calls_share_one_upstream_call() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| {
        std::thread::sleep(Duration::from_millis(200));
        answer(200, &[("cache-control", "max-age=60")], "shared")
    })
    .await;
    janus.billing(&up);
    let (a, b) = tokio::join!(janus.get("/gateway/billing/v1/plans"), janus.get("/gateway/billing/v1/plans"));
    let mut seen = [a.cache().unwrap().to_string(), b.cache().unwrap().to_string()];
    seen.sort();
    assert_eq!(seen, ["COALESCED".to_string(), "MISS".to_string()]);
    assert_eq!(up.hits(), 1);
}

// ---- allowances, retries, cooldowns ----

#[tokio::test]
async fn refuses_a_caller_that_has_spent_its_own_allowance() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| ok_json("{}")).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::Bearer);
    fixture.grant.rate_limit_per_minute = 1;
    fixture.grant.rate_limit_burst = 1;
    janus.register(&fixture);
    let first = janus.get("/gateway/billing/v1").await;
    assert_eq!(first.header("x-janus-ratelimit-limit"), Some("1"));
    assert_eq!(first.header("x-janus-ratelimit-remaining"), Some("0"));
    let second = janus.get("/gateway/billing/v1").await;
    assert_eq!(second.status, 429);
    assert_eq!(second.code(), "rate_limit_grant");
    assert!(second.header("retry-after").is_some());
    assert_eq!(second.header("x-janus-ratelimit-limit"), Some("1"));
    assert_eq!(up.hits(), 1);
}

#[tokio::test]
async fn retries_an_idempotent_call_that_the_provider_could_not_serve() {
    let janus = Janus::start(&[]);
    let up = upstream(|index, _| if index == 0 { answer(503, &[], "busy") } else { ok_json("{}") }).await;
    janus.billing(&up);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("x-janus-upstream-attempts"), Some("2"));
}

#[tokio::test]
async fn does_not_retry_a_call_that_could_happen_twice() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| answer(503, &[], "busy")).await;
    janus.billing(&up);
    let reply = janus.call(request(Method::POST, "/gateway/billing/v1").body(Body::from("{}")).unwrap()).await;
    assert_eq!(reply.status, 503);
    assert_eq!(reply.header("x-janus-error"), None);
    assert_eq!(up.hits(), 1);
}

#[tokio::test]
async fn holds_the_door_for_everybody_when_a_provider_asks_for_a_long_pause() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| answer(429, &[("retry-after", "120")], "slow down")).await;
    janus.billing(&up);
    let first = janus.get("/gateway/billing/v1").await;
    assert_eq!(first.status, 429);
    assert_eq!(first.header("x-janus-error"), None, "the provider's own refusal is relayed");
    let second = janus.get("/gateway/billing/v1").await;
    assert_eq!(second.status, 429);
    assert_eq!(second.code(), "provider_cooldown");
    assert_eq!(up.hits(), 1);
}

#[tokio::test]
async fn serves_an_expired_answer_rather_than_an_error_when_the_provider_fails() {
    let janus = Janus::start(&[]);
    let up = upstream(|index, _| {
        if index == 0 { answer(200, &[("cache-control", "max-age=0")], "kept") } else { answer(503, &[], "down") }
    })
    .await;
    janus.billing(&up);
    janus.get("/gateway/billing/v1/plans").await;
    let reply = janus.get("/gateway/billing/v1/plans").await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.cache(), Some("STALE"));
    assert_eq!(reply.text(), "kept");
    assert_eq!(reply.header("cache-control"), Some("max-age=0"));
}

// ---- identities ----

#[tokio::test]
async fn does_not_reach_for_an_account_nobody_has_connected() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| answer(401, &[], "no")).await;
    janus.billing(&up);
    let reply = janus.get("/gateway/billing/v1").await;
    assert_eq!(reply.status, 401);
    assert_eq!(reply.header("x-janus-identity"), Some("app"));
    assert_eq!(up.hits(), 1);
}

// ---- journal and measurements ----

#[tokio::test]
async fn measures_every_call_with_its_destination_and_outcome() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    janus.billing(&up);
    janus.get("/gateway/billing/v1").await;
    janus.get("/gateway/billing/v1").await;
    janus.get("/gateway/nowhere/v1").await;
    let metrics = &janus.gateway.metrics;
    assert_eq!(metrics.find(&[("provider", "billing"), ("cache", "MISS"), ("outcome", "SUCCESS")]).unwrap().0, 1);
    assert_eq!(metrics.find(&[("provider", "billing"), ("cache", "HIT")]).unwrap().0, 1);
    assert_eq!(metrics.find(&[("provider", "unknown"), ("outcome", "DENIED"), ("status", "404")]).unwrap().0, 1);
}
