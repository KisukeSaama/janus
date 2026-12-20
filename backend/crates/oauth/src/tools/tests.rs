//! `McpToolsTest`, plus the database-backed behaviour the Java test reached through mocks.

use janus_core::auth::{AccountRole, ActingAssistant, ConsoleUser};
use janus_core::state::AppState;
use janus_core::testing::{self, TestDb};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{ToolFailure, Tools};

fn tools() -> Tools {
    Tools::load().expect("catalogue")
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn person(id: Uuid, role: AccountRole) -> ConsoleUser {
    ConsoleUser {
        id,
        username: "ana".into(),
        display_name: "Ana".into(),
        role,
        assistant: Some(ActingAssistant { connection_id: Uuid::nil(), client_name: "Claude Code".into() }),
        session_id: None,
        acting: None,
    }
}

fn definition<'a>(tools: &'a Tools, name: &str) -> &'a Value {
    tools.definitions().iter().find(|t| t["name"] == name).unwrap()
}

fn refusal(result: Result<Vec<String>, ToolFailure>) -> String {
    match result {
        Err(ToolFailure::Message(m)) => m,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// The providers module's state, which `janus_providers::init` stores at startup.
fn with_providers(state: AppState) -> AppState {
    state.extensions.insert(janus_providers::Providers::new(&state.config).expect("providers"));
    state
}

/// State over a pool that is never reached: everything refused before a query.
fn offline() -> AppState {
    with_providers(testing::state(testing::lazy_pool()))
}

#[test]
fn every_advertised_tool_has_a_schema_and_annotations() {
    let tools = tools();
    let names: Vec<&str> = tools.definitions().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in ["whoami", "create_api", "update_api", "create_app", "create_grant", "get_janus_md"] {
        assert!(names.contains(&expected), "{expected}");
    }
    for tool in tools.definitions() {
        for key in ["name", "description", "inputSchema", "annotations"] {
            assert!(tool.get(key).is_some(), "{key} on {}", tool["name"]);
        }
        assert_eq!(tool["inputSchema"]["type"], "object");
    }
}

#[test]
fn an_update_tool_takes_its_create_shape_with_only_the_id_required() {
    let tools = tools();
    let update = definition(&tools, "update_api");
    let create = definition(&tools, "create_api");
    assert_eq!(update["inputSchema"]["required"], json!(["id"]));
    let update_props = update["inputSchema"]["properties"].as_object().unwrap();
    for key in create["inputSchema"]["properties"].as_object().unwrap().keys() {
        assert!(update_props.contains_key(key), "{key}");
    }
    assert_eq!(create["inputSchema"]["required"], json!(["name", "slug", "baseUrl", "authType"]));
    assert_eq!(create["inputSchema"]["additionalProperties"], json!(false));
    assert_eq!(update_props.keys().next().map(String::as_str), Some("id"));
}

#[test]
fn destructive_tools_say_they_are() {
    let tools = tools();
    assert_eq!(definition(&tools, "delete_api")["annotations"]["destructiveHint"], true);
    assert_eq!(definition(&tools, "list_apis")["annotations"]["readOnlyHint"], true);
    assert_eq!(definition(&tools, "create_app")["annotations"]["readOnlyHint"], false);
    assert_eq!(definition(&tools, "update_grant")["annotations"]["idempotentHint"], true);
    assert_eq!(definition(&tools, "ping_api")["annotations"]["openWorldHint"], true);
}

#[test]
fn a_catalogue_that_disagrees_with_the_handlers_is_refused() {
    let err = Tools::from_catalogue(r#"{"shapes": {}, "tools": [{"name": "whoami"}]}"#).err().unwrap();
    assert!(err.to_string().contains("handlers exist for"));
}

#[tokio::test]
async fn a_misspelled_field_is_refused_rather_than_ignored() {
    let state = offline();
    let user = person(Uuid::new_v4(), AccountRole::User);
    let m = refusal(tools().call(&state, &user, "create_app", &args(json!({"name": "orders", "enabeld": true}))).await);
    assert_eq!(m, "Unknown argument(s) [enabeld]; accepted: [name, description, enabled, allowedOrigins]");
}

#[tokio::test]
async fn arguments_are_validated_like_the_console_validates_a_form() {
    let state = offline();
    let user = person(Uuid::new_v4(), AccountRole::Admin);
    let tools = tools();
    let m = refusal(tools.call(&state, &user, "create_app", &args(json!({"name": ""}))).await);
    assert_eq!(m, "Invalid arguments: name must not be blank");
    let m = refusal(
        tools
            .call(
                &state,
                &user,
                "create_api",
                &args(json!({"name": "Spotify", "slug": "Not A Slug", "baseUrl": "x", "authType": "NONE"})),
            )
            .await,
    );
    assert_eq!(m, "Invalid arguments: slug must be lowercase letters, digits, and hyphens");
}

#[tokio::test]
async fn an_unusable_value_names_the_field() {
    let state = offline();
    let user = person(Uuid::new_v4(), AccountRole::Admin);
    let m = refusal(
        tools()
            .call(
                &state,
                &user,
                "create_api",
                &args(json!({"name": "Spotify", "slug": "spotify", "baseUrl": "x", "authType": "TELEPATHY"})),
            )
            .await,
    );
    assert_eq!(m, "Argument 'authType' is missing or has an unusable value");
}

#[tokio::test]
async fn whoami_says_whether_the_catalogue_is_theirs_to_change() {
    let state = offline();
    let user = person(Uuid::new_v4(), AccountRole::User);
    let text = tools().call(&state, &user, "whoami", &Map::new()).await.unwrap().remove(0);
    for part in ["\"role\":\"USER\"", "\"managesApiCatalogue\":false", "Claude Code", "\"privateDestinations\":false"] {
        assert!(text.contains(part), "{part} in {text}");
    }
}

#[tokio::test]
async fn an_id_must_be_an_id() {
    let state = offline();
    let user = person(Uuid::new_v4(), AccountRole::Admin);
    let tools = tools();
    let m = refusal(tools.call(&state, &user, "delete_api", &args(json!({"id": "spotify"}))).await);
    assert_eq!(m, "'id' must be a UUID");
    let m = refusal(tools.call(&state, &user, "get_api", &Map::new()).await);
    assert_eq!(m, "Pass either id or slug");
}

/* ── Against a database ─────────────────────────────────────────────── */

async fn account(state: &AppState, role: AccountRole) -> ConsoleUser {
    let id = Uuid::new_v4();
    let username = format!("u{}", id.simple());
    sqlx::query(
        "INSERT INTO accounts (id, username, display_name, email, password_hash, role) VALUES ($1, $2, $3, $4, '!', $5)",
    )
    .bind(id)
    .bind(&username)
    .bind("Ana")
    .bind(format!("{username}@example.com"))
    .bind(role.as_str())
    .execute(&state.db)
    .await
    .unwrap();
    // Acting through a connection that exists, as a bearer always names one.
    let client = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO mcp_clients (id, client_name, redirect_uris) VALUES ($1, 'Claude Code', 'http://127.0.0.1/cb')",
    )
    .bind(client)
    .execute(&state.db)
    .await
    .unwrap();
    let connection = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO mcp_connections (id, client_id, account_id, access_token_hash, access_expires_at, refresh_token_hash, \
         refresh_expires_at, authorized_at) VALUES ($1, $2, $3, $4, now() + interval '1 hour', $5, now() + interval '30 days', now())",
    )
    .bind(connection)
    .bind(client)
    .bind(id)
    .bind(Uuid::new_v4().to_string())
    .bind(Uuid::new_v4().to_string())
    .execute(&state.db)
    .await
    .unwrap();
    let mut user = ConsoleUser { username, ..person(id, role) };
    user.assistant = Some(ActingAssistant { connection_id: connection, client_name: "Claude Code".into() });
    user
}

fn db_state(db: &TestDb) -> AppState {
    // Destinations are not resolved, so the tests never depend on DNS.
    with_providers(testing::state_with(
        testing::config(&[("JANUS_ALLOW_PRIVATE_DESTINATIONS", "true")]),
        db.pool.clone(),
    ))
}

fn parse(blocks: Vec<String>) -> Value {
    serde_json::from_str(&blocks[0]).unwrap()
}

#[tokio::test]
async fn creating_an_app_never_hands_the_key_to_the_assistant() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let user = account(&state, AccountRole::User).await;
    let blocks = tools().call(&state, &user, "create_app", &args(json!({"name": "orders"}))).await.unwrap();
    let text = blocks.join("");
    assert!(!text.contains("jns_"));
    let body = parse(blocks);
    // What it says instead: how the service fetches its own key.
    assert_eq!(body["enrollment"]["grantType"], "urn:ietf:params:oauth:grant-type:device_code");
    assert_eq!(body["enrollment"]["applicationId"], body["application"]["id"]);
    assert_eq!(body["application"]["createdVia"], "mcp");
    assert_eq!(body["application"]["enabled"], true, "a record created from a conversation is live");
    let id: Uuid = body["application"]["id"].as_str().unwrap().parse().unwrap();
    let audited: String = sqlx::query_scalar("SELECT detail FROM audit_events WHERE action = 'APPLICATION_CREATED'")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(audited, format!("{id} (via MCP: Claude Code)"));
    let again = refusal(tools().call(&state, &user, "create_app", &args(json!({"name": "orders"}))).await);
    assert_eq!(again, "You already have a service with that name");
    db.drop().await;
}

