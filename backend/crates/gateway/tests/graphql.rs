//! GraphQL through the gateway: over HTTP, as a stream, and over a WebSocket
//! (`GatewayGraphQlControllerTest`, `GatewayTrafficGraphQlTest`, `GraphQlStreamingTest`,
//! `GraphQlSocketHandlerTest`, `GraphQlSocketHandshakeTest`).

mod support;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as Frame, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, Method};
use axum::routing::get;
use futures::{SinkExt, StreamExt};
use janus_core::events::RegistryEvent;
use janus_gateway::graphql::OperationType;
use janus_gateway::model::{AuthType, GrantScope};
use serde_json::{Value, json};
use support::*;
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

fn graphql_fixture(janus: &Janus, url: &str, scope: GrantScope) -> Fixture {
    let mut fixture = janus.fixture("api", url, AuthType::Bearer);
    fixture.provider.graphql_path = Some("/graphql".into());
    fixture.grant.scope = scope;
    janus.register(&fixture);
    fixture
}

fn only(kinds: &[OperationType]) -> GrantScope {
    let mut scope = GrantScope::everything();
    scope.graphql_operations = kinds.iter().copied().collect::<BTreeSet<_>>();
    scope
}

fn post(path: &str, body: Value) -> axum::http::Request<Body> {
    request(Method::POST, path).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap()
}

#[tokio::test]
async fn relays_a_query_and_counts_the_errors_it_carried() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| {
        answer(
            200,
            &[("content-type", "application/json"), ("cache-control", "max-age=60")],
            r#"{"data":null,"errors":[{"message":"boom"}]}"#,
        )
    })
    .await;
    graphql_fixture(&janus, &up.url, GrantScope::everything());
    let reply = janus.call(post("/gateway/api/graphql", json!({"query": "{ invoices { id } }"}))).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("x-janus-graphql-errors"), Some("1"));
    // An answer carrying errors is not stored.
    let again = janus.call(post("/gateway/api/graphql", json!({"query": "{ invoices { id } }"}))).await;
    assert_eq!(again.cache(), Some("MISS"));
    assert_eq!(up.hits(), 2);
}

#[tokio::test]
async fn stores_a_query_by_its_document() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| {
        answer(200, &[("content-type", "application/json"), ("cache-control", "max-age=60")], r#"{"data":{}}"#)
    })
    .await;
    graphql_fixture(&janus, &up.url, GrantScope::everything());
    janus.call(post("/gateway/api/graphql", json!({"query": "{ invoices { id } }"}))).await;
    assert_eq!(
        janus.call(post("/gateway/api/graphql", json!({"query": "{ invoices { id } }"}))).await.cache(),
        Some("HIT")
    );
    assert_eq!(
        janus.call(post("/gateway/api/graphql", json!({"query": "{ customers { id } }"}))).await.cache(),
        Some("MISS")
    );
    let write = janus.call(post("/gateway/api/graphql", json!({"query": "mutation { pay { id } }"}))).await;
    assert_eq!(write.cache(), Some("BYPASS"));
}

#[tokio::test]
async fn refuses_an_operation_the_grant_does_not_admit() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| answer(200, &[], "{}")).await;
    graphql_fixture(&janus, &up.url, only(&[OperationType::Query]));
    let reply = janus.call(post("/gateway/api/graphql", json!({"query": "mutation { pay { id } }"}))).await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.code(), "graphql_operation_not_granted");
    assert_eq!(up.hits(), 0);
}

#[tokio::test]
async fn refuses_a_root_field_the_grant_does_not_name() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| answer(200, &[], "{}")).await;
    let mut scope = GrantScope::everything();
    scope.graphql_root_fields = ["invoices".to_string()].into_iter().collect();
    graphql_fixture(&janus, &up.url, scope);
    assert_eq!(janus.call(post("/gateway/api/graphql", json!({"query": "{ invoices { id } }"}))).await.status, 200);
    let reply = janus.call(post("/gateway/api/graphql", json!({"query": "{ users { id } }"}))).await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.code(), "graphql_field_not_granted");
}

