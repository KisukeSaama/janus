//! GraphQL over WebSocket (`GraphQlSocketHandshake.java`, `GraphQlSocketHandler.java`,
//! `GraphQlSocket.java`): the handshake is admitted like any gateway call, then every `subscribe`
//! (or legacy `start`) is read and admitted before it is relayed, and every frame back is scrubbed.

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::FromRequestParts;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, request::Parts};
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use janus_core::audit::{AuditOutcome, GatewayEvent};
use janus_core::auth::applications::GatewayPrincipal;
use janus_core::context;
use janus_core::error::ErrorCode;
use janus_core::state::AppState;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};
use tokio_util::sync::CancellationToken;
use url::Host;

use crate::failure::{Failure, Transport};
use crate::graphql::{self, GraphQlCall, Inspection};
use crate::headers::{self as policy, IDENTITY_HEADER};
use crate::outbound::GuardedResolver;
use crate::path::GatewayPath;
use crate::redact;
use crate::response_cache::CacheStatus;
use crate::streams::{Admission, MAX_LINE_BYTES, Registration};
use crate::traffic::{Exchange, Gateway, SocketTarget};

pub const TRANSPORT_WS: &str = "graphql-transport-ws";
pub const LEGACY_WS: &str = "graphql-ws";
pub const PROTOCOLS: [&str; 2] = [TRANSPORT_WS, LEGACY_WS];
const TRANSPORT_RELAYED: [&str; 3] = ["connection_init", "ping", "pong"];
const LEGACY_RELAYED: [&str; 2] = ["connection_init", "connection_terminate"];
const MAX_OPERATION_ID: usize = 128;
const NORMAL: (u16, &str) = (1000, "");
const BAD_MESSAGE: (u16, &str) = (4400, "Invalid message");
const REVOKED: (u16, &str) = (4403, "Access withdrawn");
const UNACCEPTABLE: (u16, &str) = (4406, "Subprotocol not acceptable");
const UPSTREAM_FAILED: (u16, &str) = (1011, "Upstream connection failed");
const TRY_LATER: (u16, &str) = (1013, "Try again later");
const UNSUPPORTED_DATA: (u16, &str) = (1003, "Binary messages are not accepted");

fn truncate(reason: &str) -> String {
    reason.chars().take(120).collect()
}

/// A close status an upstream sent, if it may be sent on; anything else becomes 1011.
pub fn relayable(code: u16, reason: &str) -> (u16, String) {
    let sendable = (1000..=1003).contains(&code) || (1007..=1014).contains(&code) || (3000..=4999).contains(&code);
    if sendable { (code, truncate(reason)) } else { (UPSTREAM_FAILED.0, UPSTREAM_FAILED.1.to_string()) }
}

/// The protocol the handshake accepts: the first the client offers that Janus speaks.
fn negotiated(headers: &HeaderMap) -> Option<&'static str> {
    headers
        .get_all(axum::http::header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .find_map(|offered| PROTOCOLS.into_iter().find(|p| *p == offered))
}

struct Audit {
    state: AppState,
    gateway: Arc<Gateway>,
    principal: GatewayPrincipal,
    correlation_id: String,
}

impl Audit {
    #[allow(clippy::too_many_arguments)]
    async fn record(
        &self,
        outcome: AuditOutcome,
        provider: Option<(&uuid::Uuid, &str)>,
        path: Option<&str>,
        status: u16,
        detail: String,
        method: &str,
        call: Option<&GraphQlCall>,
    ) {
        let described = match call {
            None => detail,
            Some(call) => format!("{}, {detail}", call.describe()),
        };
        self.state
            .audit
            .record_gateway(GatewayEvent {
                application_id: Some(self.principal.application_id),
                owner_id: Some(self.principal.owner_id),
                outcome,
                provider_id: provider.map(|(id, _)| *id),
                method: Some(method.to_string()),
                path: path.map(str::to_string),
                status: Some(i32::from(status)),
                detail: Some(described),
                duration: None,
                correlation_id: self.correlation_id.clone(),
            })
            .await;
        if method == "WS" {
            self.gateway.metrics.record(
                provider.map(|(_, slug)| slug),
                outcome,
                Some(CacheStatus::Bypass),
                status,
                Duration::ZERO,
                call.map(GraphQlCall::governing_type),
            );
        }
    }
}