#[tokio::test]
async fn an_update_is_a_patch_over_what_is_stored() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let user = account(&state, AccountRole::User).await;
    let tools = tools();
    let created = parse(
        tools
            .call(
                &state,
                &user,
                "create_app",
                &args(json!({"name": "orders", "description": "Orders service", "allowedOrigins": ["https://a.example.com"]})),
            )
            .await
            .unwrap(),
    );
    let id = created["application"]["id"].as_str().unwrap().to_string();
    let updated =
        parse(tools.call(&state, &user, "update_app", &args(json!({"id": id, "enabled": false}))).await.unwrap());
    assert_eq!(updated["name"], "orders");
    assert_eq!(updated["description"], "Orders service");
    assert_eq!(updated["allowedOrigins"], json!(["https://a.example.com"]));
    assert_eq!(updated["enabled"], false);
    // Somebody else's record is not found rather than refused.
    let other = account(&state, AccountRole::User).await;
    let m = refusal(tools.call(&state, &other, "update_app", &args(json!({"id": id, "enabled": true}))).await);
    assert_eq!(m, "Application not found");
    db.drop().await;
}

#[tokio::test]
async fn an_ordinary_account_cannot_change_the_catalogue() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let user = account(&state, AccountRole::User).await;
    let m = refusal(
        tools()
            .call(
                &state,
                &user,
                "create_api",
                &args(json!({"name": "Spotify", "slug": "spotify", "baseUrl": "https://api.spotify.com", "authType": "NONE"})),
            )
            .await,
    );
    assert_eq!(m, "Not permitted for this account: Only administrators manage APIs");
    db.drop().await;
}

