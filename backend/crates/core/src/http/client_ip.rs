//! Who the client is, decided exactly as Tomcat's `RemoteIpValve` decided it
//! (`server.forward-headers-strategy: native`, `server.tomcat.remoteip.*`).
//!
//! Only when the connecting peer is a trusted proxy (`JANUS_TRUSTED_PROXIES`) is
//! `X-Forwarded-For` read at all; it is then walked from the right, skipping trusted hops, and the
//! first address that is not one is the client. A caller therefore cannot choose its own identity
//! by sending the header. `X-Forwarded-Proto` from a trusted peer decides whether the request
//! counts as secure (`https`, or a list of only `https`).
//!
//! Handlers take [`ClientIp`] (the address throttles and rate limits are keyed on, what
//! `request.getRemoteAddr()` returned) and [`RequestSecure`].

use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;

use crate::config::TrustedProxies;
use crate::state::AppState;

/// The client address (text, as Tomcat kept it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIp(pub String);

/// Whether the request reached the edge over HTTPS (`request.isSecure()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RequestSecure(pub bool);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub client: String,
    /// `Some` when a trusted peer stated the protocol.
    pub secure: Option<bool>,
}

/// The valve's algorithm, on its own so it can be tested.
pub fn resolve(peer: IpAddr, headers: &HeaderMap, trusted: &TrustedProxies) -> Resolved {
    let peer_text = peer.to_canonical().to_string();
    if !trusted.contains(&peer_text) {
        return Resolved { client: peer_text, secure: None };
    }
    let entries: Vec<String> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|e| e.trim().to_string())
        .filter(|e| !e.is_empty())
        .collect();
    let mut client = None;
    for entry in entries.iter().rev() {
        client = Some(entry.clone());
        if !trusted.contains(entry) {
            break;
        }
    }
    let secure = headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).map(|value| {
        if !value.contains(',') {
            value.trim().eq_ignore_ascii_case("https")
        } else {
            let parts: Vec<&str> = value.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
            !parts.is_empty() && parts.iter().all(|p| p.eq_ignore_ascii_case("https"))
        }
    });
    Resolved { client: client.unwrap_or(peer_text), secure }
}

/// Puts [`ClientIp`] and [`RequestSecure`] in the request extensions. Without connection info
/// (tests driving the router directly) the peer is 127.0.0.1.
pub async fn resolve_client(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let resolved = resolve(peer, req.headers(), &state.config.trusted_proxies);
    req.extensions_mut().insert(ClientIp(resolved.client));
    req.extensions_mut().insert(RequestSecure(resolved.secure.unwrap_or(false)));
    next.run(req).await
}

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(client_ip(parts))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for RequestSecure {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(parts.extensions.get::<RequestSecure>().copied().unwrap_or_default())
    }
}

/// The resolved client of a request (127.0.0.1 outside the layer).
pub fn client_ip(parts: &Parts) -> ClientIp {
    parts.extensions.get::<ClientIp>().cloned().unwrap_or_else(|| ClientIp("127.0.0.1".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_TRUSTED_PROXIES;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        h
    }

    fn trusted() -> TrustedProxies {
        TrustedProxies::parse(DEFAULT_TRUSTED_PROXIES).unwrap()
    }

    #[test]
    fn an_untrusted_peer_is_the_client_whatever_it_says() {
        let r = resolve(
            "203.0.113.7".parse().unwrap(),
            &headers(&[("x-forwarded-for", "1.1.1.1"), ("x-forwarded-proto", "https")]),
            &trusted(),
        );
        assert_eq!(r, Resolved { client: "203.0.113.7".into(), secure: None });
    }

    #[test]
    fn walks_right_to_left_past_trusted_hops() {
        // A caller prepends its own value; nginx appends the real peer; Traefik appends nginx.
        let r = resolve(
            "172.18.0.3".parse().unwrap(),
            &headers(&[("x-forwarded-for", "6.6.6.6, 198.51.100.4, 10.0.0.2"), ("x-forwarded-proto", "https")]),
            &trusted(),
        );
        assert_eq!(r, Resolved { client: "198.51.100.4".into(), secure: Some(true) });
    }

    #[test]
    fn several_header_lines_are_one_list() {
        let r = resolve(
            "127.0.0.1".parse().unwrap(),
            &headers(&[("x-forwarded-for", "6.6.6.6"), ("x-forwarded-for", "198.51.100.4")]),
            &trusted(),
        );
        assert_eq!(r.client, "198.51.100.4");
    }

    #[test]
    fn only_trusted_hops_leave_the_leftmost() {
        let r = resolve("10.0.0.9".parse().unwrap(), &headers(&[("x-forwarded-for", "192.168.1.5, 10.0.0.2")]), &trusted());
        assert_eq!(r.client, "192.168.1.5");
    }

    #[test]
    fn no_header_keeps_the_peer_and_carrier_nat_is_not_trusted() {
        let r = resolve("10.0.0.9".parse().unwrap(), &HeaderMap::new(), &trusted());
        assert_eq!(r, Resolved { client: "10.0.0.9".into(), secure: None });
        let r = resolve("100.64.0.1".parse().unwrap(), &headers(&[("x-forwarded-for", "1.2.3.4")]), &trusted());
        assert_eq!(r.client, "100.64.0.1");
    }

    #[test]
    fn protocol_lists_must_be_all_https() {
        let peer: IpAddr = "127.0.0.1".parse().unwrap();
        let p = |v| resolve(peer, &headers(&[("x-forwarded-proto", v)]), &trusted()).secure;
        assert_eq!(p("HTTPS"), Some(true));
        assert_eq!(p("http"), Some(false));
        assert_eq!(p("https, https"), Some(true));
        assert_eq!(p("https, http"), Some(false));
    }

    #[test]
    fn ipv4_mapped_peers_are_read_as_ipv4() {
        let r = resolve("::ffff:10.0.0.1".parse().unwrap(), &headers(&[("x-forwarded-for", "8.8.8.8")]), &trusted());
        assert_eq!(r.client, "8.8.8.8");
    }
}