/// Admits the handshake, then hands the connection to the relay.
pub async fn handshake(
    state: AppState,
    gateway: Arc<Gateway>,
    principal: GatewayPrincipal,
    parts: &mut Parts,
) -> Response {
    let audit =
        Audit { state: state.clone(), gateway: gateway.clone(), principal, correlation_id: context::correlation_id() };
    let mut provider_seen = None;
    let mut decoded = None;
    let admitted = admit(&gateway, &audit, parts, &mut provider_seen, &mut decoded).await;
    let (exchange, registration, closed) = match admitted {
        Ok(admitted) => admitted,
        Err(failure) => {
            let detail = format!("websocket refused, {}", failure.audit_detail());
            let provider = provider_seen.as_ref().map(|(id, slug): &(uuid::Uuid, String)| (id, slug.as_str()));
            audit
                .record(failure.outcome(), provider, decoded.as_deref(), failure.status().as_u16(), detail, "GET", None)
                .await;
            return failure.into_response_with(&HeaderMap::new());
        }
    };
    let upgrade = match WebSocketUpgrade::from_request_parts(parts, &state).await {
        Ok(upgrade) => upgrade,
        Err(rejection) => return rejection.into_response(),
    };
    let protocol = negotiated(&parts.headers);
    let limit = usize::try_from(gateway.settings.max_request_bytes).unwrap_or(usize::MAX).clamp(1, MAX_LINE_BYTES);
    upgrade.protocols(PROTOCOLS).max_message_size(limit).max_frame_size(limit).on_upgrade(move |client| async move {
        let relay = Relay { audit, exchange, protocol, operations: HashSet::new(), secrets: Vec::new() };
        relay.run(client, closed, registration).await;
    })
}

async fn admit(
    gateway: &Gateway,
    audit: &Audit,
    parts: &Parts,
    provider_seen: &mut Option<(uuid::Uuid, String)>,
    decoded: &mut Option<String>,
) -> Result<(Exchange, Registration, CancellationToken), Failure> {
    let path = parts.uri.path();
    let Some(slug) = crate::proxy::slug_of(path) else {
        return Err(Failure::denied(StatusCode::BAD_REQUEST, ErrorCode::PathInvalid, "Unsafe gateway path"));
    };
    let route = GatewayPath::parse(path, slug, parts.uri.query())?;
    *decoded = Some(route.decoded_path.clone());
    let provider = gateway.provider(slug).await?;
    *provider_seen = Some((provider.id, provider.slug.clone()));
    let grant = gateway.grant(audit.principal.application_id, &provider).await?;
    let scope = &grant.scope;
    if !graphql::endpoint_matches(provider.graphql_path.as_deref(), &route.decoded_path) {
        return Err(Failure::denied(
            StatusCode::BAD_REQUEST,
            ErrorCode::BadRequest,
            "A WebSocket is relayed to this API's GraphQL endpoint and nowhere else",
        ));
    }
    if !scope.narrows_graphql() {
        Gateway::check_method(scope, &axum::http::Method::GET)?;
    }
    Gateway::check_path(scope, &route)?;
    gateway.check_destination(&provider)?;
    let pinned = Gateway::pinned(scope, policy::first(&parts.headers, IDENTITY_HEADER))?;
    let closed = CancellationToken::new();
    let closing = closed.clone();
    let registration = gateway.streams.open(
        Admission {
            application_id: audit.principal.application_id,
            owner_id: audit.principal.owner_id,
            grant_id: grant.id,
            credential_id: grant.credential.id,
            provider_id: provider.id,
        },
        move || closing.cancel(),
    )?;
    let exchange = Exchange {
        provider,
        grant: grant.clone(),
        application_id: audit.principal.application_id,
        method: axum::http::Method::GET,
        route,
        headers: policy::forwarded(&parts.headers),
        body: bytes::Bytes::new(),
        correlation_id: audit.correlation_id.clone(),
        pinned,
        graphql: None,
    };
    Ok((exchange, registration, closed))
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

type Upstream = WebSocketStream<Box<dyn Io>>;

// The provider reqwest's rustls build uses too; this crate does not pull aws-lc-rs in.
#[allow(deprecated)]
fn tls() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            let config =
                rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                    .with_safe_default_protocol_versions()
                    .expect("TLS versions")
                    .with_root_certificates(roots)
                    .with_no_client_auth();
            Arc::new(config)
        })
        .clone()
}