#[tokio::test]
async fn refuses_a_document_it_cannot_read_where_reading_matters() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| answer(200, &[], "{}")).await;
    graphql_fixture(&janus, &up.url, only(&[OperationType::Query]));
    let reply = janus.call(post("/gateway/api/graphql", json!({"query": "{ invoices { "}))).await;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.code(), "graphql_invalid");
}

#[tokio::test]
async fn asks_for_the_document_behind_a_hash_it_has_never_seen() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| answer(200, &[], "{}")).await;
    graphql_fixture(&janus, &up.url, only(&[OperationType::Query]));
    let hash = "a".repeat(64);
    let body = json!({"extensions": {"persistedQuery": {"version": 1, "sha256Hash": hash}}});
    let reply = janus.call(post("/gateway/api/graphql", body)).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["errors"][0]["extensions"]["code"], "PERSISTED_QUERY_NOT_FOUND");
    assert_eq!(up.hits(), 0);
}

#[tokio::test]
async fn refuses_graphql_sent_around_the_declared_endpoint() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| answer(200, &[], "{}")).await;
    graphql_fixture(&janus, &up.url, only(&[OperationType::Query]));
    let reply = janus
        .call(
            request(Method::POST, "/gateway/api/v2/graphql")
                .header("content-type", "application/graphql")
                .body(Body::from("{ invoices { id } }"))
                .unwrap(),
        )
        .await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.code(), "graphql_outside_endpoint");
    assert_eq!(reply.json()["detail"], "This grant narrows GraphQL, which is only sent to /graphql");
}

// ---- subscriptions over HTTP ----

fn endless(first: String) -> axum::response::Response {
    let chunks = futures::stream::once(async move { Ok::<_, std::io::Error>(bytes::Bytes::from(first)) })
        .chain(futures::stream::pending());
    let mut response = axum::response::Response::new(Body::from_stream(chunks));
    response.headers_mut().insert("content-type", "text/event-stream".parse().unwrap());
    response
}

fn subscription() -> axum::http::Request<Body> {
    request(Method::POST, "/gateway/api/graphql")
        .header("content-type", "application/json")
        .header("accept", "text/event-stream")
        .body(Body::from(json!({"query": "subscription { paid { id } }"}).to_string()))
        .unwrap()
}

async fn next_chunk(body: &mut axum::body::BodyDataStream) -> String {
    let chunk = tokio::time::timeout(Duration::from_secs(5), body.next()).await.expect("a chunk in time");
    String::from_utf8(chunk.expect("not ended").unwrap().to_vec()).unwrap()
}

#[tokio::test]
async fn relays_a_subscription_line_by_line_and_scrubbed() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, seen| {
        let echoed = seen.header("authorization").unwrap_or_default();
        endless(format!("event: next\ndata: {{\"token\":\"{echoed}\"}}\n\n"))
    })
    .await;
    graphql_fixture(&janus, &up.url, GrantScope::everything());
    let response = tower::ServiceExt::oneshot(janus.app.clone(), subscription()).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    assert_eq!(response.headers()["x-janus-cache"], "BYPASS");
    let mut body = response.into_body().into_data_stream();
    assert_eq!(next_chunk(&mut body).await, "event: next\n");
    let data = next_chunk(&mut body).await;
    assert!(data.starts_with("data: ") && data.contains("[REDACTED]") && !data.contains(SECRET), "{data}");
}

#[tokio::test]
async fn holds_an_application_to_its_share_of_open_streams() {
    let janus = Janus::start(&[("JANUS_GRAPHQL_MAX_STREAMS_PER_APPLICATION", "1")]);
    let up = upstream(|_, _| endless("data: 1\n".into())).await;
    graphql_fixture(&janus, &up.url, GrantScope::everything());
    let held = tower::ServiceExt::oneshot(janus.app.clone(), subscription()).await.unwrap();
    assert_eq!(held.status(), 200);
    let refused = janus.call(subscription()).await;
    assert_eq!(refused.status, 429);
    assert_eq!(refused.code(), "stream_limit");
    drop(held);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(janus.gateway.streams.active(), 0);
}