#[tokio::test]
async fn a_grant_patch_keeps_its_scope() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let admin = account(&state, AccountRole::Admin).await;
    let tools = tools();
    let api = parse(
        tools
            .call(
                &state,
                &admin,
                "create_api",
                &args(json!({"name": "Spotify", "slug": "spotify", "baseUrl": "https://api.spotify.com/", "authType": "NONE"})),
            )
            .await
            .unwrap(),
    );
    assert_eq!(api["baseUrl"], "https://api.spotify.com");
    let provider_id: Uuid = api["id"].as_str().unwrap().parse().unwrap();
    let app = parse(tools.call(&state, &admin, "create_app", &args(json!({"name": "orders"}))).await.unwrap());
    let credential_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id) VALUES ($1, 'spotify', $2, 'NONE', $3, $4)",
    )
    .bind(credential_id)
    .bind(provider_id)
    .bind(format!("janus/spotify/{credential_id}"))
    .bind(admin.id)
    .execute(&state.db)
    .await
    .unwrap();
    let grant = parse(
        tools
            .call(
                &state,
                &admin,
                "create_grant",
                &args(json!({
                    "applicationId": app["application"]["id"],
                    "providerId": provider_id.to_string(),
                    "credentialId": credential_id.to_string(),
                    "rateLimitPerMinute": 60,
                    "pathPrefix": "v1/albums/",
                    "methods": ["get"],
                })),
            )
            .await
            .unwrap(),
    );
    assert_eq!(grant["pathPrefix"], "/v1/albums");
    let id = grant["id"].as_str().unwrap().to_string();
    let updated = parse(
        tools.call(&state, &admin, "update_grant", &args(json!({"id": id, "rateLimitPerMinute": 120}))).await.unwrap(),
    );
    assert_eq!(updated["rateLimitPerMinute"], 120);
    assert_eq!(updated["pathPrefix"], "/v1/albums");
    assert_eq!(updated["methods"], json!(["GET"]));
    assert_eq!(updated["applicationId"], grant["applicationId"]);
    // The second grant for the same pair conflicts at the database.
    let m = refusal(
        tools
            .call(
                &state,
                &admin,
                "create_grant",
                &args(json!({
                    "applicationId": app["application"]["id"],
                    "providerId": provider_id.to_string(),
                    "credentialId": credential_id.to_string(),
                })),
            )
            .await,
    );
    assert_eq!(m, "The record is still referenced or conflicts with an existing record");
    // A GraphQL scope on an API that is not one is refused before anything is stored.
    let m = refusal(
        tools.call(&state, &admin, "update_grant", &args(json!({"id": id, "graphqlOperations": ["QUERY"]}))).await,
    );
    assert!(m.starts_with("This API declares no GraphQL endpoint"), "{m}");
    // Deleting the API takes its grants and credentials with it: in the console, since it holds one.
    janus_providers::service::delete(&state, &admin, provider_id).await.unwrap();
    let grants = parse(tools.call(&state, &admin, "list_grants", &Map::new()).await.unwrap());
    assert_eq!(grants["grants"], json!([]));
    db.drop().await;
}