/// Opens the upstream half, refusing an address the gateway may not reach exactly as HTTP does.
async fn connect(gateway: &Gateway, target: &SocketTarget, protocol: &str, private: bool) -> Result<Upstream, Failure> {
    let url = &target.url;
    let port = url.port_or_known_default().unwrap_or(80);
    let guard = GuardedResolver { private_destination: private, allow_private: gateway.outbound.allow_private };
    let addresses: Vec<SocketAddr> = match url.host() {
        Some(Host::Ipv4(v4)) => vec![SocketAddr::new(IpAddr::V4(v4), port)],
        Some(Host::Ipv6(v6)) => vec![SocketAddr::new(IpAddr::V6(v6), port)],
        Some(Host::Domain(name)) => tokio::net::lookup_host((name, port))
            .await
            .map_err(|_| Failure::Transport(Transport::Unresolved))?
            .collect(),
        None => return Err(Failure::Transport(Transport::Unresolved)),
    };
    if addresses.is_empty() {
        return Err(Failure::Transport(Transport::Unresolved));
    }
    if addresses.iter().any(|a| guard.disallowed(a.ip())) {
        return Err(Failure::Blocked);
    }
    let connect_timeout = gateway.outbound.connect_timeout;
    let tcp = match tokio::time::timeout(connect_timeout, TcpStream::connect(&addresses[..])).await {
        Err(_) => return Err(Failure::Transport(Transport::Timeout)),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
            return Err(Failure::Transport(Transport::Refused));
        }
        Ok(Err(_)) => return Err(Failure::Transport(Transport::Other)),
        Ok(Ok(tcp)) => tcp,
    };
    let io: Box<dyn Io> = if url.scheme() == "wss" {
        let host = url.host_str().unwrap_or_default().trim_start_matches('[').trim_end_matches(']').to_string();
        let name = rustls::pki_types::ServerName::try_from(host).map_err(|_| Failure::Transport(Transport::Tls))?;
        let stream = tokio_rustls::TlsConnector::from(tls())
            .connect(name, tcp)
            .await
            .map_err(|_| Failure::Transport(Transport::Tls))?;
        Box::new(stream)
    } else {
        Box::new(tcp)
    };
    let mut request = url.as_str().into_client_request().map_err(Failure::internal)?;
    for (name, value) in &target.headers {
        if let (Ok(name), Ok(value)) = (
            tungstenite::http::HeaderName::from_bytes(name.as_str().as_bytes()),
            tungstenite::http::HeaderValue::from_bytes(value.as_bytes()),
        ) {
            request.headers_mut().append(name, value);
        }
    }
    request.headers_mut().insert(
        "sec-websocket-protocol",
        tungstenite::http::HeaderValue::from_str(protocol).map_err(Failure::internal)?,
    );
    let handshake = tokio_tungstenite::client_async(request, io);
    match tokio::time::timeout(gateway.outbound.response_timeout, handshake).await {
        Err(_) => Err(Failure::Transport(Transport::Timeout)),
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "Upstream WebSocket handshake failed");
            Err(Failure::Transport(Transport::Other))
        }
        Ok(Ok((stream, _))) => Ok(stream),
    }
}

/// What the client asked for, decided.
enum Step {
    Continue,
    Close((u16, String)),
}

fn close(status: (u16, &str)) -> Step {
    Step::Close((status.0, status.1.to_string()))
}

struct Relay {
    audit: Audit,
    exchange: Exchange,
    protocol: Option<&'static str>,
    operations: HashSet<String>,
    secrets: Vec<String>,
}

type ClientSink = futures::stream::SplitSink<WebSocket, Message>;
type UpstreamSink = futures::stream::SplitSink<Upstream, tungstenite::Message>;

