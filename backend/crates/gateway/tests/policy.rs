//! What the gateway forgets when the registry changes, and what it reports
//! (`TrafficPolicyRegistryTest`, `GatewayTrafficAdminController`).

mod support;

use janus_core::events::RegistryEvent;
use janus_core::provider_cache::ProviderCachePurger;
use janus_core::upstream_tokens::{UpstreamTokenSeed, UpstreamTokenSeeder};
use janus_gateway::cooldown::UpstreamCooldown;
use janus_gateway::model::{AuthType, Identity};
use support::*;
use uuid::Uuid;

fn cacheable(_: usize, _: &Seen) -> axum::response::Response {
    answer(200, &[("cache-control", "max-age=60")], "{}")
}

#[tokio::test]
async fn forgetting_a_provider_drops_its_stored_answers_its_bucket_and_its_cooldown() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    let fixture = janus.billing(&up);
    let other = janus.fixture("other", &up.url, AuthType::Bearer);
    janus.register(&other);
    janus.get("/gateway/billing/v1").await;
    janus.get("/gateway/other/v1").await;
    let key = UpstreamCooldown::key(fixture.provider.id, fixture.credential.id);
    janus.gateway.cooldown.pause(&key, fixture.provider.id, 429, 300);
    let dropped = janus.state.ext::<ProviderCachePurger>().purge(fixture.provider.id);
    assert_eq!(dropped, 1);
    assert_eq!(janus.gateway.cache.stats().entries, 1);
    assert!(janus.gateway.cooldown.remaining(&key).is_none());
}

#[tokio::test]
async fn forgetting_a_credential_drops_its_token_its_answers_and_the_grants_carrying_it() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    let fixture = janus.billing(&up);
    janus.get("/gateway/billing/v1").await;
    janus.gateway.token_cache.store(fixture.credential.id, Identity::App, "held", Some(3600));
    janus.state.events.publish(RegistryEvent::CredentialChanged {
        credential_id: fixture.credential.id,
        provider_id: Some(fixture.provider.id),
    });
    assert_eq!(janus.gateway.cache.stats().entries, 0);
    assert_eq!(janus.gateway.authorizations.stats().grants, 0);
    assert!(janus.gateway.token_cache.lookup(fixture.credential.id, Identity::App).is_none());
}

#[tokio::test]
async fn forgetting_a_grant_resets_its_allowance_without_touching_the_store() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    let mut fixture = janus.fixture("billing", &up.url, AuthType::Bearer);
    fixture.grant.rate_limit_per_minute = 1;
    fixture.grant.rate_limit_burst = 1;
    janus.register(&fixture);
    janus.get("/gateway/billing/v1").await;
    assert_eq!(janus.get("/gateway/billing/v2").await.status, 429);
    janus.state.events.publish(RegistryEvent::GrantChanged {
        grant_id: fixture.grant.id,
        application_id: fixture.grant.application_id,
        provider_id: fixture.provider.id,
    });
    assert_eq!(janus.gateway.cache.stats().entries, 1);
    assert_eq!(janus.get("/gateway/billing/v2").await.status, 200);
}

#[tokio::test]
async fn purging_empties_the_whole_store() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    janus.billing(&up);
    janus.get("/gateway/billing/v1").await;
    janus.get("/gateway/billing/v2").await;
    assert_eq!(janus.gateway.purge_cache(), 2);
    assert_eq!(janus.gateway.cache.stats().entries, 0);
}

#[tokio::test]
async fn a_seeded_account_token_is_presented_without_an_exchange() {
    let janus = Janus::start(&[]);
    let seeder = janus.state.ext::<UpstreamTokenSeeder>();
    let credential = Uuid::new_v4();
    seeder.seed(UpstreamTokenSeed {
        credential_id: credential,
        access_token: "account-token".into(),
        expires_in: Some(std::time::Duration::from_secs(3600)),
        token_type: Some("Bearer".into()),
    });
    assert_eq!(janus.gateway.token_cache.lookup(credential, Identity::Account).as_deref(), Some("account-token"));
}

#[tokio::test]
async fn reports_what_is_stored_and_which_providers_are_refusing_traffic_soonest_first() {
    let janus = Janus::start(&[]);
    let up = upstream(cacheable).await;
    let soon = janus.billing(&up);
    let later = janus.fixture("later", &up.url, AuthType::Bearer);
    janus.register(&later);
    janus.get("/gateway/billing/v1").await;
    janus.get("/gateway/billing/v1").await;
    let credential = Uuid::new_v4();
    janus.gateway.cooldown.pause(&UpstreamCooldown::key(later.provider.id, credential), later.provider.id, 503, 300);
    janus.gateway.cooldown.pause(&UpstreamCooldown::key(soon.provider.id, credential), soon.provider.id, 429, 30);
    let report = janus_gateway::admin::report(&janus.gateway).await.unwrap();
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["cache"]["entries"], 1);
    assert_eq!(json["cache"]["hitRatio"], 0.5);
    assert_eq!(json["cache"]["outcomes"]["HIT"], 1);
    assert!(json["authorization"]["hitRatio"].as_f64().unwrap() > 0.0);
    assert_eq!(json["cooldowns"][0]["providerSlug"], "billing");
    assert_eq!(json["cooldowns"][0]["status"], 429);
    assert_eq!(json["cooldowns"][1]["providerName"], "later");
    assert!(json["cooldowns"][1]["until"].as_str().unwrap().ends_with('Z'));
}
