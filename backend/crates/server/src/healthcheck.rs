//! `janus healthcheck`: the container's health probe. The runtime image has no shell, curl or
//! wget, so the binary checks itself: one `GET /actuator/health` on the local listener, healthy on
//! 200 only. That endpoint also checks the database, which is what "healthy" should mean to
//! `depends_on: condition: service_healthy`.
//!
//! It reads `SERVER_PORT` and `SERVER_ADDRESS` only, never the full configuration: the probe must
//! not fail because a secret it has no use for is unreadable.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(4);

/// Runs the probe and prints why it failed, if it did.
pub fn run() -> ExitCode {
    match probe(target()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("unhealthy: {reason}");
            ExitCode::FAILURE
        }
    }
}

/// The address the server listens on, with a wildcard bind replaced by loopback.
fn target() -> SocketAddr {
    let port = std::env::var("SERVER_PORT").ok().and_then(|p| p.trim().parse().ok()).unwrap_or(8080);
    let address = match std::env::var("SERVER_ADDRESS").ok().and_then(|a| a.trim().parse::<IpAddr>().ok()) {
        Some(IpAddr::V4(a)) if a.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        Some(IpAddr::V6(a)) if a.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        Some(a) => a,
        None => IpAddr::V4(Ipv4Addr::LOCALHOST),
    };
    SocketAddr::new(address, port)
}

fn probe(addr: SocketAddr) -> Result<(), String> {
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(|e| format!("connecting to {addr}: {e}"))?;
    stream.set_read_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
    stream
        .write_all(b"GET /actuator/health HTTP/1.1\r\nHost: localhost\r\nAccept: */*\r\nConnection: close\r\n\r\n")
        .map_err(|e| format!("sending the request: {e}"))?;
    let mut head = [0u8; 64];
    let mut read = 0;
    while read < head.len() {
        match stream.read(&mut head[read..]) {
            Ok(0) => break,
            Ok(n) => {
                read += n;
                if head[..read].contains(&b'\n') {
                    break;
                }
            }
            Err(e) => return Err(format!("reading the response: {e}")),
        }
    }
    match status(&head[..read]) {
        Some(200) => Ok(()),
        Some(code) => Err(format!("/actuator/health answered {code}")),
        None => Err("/actuator/health did not answer HTTP".into()),
    }
}

/// The status code of an HTTP/1.x status line.
fn status(head: &[u8]) -> Option<u16> {
    let line = std::str::from_utf8(head.split(|b| *b == b'\n').next()?).ok()?;
    let mut parts = line.split_ascii_whitespace();
    parts.next().filter(|v| v.starts_with("HTTP/1."))?;
    parts.next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::status;

    #[test]
    fn reads_the_status_line() {
        assert_eq!(status(b"HTTP/1.1 200 OK\r\ncontent-type: x"), Some(200));
        assert_eq!(status(b"HTTP/1.1 503 Service Unavailable\r\n"), Some(503));
        assert_eq!(status(b"SSH-2.0-OpenSSH\r\n"), None);
        assert_eq!(status(b""), None);
    }
}