impl Relay {
    fn transport(&self) -> bool {
        self.protocol == Some(TRANSPORT_WS)
    }

    async fn record(&self, outcome: AuditOutcome, status: u16, detail: String, call: Option<&GraphQlCall>) {
        let provider = &self.exchange.provider;
        self.audit
            .record(
                outcome,
                Some((&provider.id, provider.slug.as_str())),
                Some(&self.exchange.route.decoded_path),
                status,
                detail,
                "WS",
                call,
            )
            .await;
    }

    async fn run(mut self, mut client: WebSocket, closed: CancellationToken, registration: Registration) {
        let _registration = registration;
        let Some(protocol) = self.protocol else {
            let _ = client.send(close_message(UNACCEPTABLE.0, UNACCEPTABLE.1)).await;
            return;
        };
        let gateway = self.audit.gateway.clone();
        let target = match gateway.open_socket(&self.exchange).await {
            Ok(target) => target,
            Err(failure) => {
                let status = match &failure {
                    Failure::Throttled { detail, .. } => {
                        self.record(AuditOutcome::Throttled, 429, format!("websocket refused, {detail}"), None).await;
                        (TRY_LATER.0, TRY_LATER.1.to_string())
                    }
                    Failure::Denied { status, detail, .. } => {
                        self.record(
                            AuditOutcome::Denied,
                            status.as_u16(),
                            format!("websocket refused, {detail}"),
                            None,
                        )
                        .await;
                        (4400, truncate(detail))
                    }
                    other => {
                        tracing::warn!(correlation_id = %self.exchange.correlation_id, "Could not prepare an upstream WebSocket");
                        self.record(AuditOutcome::Error, other.status().as_u16(), other.audit_detail(), None).await;
                        (UPSTREAM_FAILED.0, UPSTREAM_FAILED.1.to_string())
                    }
                };
                let _ = client.send(close_message(status.0, &status.1)).await;
                return;
            }
        };
        self.record(AuditOutcome::Success, 101, format!("websocket opened, {protocol}"), None).await;
        self.secrets = target.secrets.clone();
        let upstream = match connect(&gateway, &target, protocol, self.exchange.provider.allow_private_destination)
            .await
        {
            Ok(upstream) => upstream,
            Err(failure) => {
                tracing::warn!(correlation_id = %self.exchange.correlation_id, ?failure, "Upstream WebSocket ended with a failure");
                let _ = client.send(close_message(UPSTREAM_FAILED.0, UPSTREAM_FAILED.1)).await;
                return;
            }
        };
        let (mut to_client, mut from_client) = client.split();
        let (mut to_upstream, mut from_upstream) = upstream.split();
        let idle = gateway.settings.stream_idle_timeout;
        let idle = if idle.is_zero() { Duration::from_secs(365 * 24 * 3600) } else { idle };
        let lifetime = gateway.settings.max_stream;
        let ends = async move {
            if lifetime.is_zero() { std::future::pending::<()>().await } else { tokio::time::sleep(lifetime).await }
        };
        tokio::pin!(ends);
        let mut client_gone = false;
        let status: (u16, String) = loop {
            tokio::select! {
                _ = closed.cancelled() => break (REVOKED.0, REVOKED.1.to_string()),
                _ = &mut ends => break (NORMAL.0, NORMAL.1.to_string()),
                message = from_client.next() => match message {
                    None | Some(Err(_)) => { client_gone = true; break (NORMAL.0, String::new()) }
                    Some(Ok(Message::Close(_))) => { client_gone = true; break (NORMAL.0, String::new()) }
                    Some(Ok(Message::Text(text))) => {
                        match self.on_client(text.as_str(), &mut to_client, &mut to_upstream).await {
                            Step::Continue => {}
                            Step::Close(status) => break status,
                        }
                    }
                    Some(Ok(Message::Binary(_))) => break (UNSUPPORTED_DATA.0, UNSUPPORTED_DATA.1.to_string()),
                    Some(Ok(_)) => {}
                },
                message = tokio::time::timeout(idle, from_upstream.next()) => match message {
                    Err(_) | Ok(Some(Err(_))) => break (UPSTREAM_FAILED.0, UPSTREAM_FAILED.1.to_string()),
                    Ok(None) => break (NORMAL.0, String::new()),
                    Ok(Some(Ok(tungstenite::Message::Close(frame)))) => {
                        break match frame {
                            Some(frame) => relayable(u16::from(frame.code), frame.reason.as_str()),
                            None => (NORMAL.0, String::new()),
                        };
                    }
                    Ok(Some(Ok(tungstenite::Message::Text(text)))) => {
                        if let Step::Close(status) = self.on_upstream(text.as_str(), &mut to_client).await { break status }
                    }
                    Ok(Some(Ok(tungstenite::Message::Binary(bytes)))) => {
                        let text = String::from_utf8_lossy(&bytes).into_owned();
                        if let Step::Close(status) = self.on_upstream(&text, &mut to_client).await { break status }
                    }
                    Ok(Some(Ok(_))) => {}
                },
            }
        };
        let _ = to_upstream.send(tungstenite::Message::Close(None)).await;
        let _ = to_upstream.close().await;
        if !client_gone {
            let _ = to_client.send(close_message(status.0, &status.1)).await;
        }
    }