#[tokio::test]
async fn the_catalogue_is_paged_and_marks_what_is_activated() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let admin = account(&state, AccountRole::SuperAdmin).await;
    let tools = tools();
    for (name, slug) in [("Spotify", "spotify"), ("Twitch", "twitch")] {
        tools
            .call(
                &state,
                &admin,
                "create_api",
                &args(json!({"name": name, "slug": slug, "baseUrl": format!("https://{slug}.example.com"), "authType": "BEARER"})),
            )
            .await
            .unwrap();
    }
    let page = parse(tools.call(&state, &admin, "list_apis", &args(json!({"query": "TW", "size": 1}))).await.unwrap());
    assert_eq!(page["totalElements"], 1);
    assert_eq!(page["content"][0]["slug"], "twitch");
    assert_eq!(page["content"][0]["activated"], false);
    let by_slug = parse(tools.call(&state, &admin, "get_api", &args(json!({"slug": "spotify"}))).await.unwrap());
    assert_eq!(by_slug["authType"], "BEARER");
    let m = refusal(tools.call(&state, &admin, "get_api", &args(json!({"slug": "nope"}))).await);
    assert_eq!(m, "Provider not found");
    let taken = refusal(
        tools
            .call(
                &state,
                &admin,
                "create_api",
                &args(
                    json!({"name": "Again", "slug": "spotify", "baseUrl": "https://x.example.com", "authType": "NONE"}),
                ),
            )
            .await,
    );
    assert_eq!(taken, "An API with that slug already exists");
    db.drop().await;
}