#[tokio::test]
async fn withdrawing_the_grant_ends_the_streams_it_opened() {
    let janus = Janus::start(&[]);
    let up = upstream(|_, _| endless("data: 1\n".into())).await;
    let fixture = graphql_fixture(&janus, &up.url, GrantScope::everything());
    let response = tower::ServiceExt::oneshot(janus.app.clone(), subscription()).await.unwrap();
    let mut body = response.into_body().into_data_stream();
    assert_eq!(next_chunk(&mut body).await, "data: 1\n");
    janus.state.events.publish(RegistryEvent::GrantChanged {
        grant_id: fixture.grant.id,
        application_id: fixture.grant.application_id,
        provider_id: fixture.provider.id,
    });
    let end = tokio::time::timeout(Duration::from_secs(5), body.next()).await.expect("the stream ends");
    assert!(end.is_none());
}

// ---- over a WebSocket ----

#[derive(Default, Clone)]
struct Heard {
    handshake: Arc<Mutex<Option<HeaderMap>>>,
    frames: Arc<Mutex<Vec<String>>>,
}

async fn graphql_ws_upstream(heard: Heard) -> Upstream {
    let at_handshake = heard.clone();
    let socket = Router::new().route(
        "/graphql",
        get(move |headers: HeaderMap, upgrade: WebSocketUpgrade| {
            let heard = at_handshake.clone();
            async move {
                *heard.handshake.lock().unwrap() = Some(headers);
                upgrade.protocols(["graphql-transport-ws"]).on_upgrade(move |socket| speak(socket, heard))
            }
        }),
    );
    upstream_router(|_, _| answer(404, &[], ""), socket).await
}

async fn speak(mut socket: WebSocket, heard: Heard) {
    while let Some(Ok(Frame::Text(text))) = socket.recv().await {
        heard.frames.lock().unwrap().push(text.to_string());
        let message: Value = serde_json::from_str(&text).unwrap();
        match message["type"].as_str() {
            Some("connection_init") => {
                socket.send(Frame::Text(json!({"type": "connection_ack"}).to_string().into())).await.unwrap();
            }
            Some("subscribe") => {
                let id = message["id"].as_str().unwrap().to_string();
                let next = json!({"id": id, "type": "next", "payload": {"data": {"secret": SECRET}}});
                socket.send(Frame::Text(next.to_string().into())).await.unwrap();
                socket.send(Frame::Text(json!({"id": id, "type": "complete"}).to_string().into())).await.unwrap();
            }
            _ => {}
        }
    }
}

async fn serve(janus: &Janus) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = janus.app.clone();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    address
}

type Client = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

async fn open(address: SocketAddr, path: &str) -> Result<Client, tungstenite::Error> {
    let mut request = format!("ws://{address}{path}").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("sec-websocket-protocol", format!("graphql-transport-ws, janus.bearer.{TOKEN}").parse().unwrap());
    let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
    tokio_tungstenite::client_async(request, tcp).await.map(|(socket, _)| socket)
}

async fn send(client: &mut Client, message: Value) {
    client.send(tungstenite::Message::text(message.to_string())).await.unwrap();
}

async fn receive(client: &mut Client) -> tungstenite::Message {
    tokio::time::timeout(Duration::from_secs(5), client.next()).await.expect("a frame in time").expect("open").unwrap()
}

async fn receive_json(client: &mut Client) -> Value {
    match receive(client).await {
        tungstenite::Message::Text(text) => serde_json::from_str(&text).unwrap(),
        other => panic!("expected text, got {other:?}"),
    }
}

#[tokio::test]
async fn relays_a_subscription_over_a_websocket_and_scrubs_what_comes_back() {
    let janus = Janus::start(&[]);
    let heard = Heard::default();
    let up = graphql_ws_upstream(heard.clone()).await;
    graphql_fixture(&janus, &up.url, GrantScope::everything());
    let address = serve(&janus).await;
    let mut client = open(address, "/gateway/api/graphql").await.expect("handshake admitted");
    send(&mut client, json!({"type": "connection_init"})).await;
    assert_eq!(receive_json(&mut client).await["type"], "connection_ack");
    send(&mut client, json!({"id": "1", "type": "subscribe", "payload": {"query": "subscription { paid { id } }"}}))
        .await;
    let next = receive_json(&mut client).await;
    assert_eq!(next["type"], "next");
    assert_eq!(next["payload"]["data"]["secret"], "[REDACTED]");
    assert_eq!(receive_json(&mut client).await["type"], "complete");
    let handshake = heard.handshake.lock().unwrap().clone().unwrap();
    assert_eq!(handshake["authorization"], format!("Bearer {SECRET}"));
    assert_eq!(handshake["sec-websocket-protocol"], "graphql-transport-ws");
    assert!(handshake.get("x-correlation-id").is_some());
}