    async fn deliver(&self, to_client: &mut ClientSink, text: String) -> Step {
        match to_client.send(Message::Text(text.into())).await {
            Ok(()) => Step::Continue,
            // SESSION_NOT_RELIABLE.
            Err(_) => close((4500, "")),
        }
    }

    async fn forward(&self, to_upstream: &mut UpstreamSink, text: &str) -> Step {
        match to_upstream.send(tungstenite::Message::text(text.to_string())).await {
            Ok(()) => Step::Continue,
            Err(_) => close(UPSTREAM_FAILED),
        }
    }

    async fn on_client(&mut self, text: &str, to_client: &mut ClientSink, to_upstream: &mut UpstreamSink) -> Step {
        let Ok(node) = serde_json::from_str::<Value>(text) else { return close(BAD_MESSAGE) };
        let Some(kind) = node.as_object().and_then(|o| o.get("type")).and_then(Value::as_str) else {
            return close(BAD_MESSAGE);
        };
        let transport = self.transport();
        let (starts, stops) = if transport { ("subscribe", "complete") } else { ("start", "stop") };
        if kind == starts {
            return self.start(&node, text, transport, to_client, to_upstream).await;
        }
        if kind == stops {
            if let Some(id) = node.get("id").and_then(Value::as_str) {
                self.operations.remove(id);
            }
            return self.forward(to_upstream, text).await;
        }
        let relayed: &[&str] = if transport { &TRANSPORT_RELAYED } else { &LEGACY_RELAYED };
        if relayed.contains(&kind) { self.forward(to_upstream, text).await } else { close(BAD_MESSAGE) }
    }