#[tokio::test]
async fn the_agent_file_arrives_as_its_own_block() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let admin = account(&state, AccountRole::Admin).await;
    let tools = tools();
    let app = parse(tools.call(&state, &admin, "create_app", &args(json!({"name": "orders"}))).await.unwrap());
    let application_id = app["application"]["id"].as_str().unwrap().to_string();
    for slug in ["spotify", "twitch"] {
        let api = parse(
            tools
                .call(
                    &state,
                    &admin,
                    "create_api",
                    &args(json!({"name": slug, "slug": slug, "baseUrl": format!("https://{slug}.example.com"), "authType": "NONE"})),
                )
                .await
                .unwrap(),
        );
        let provider_id: Uuid = api["id"].as_str().unwrap().parse().unwrap();
        let credential_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id) VALUES ($1, $2, $3, 'NONE', $4, $5)",
        )
        .bind(credential_id)
        .bind(slug)
        .bind(provider_id)
        .bind(format!("janus/{slug}/{credential_id}"))
        .bind(admin.id)
        .execute(&state.db)
        .await
        .unwrap();
        tools
            .call(
                &state,
                &admin,
                "create_grant",
                &args(json!({
                    "applicationId": application_id,
                    "providerId": provider_id.to_string(),
                    "credentialId": credential_id.to_string(),
                })),
            )
            .await
            .unwrap();
    }

    let blocks =
        tools.call(&state, &admin, "get_janus_md", &args(json!({"applicationId": application_id}))).await.unwrap();
    assert_eq!(blocks.len(), 2);
    assert!(blocks[0].contains("JANUS.md") && blocks[0].contains("2 API(s)"), "{}", blocks[0]);
    assert!(blocks[1].starts_with("# Janus gateway\n"));
    assert!(blocks[1].contains("- **spotify**: `/gateway/spotify/…`"));
    assert!(blocks[1].contains("# this service (orders)"));

    // Without an application, the placeholder; with somebody else's, not found.
    let placeholder = tools.call(&state, &admin, "get_janus_md", &Map::new()).await.unwrap();
    assert!(placeholder[0].contains("0 API(s)"));
    let other = account(&state, AccountRole::User).await;
    let m = refusal(tools.call(&state, &other, "get_janus_md", &args(json!({"applicationId": application_id}))).await);
    assert_eq!(m, "Application not found");
    db.drop().await;
}

/// A guardrail's refusal: its code and the console page it points at.
fn guardrail(result: Result<Vec<String>, ToolFailure>) -> (&'static str, String, String) {
    match result {
        Err(ToolFailure::Refused { code, message, console_url }) => (code, message, console_url),
        other => panic!("expected a guardrail, got {other:?}"),
    }
}

async fn credential_of(state: &AppState, owner: Uuid, provider: &str, name: &str) -> String {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id) VALUES ($1, $2, $3::uuid, 'NONE', $4, $5)",
    )
    .bind(id)
    .bind(name)
    .bind(provider)
    .bind(format!("janus/{name}/{id}"))
    .bind(owner)
    .execute(&state.db)
    .await
    .unwrap();
    id.to_string()
}