#[tokio::test]
async fn refuses_an_operation_on_the_socket_without_closing_it() {
    let janus = Janus::start(&[]);
    let heard = Heard::default();
    let up = graphql_ws_upstream(heard.clone()).await;
    graphql_fixture(&janus, &up.url, only(&[OperationType::Subscription]));
    let address = serve(&janus).await;
    let mut client = open(address, "/gateway/api/graphql").await.unwrap();
    send(&mut client, json!({"type": "connection_init"})).await;
    receive_json(&mut client).await;
    send(&mut client, json!({"id": "7", "type": "subscribe", "payload": {"query": "mutation { pay { id } }"}})).await;
    let error = receive_json(&mut client).await;
    assert_eq!(error["id"], "7");
    assert_eq!(error["type"], "error");
    assert_eq!(error["payload"][0]["extensions"]["code"], "graphql_operation_not_granted");
    assert!(heard.frames.lock().unwrap().iter().all(|f| !f.contains("mutation")));
    send(&mut client, json!({"id": "8", "type": "subscribe", "payload": {"query": "subscription { paid { id } }"}}))
        .await;
    assert_eq!(receive_json(&mut client).await["type"], "next");
}

#[tokio::test]
async fn closes_the_socket_on_a_message_it_cannot_read() {
    let janus = Janus::start(&[]);
    let up = graphql_ws_upstream(Heard::default()).await;
    graphql_fixture(&janus, &up.url, GrantScope::everything());
    let address = serve(&janus).await;
    let mut client = open(address, "/gateway/api/graphql").await.unwrap();
    client.send(tungstenite::Message::text("not json")).await.unwrap();
    match receive(&mut client).await {
        tungstenite::Message::Close(Some(frame)) => assert_eq!(u16::from(frame.code), 4400),
        other => panic!("expected a close, got {other:?}"),
    }
}

#[tokio::test]
async fn closes_the_socket_when_access_is_withdrawn() {
    let janus = Janus::start(&[]);
    let up = graphql_ws_upstream(Heard::default()).await;
    let fixture = graphql_fixture(&janus, &up.url, GrantScope::everything());
    let address = serve(&janus).await;
    let mut client = open(address, "/gateway/api/graphql").await.unwrap();
    send(&mut client, json!({"type": "connection_init"})).await;
    receive_json(&mut client).await;
    janus.state.events.publish(RegistryEvent::CredentialChanged {
        credential_id: fixture.credential.id,
        provider_id: Some(fixture.provider.id),
    });
    match receive(&mut client).await {
        tungstenite::Message::Close(Some(frame)) => assert_eq!(u16::from(frame.code), 4403),
        other => panic!("expected a close, got {other:?}"),
    }
}

#[tokio::test]
async fn relays_a_websocket_to_the_graphql_endpoint_and_nowhere_else() {
    let janus = Janus::start(&[]);
    let up = graphql_ws_upstream(Heard::default()).await;
    graphql_fixture(&janus, &up.url, GrantScope::everything());
    let address = serve(&janus).await;
    match open(address, "/gateway/api/elsewhere").await {
        Err(tungstenite::Error::Http(response)) => assert_eq!(response.status(), 400),
        other => panic!("expected a refused handshake, got {:?}", other.map(|_| ())),
    }
    match open(address, "/gateway/nowhere/graphql").await {
        Err(tungstenite::Error::Http(response)) => assert_eq!(response.status(), 404),
        other => panic!("expected a refused handshake, got {:?}", other.map(|_| ())),
    }
}