    async fn start(
        &mut self,
        node: &Value,
        text: &str,
        transport: bool,
        to_client: &mut ClientSink,
        to_upstream: &mut UpstreamSink,
    ) -> Step {
        let Some(id) = node
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.chars().count() <= MAX_OPERATION_ID)
        else {
            return close(BAD_MESSAGE);
        };
        if self.operations.contains(id) {
            return Step::Close((4409, truncate(&format!("Subscriber for {id} already exists"))));
        }
        let gateway = self.audit.gateway.clone();
        let max = gateway.settings.max_operations_per_socket;
        if self.operations.len() >= max as usize {
            let detail = format!("This socket already carries {max} operations");
            let step = self.refuse(id, transport, ErrorCode::StreamLimit.wire(), &detail, to_client).await;
            self.record(AuditOutcome::Throttled, 429, format!("websocket operation refused, {detail}"), None).await;
            return step;
        }
        let provider = self.exchange.provider.clone();
        let scope = self.exchange.grant.scope.clone();
        let payload = node.get("payload").cloned().unwrap_or(Value::Null);
        let inspection = gateway.inspector.inspect_payload(&provider, &payload, graphql::enforcing(&provider, &scope));
        let call = match inspection {
            Ok(Inspection::UnknownPersistedQuery { .. }) => {
                let frame = self.error(id, transport, "PersistedQueryNotFound", "PERSISTED_QUERY_NOT_FOUND");
                let step = self.deliver(to_client, frame).await;
                self.record(
                    AuditOutcome::Success,
                    200,
                    "graphql, persisted query unknown to Janus, document requested".into(),
                    None,
                )
                .await;
                return step;
            }
            Ok(Inspection::Read(call)) => call,
            Ok(Inspection::NotAnOperation) => GraphQlCall::unread(),
            Err(failure) => return self.refused(id, transport, failure, None, to_client).await,
        };
        if let Err(failure) = graphql::check_scope(&scope, &call) {
            return self.refused(id, transport, failure, Some(&call), to_client).await;
        }
        if let Err(failure) = gateway.admit_operation(&self.exchange).await {
            return self.refused(id, transport, failure, Some(&call), to_client).await;
        }
        self.operations.insert(id.to_string());
        let step = self.forward(to_upstream, text).await;
        self.record(AuditOutcome::Success, 200, "websocket operation".into(), Some(&call)).await;
        step
    }

    async fn refused(
        &self,
        id: &str,
        transport: bool,
        failure: Failure,
        call: Option<&GraphQlCall>,
        to_client: &mut ClientSink,
    ) -> Step {
        match &failure {
            Failure::Denied { .. } | Failure::Throttled { .. } => {
                let detail = failure.detail();
                let step = self.refuse(id, transport, failure.code().wire(), &detail, to_client).await;
                let status = failure.status().as_u16();
                self.record(failure.outcome(), status, format!("websocket operation refused, {detail}"), call).await;
                step
            }
            other => {
                tracing::warn!(correlation_id = %self.exchange.correlation_id, ?other, "A WebSocket operation could not be admitted");
                close(UPSTREAM_FAILED)
            }
        }
    }

    fn error(&self, id: &str, transport: bool, message: &str, code: &str) -> String {
        let error =
            json!({"message": message, "extensions": {"code": code, "correlationId": self.exchange.correlation_id}});
        let payload = if transport { json!([error]) } else { error };
        json!({"id": id, "type": "error", "payload": payload}).to_string()
    }

    async fn refuse(&self, id: &str, transport: bool, code: &str, detail: &str, to_client: &mut ClientSink) -> Step {
        let frame = self.error(id, transport, detail, code);
        self.deliver(to_client, frame).await
    }

    async fn on_upstream(&mut self, text: &str, to_client: &mut ClientSink) -> Step {
        if (text.contains("\"complete\"") || text.contains("\"error\""))
            && let Ok(node) = serde_json::from_str::<Value>(text)
            && let (Some(kind), Some(id)) =
                (node.get("type").and_then(Value::as_str), node.get("id").and_then(Value::as_str))
            && (kind == "complete" || kind == "error")
        {
            self.operations.remove(id);
        }
        let refs: Vec<&str> = self.secrets.iter().map(String::as_str).collect();
        let scrubbed = redact::scrub_text(text, &refs);
        self.deliver(to_client, scrubbed).await
    }
}

fn close_message(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame { code, reason: reason.to_string().into() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relays_only_close_codes_that_may_be_sent() {
        assert_eq!(relayable(1000, "bye"), (1000, "bye".into()));
        assert_eq!(relayable(4401, "Unauthorized"), (4401, "Unauthorized".into()));
        assert_eq!(relayable(1006, ""), (1011, "Upstream connection failed".into()));
        assert_eq!(relayable(1005, ""), (1011, "Upstream connection failed".into()));
        assert_eq!(relayable(1001, &"x".repeat(300)).1.len(), 120);
    }

    #[test]
    fn negotiates_the_first_protocol_offered_that_janus_speaks() {
        let mut headers = HeaderMap::new();
        headers.insert("sec-websocket-protocol", "janus.bearer.abc, graphql-ws, graphql-transport-ws".parse().unwrap());
        assert_eq!(negotiated(&headers), Some(LEGACY_WS));
        headers.insert("sec-websocket-protocol", "janus.bearer.abc".parse().unwrap());
        assert_eq!(negotiated(&headers), None);
    }
}