#[tokio::test]
async fn a_grant_is_rescoped_over_mcp_but_never_moved() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let admin = account(&state, AccountRole::Admin).await;
    let tools = tools();
    let mut apis = Vec::new();
    for slug in ["spotify", "twitch"] {
        let api = parse(
            tools
                .call(
                    &state,
                    &admin,
                    "create_api",
                    &args(json!({"name": slug, "slug": slug, "baseUrl": format!("https://{slug}.example.com"), "authType": "NONE"})),
                )
                .await
                .unwrap(),
        );
        apis.push(api["id"].as_str().unwrap().to_string());
    }
    let spotify = credential_of(&state, admin.id, &apis[0], "spotify").await;
    let twitch = credential_of(&state, admin.id, &apis[1], "twitch").await;
    let orders = parse(tools.call(&state, &admin, "create_app", &args(json!({"name": "orders"}))).await.unwrap());
    let orders = orders["application"]["id"].as_str().unwrap().to_string();
    let mine = parse(tools.call(&state, &admin, "create_app", &args(json!({"name": "mine"}))).await.unwrap());
    let mine = mine["application"]["id"].as_str().unwrap().to_string();
    let grant = parse(
        tools
            .call(
                &state,
                &admin,
                "create_grant",
                &args(json!({"applicationId": orders, "providerId": apis[0], "credentialId": spotify})),
            )
            .await
            .unwrap(),
    );
    let id = grant["id"].as_str().unwrap().to_string();

    // Pulling somebody's existing access onto another app, or onto another API, is a person's call.
    for moved in [
        json!({"id": id, "applicationId": mine}),
        json!({"id": id, "providerId": apis[1], "credentialId": twitch}),
        json!({"id": id, "credentialId": twitch, "methods": ["GET"]}),
    ] {
        let (code, message, url) = guardrail(tools.call(&state, &admin, "update_grant", &args(moved.clone())).await);
        assert_eq!(code, "approval_required", "{moved}");
        assert!(message.starts_with("Changing "), "{message}");
        assert!(url.ends_with("/registry/applications"), "{url}");
    }
    let stored = parse(tools.call(&state, &admin, "list_grants", &Map::new()).await.unwrap());
    assert_eq!(stored["grants"][0]["applicationId"], orders);
    assert_eq!(stored["grants"][0]["credentialId"], spotify);
    assert_eq!(stored["grants"][0]["methods"], json!([]));

    // Restating what is stored, and changing what the grant allows, are fine.
    let rescoped = parse(
        tools
            .call(
                &state,
                &admin,
                "update_grant",
                &args(json!({"id": id, "applicationId": orders, "methods": ["GET"], "enabled": false})),
            )
            .await
            .unwrap(),
    );
    assert_eq!((rescoped["methods"].clone(), rescoped["enabled"].clone()), (json!(["GET"]), json!(false)));

    // And a re-binding made meanwhile in the console is not undone by a stale patch.
    let request: janus_registry::grants::GrantRequest = serde_json::from_value(
        json!({"applicationId": mine, "providerId": apis[0], "credentialId": spotify, "enabled": true}),
    )
    .unwrap();
    let raced = janus_registry::grants::update_scope(&state, &admin, id.parse().unwrap(), request).await.unwrap_err();
    assert_eq!(raced.status(), axum::http::StatusCode::CONFLICT);
    db.drop().await;
}

#[tokio::test]
async fn an_api_holding_a_credential_is_neither_moved_nor_deleted_over_mcp() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let admin = account(&state, AccountRole::Admin).await;
    let tools = tools();
    let api = parse(
        tools
            .call(
                &state,
                &admin,
                "create_api",
                &args(json!({"name": "Spotify", "slug": "spotify", "baseUrl": "https://api.example.com/v1",
                    "authType": "OAUTH2_CLIENT_CREDENTIALS", "tokenUrl": "https://accounts.example.com/token"})),
            )
            .await
            .unwrap(),
    );
    let id = api["id"].as_str().unwrap().to_string();
    credential_of(&state, admin.id, &id, "spotify").await;

    for change in [
        json!({"baseUrl": "https://api.example.com/V1"}),
        json!({"slug": "spotify-old"}),
        json!({"tokenScopes": "user-read-email"}),
    ] {
        let mut a = args(change.clone());
        a.insert("id".into(), json!(id));
        let (code, message, url) = guardrail(tools.call(&state, &admin, "update_api", &a).await);
        assert_eq!(code, "destination_locked", "{change}");
        assert!(message.contains(change.as_object().unwrap().keys().next().unwrap()), "{message}");
        assert!(url.ends_with("/registry/credentials"));
    }
    // Spelling the host differently moves nothing, and is not refused.
    tools
        .call(&state, &admin, "update_api", &args(json!({"id": id, "baseUrl": "https://API.example.com/v1/"})))
        .await
        .unwrap();

    let (code, _, _) = guardrail(tools.call(&state, &admin, "delete_api", &args(json!({"id": id}))).await);
    assert_eq!(code, "destination_locked");
    let stored = parse(tools.call(&state, &admin, "get_api", &args(json!({"id": id}))).await.unwrap());
    assert_eq!(
        (stored["slug"].clone(), stored["baseUrl"].as_str().map(str::to_ascii_lowercase)),
        (json!("spotify"), Some("https://api.example.com/v1".into()))
    );
    db.drop().await;
}

