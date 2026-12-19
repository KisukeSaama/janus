//! `UpstreamPingTest`: the reading a probe gives. A refusal reads as reached, and each transport
//! failure names the layer that gave way. Driven against throwaway local sockets rather than mocks.

use std::time::Duration;

use janus_providers::DestinationValidator;
use janus_providers::ping::{PingReason, UpstreamPing};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Local addresses are loopback, so these probes need the development override.
fn permissive(timeout: Duration) -> UpstreamPing {
    UpstreamPing::new(DestinationValidator::new(true, false), Duration::from_secs(2), timeout).unwrap()
}

fn strict() -> UpstreamPing {
    UpstreamPing::new(DestinationValidator::new(false, false), Duration::from_secs(2), Duration::from_secs(5)).unwrap()
}

/// A server that answers every connection with `reply`.
async fn answering(reply: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    port
}

/// The question is whether anybody is listening, and a 401 is somebody listening.
#[tokio::test]
async fn a_refusal_still_counts_as_reached() {
    let port = answering("HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
    let result = permissive(Duration::from_secs(5)).reach(&format!("http://127.0.0.1:{port}"), false).await;
    assert!(result.reachable, "{result:?}");
    assert_eq!(result.status, 401);
    assert_eq!(result.reason, PingReason::Answered);
}

/// Redirects are an answer, never followed.
#[tokio::test]
async fn a_redirect_is_an_answer_and_is_not_followed() {
    let port = answering("HTTP/1.1 302 Found\r\nlocation: http://169.254.169.254/\r\ncontent-length: 0\r\n\r\n").await;
    let result = permissive(Duration::from_secs(5)).reach(&format!("http://127.0.0.1:{port}"), false).await;
    assert_eq!((result.reachable, result.status), (true, 302));
}

#[tokio::test]
async fn names_a_host_that_does_not_resolve() {
    let result = strict().reach("https://api.janus-ping-test.invalid", false).await;
    assert!(!result.reachable);
    assert_eq!(result.status, 0);
    assert_eq!(result.reason, PingReason::Unresolved);
}

#[tokio::test]
async fn names_a_certificate_that_could_not_be_accepted() {
    // Plain HTTP where a TLS handshake was expected: rustls gives up on what comes back.
    let port = answering("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
    let result = permissive(Duration::from_secs(5)).reach(&format!("https://127.0.0.1:{port}"), false).await;
    assert_eq!(result.reason, PingReason::TlsFailed, "{result:?}");
}

/// The probe obeys the gateway's address rules, and says so rather than reading as "down".
#[tokio::test]
async fn names_a_destination_the_gateway_is_not_allowed_to_reach() {
    assert_eq!(strict().reach("https://127.0.0.1:9", false).await.reason, PingReason::Blocked);
    assert_eq!(strict().reach("https://localhost:9", false).await.reason, PingReason::Blocked);
    // A local-network destination still never reaches loopback.
    let lan = UpstreamPing::new(DestinationValidator::new(false, true), Duration::from_secs(2), Duration::from_secs(5))
        .unwrap();
    assert_eq!(lan.reach("http://localhost:9", true).await.reason, PingReason::Blocked);
}

/// Silence is an answer, once the probe's own deadline has passed.
#[tokio::test]
async fn gives_up_on_its_own_deadline_rather_than_the_gateways_one() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let held = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            open.push(socket);
        }
    });
    let result = permissive(Duration::from_millis(200)).reach(&format!("http://127.0.0.1:{port}"), false).await;
    assert!(!result.reachable);
    assert_eq!(result.reason, PingReason::TimedOut);
    assert!(result.millis < 5000);
    held.abort();
}

/// Anything else is reported as what it is rather than guessed at.
#[tokio::test]
async fn falls_back_to_unreachable_for_anything_else() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let result = permissive(Duration::from_secs(5)).reach(&format!("http://127.0.0.1:{port}"), false).await;
    assert_eq!(result.reason, PingReason::Unreachable);
    // A stored destination that no longer has the shape the rules require goes nowhere either.
    assert_eq!(strict().reach("http://api.example.com", false).await.reason, PingReason::Unreachable);
}