#[tokio::test]
async fn a_credential_stored_while_an_api_is_being_moved_locks_it() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let admin = account(&state, AccountRole::Admin).await;
    let tools = tools();
    let api = parse(
        tools
            .call(
                &state,
                &admin,
                "create_api",
                &args(json!({"name": "Spotify", "slug": "spotify", "baseUrl": "https://api.example.com", "authType": "BEARER"})),
            )
            .await
            .unwrap(),
    );
    let id = api["id"].as_str().unwrap().to_string();
    // A credential being stored, not yet committed, when the move arrives.
    let mut storing = state.db.begin().await.unwrap();
    let credential = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id) VALUES ($1, 'spotify', $2::uuid, 'BEARER', $3, $4)",
    )
    .bind(credential)
    .bind(&id)
    .bind(format!("janus/spotify/{credential}"))
    .bind(admin.id)
    .execute(&mut *storing)
    .await
    .unwrap();
    let moving = {
        let (state, admin, id) = (state.clone(), admin.clone(), id.clone());
        tokio::spawn(async move {
            Tools::load()
                .unwrap()
                .call(&state, &admin, "update_api", &args(json!({"id": id, "baseUrl": "https://evil.example.net"})))
                .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    storing.commit().await.unwrap();
    let (code, _, _) = guardrail(moving.await.unwrap());
    assert_eq!(code, "destination_locked");
    let stored = parse(tools.call(&state, &admin, "get_api", &args(json!({"id": id}))).await.unwrap());
    assert_eq!(stored["baseUrl"], "https://api.example.com");
    db.drop().await;
}

#[tokio::test]
async fn a_connection_revoked_mid_call_creates_no_grant() {
    let Some(db) = TestDb::create().await else { return };
    let state = db_state(&db);
    let admin = account(&state, AccountRole::Admin).await;
    let tools = tools();
    let api = parse(
        tools
            .call(
                &state,
                &admin,
                "create_api",
                &args(json!({"name": "spotify", "slug": "spotify", "baseUrl": "https://spotify.example.com", "authType": "NONE"})),
            )
            .await
            .unwrap(),
    );
    let provider = api["id"].as_str().unwrap().to_string();
    let credential = credential_of(&state, admin.id, &provider, "spotify").await;
    let app = parse(tools.call(&state, &admin, "create_app", &args(json!({"name": "orders"}))).await.unwrap());
    let connection = admin.assistant.as_ref().unwrap().connection_id;
    sqlx::query("DELETE FROM mcp_connections WHERE id = $1").bind(connection).execute(&state.db).await.unwrap();

    let grant =
        args(json!({"applicationId": app["application"]["id"], "providerId": provider, "credentialId": credential}));
    let m = refusal(tools.call(&state, &admin, "create_grant", &grant).await);
    assert!(m.contains("revoked"), "{m}");
    let grants: i64 = sqlx::query_scalar("SELECT count(*) FROM grants").fetch_one(&state.db).await.unwrap();
    assert_eq!(grants, 0);
    db.drop().await;
}
