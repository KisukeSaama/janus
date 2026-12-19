//! `DestinationValidator` and `UpstreamPing`: which addresses a catalogue entry may name, and
//! whether one is answering right now.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use janus_core::config::GatewayConfig;
use serde::Serialize;

use super::ToolFailure;
use super::args::refuse;

/// `DestinationValidator`, from `janus.gateway.allow-private-destinations` and
/// `janus.gateway.private-destinations-enabled`.
#[derive(Debug, Clone, Copy)]
pub struct Destinations {
    allow_private: bool,
    offered: bool,
}

impl Destinations {
    pub fn new(gateway: &GatewayConfig) -> Self {
        Self {
            allow_private: gateway.allow_private_destinations,
            offered: gateway.private_destinations_enabled || gateway.allow_private_destinations,
        }
    }

    /// `isOfferingPrivateDestinations`.
    pub fn offering_private(&self) -> bool {
        self.offered
    }

    /// `validate(value)`.
    pub async fn validate(&self, value: &str) -> Result<String, ToolFailure> {
        self.validate_private(value, false).await
    }

    /// `validate(value, privateDestination)`: resolved unless private addresses are allowed.
    pub async fn validate_private(&self, value: &str, private_destination: bool) -> Result<String, ToolFailure> {
        self.check(value, private_destination, !self.allow_private).await
    }

    /// `validateShape(value, privateDestination)`: never resolved.
    pub async fn validate_shape(&self, value: &str, private_destination: bool) -> Result<String, ToolFailure> {
        self.check(value, private_destination, false).await
    }

    async fn check(&self, value: &str, private_destination: bool, resolve: bool) -> Result<String, ToolFailure> {
        if private_destination && !self.offered {
            return Err(refuse("This deployment does not allow destinations on a local network"));
        }
        let trimmed = java_trim(value);
        let uri = JavaUri::parse(trimmed).ok_or_else(|| refuse("Provider URL is not a valid absolute URL"))?;
        let Some(scheme) = uri.scheme.as_deref() else {
            return Err(refuse("Provider URL must be absolute"));
        };
        let https = scheme.eq_ignore_ascii_case("https");
        let http = scheme.eq_ignore_ascii_case("http");
        if !https && !((self.allow_private || private_destination) && http) {
            return Err(refuse("Provider URL must use HTTPS"));
        }
        if uri.host.is_none() || uri.user_info || uri.query || uri.fragment {
            return Err(refuse(
                "Provider URL must be an absolute host URL without credentials, query, or fragment",
            ));
        }
        if uri.path.contains("..") || uri.path.contains("//") {
            return Err(refuse("Provider URL path must not contain traversal segments"));
        }
        if resolve {
            let host = uri.host.clone().unwrap_or_default();
            let addresses = resolve_all(&host, 443)
                .await
                .ok_or_else(|| refuse("Provider host cannot be resolved"))?;
            if addresses.iter().any(|a| self.is_disallowed(*a, private_destination)) {
                return Err(refuse(if private_destination {
                    "Provider resolves to an address that is not on a local network"
                } else {
                    "Provider resolves to a private or local address"
                }));
            }
        }
        Ok(trimmed.to_string())
    }

    /// `isDisallowed(address, privateDestination)`.
    pub fn is_disallowed(&self, address: IpAddr, private_destination: bool) -> bool {
        if self.allow_private {
            return false;
        }
        match address {
            IpAddr::V4(v4) => disallowed_v4(v4.octets(), private_destination),
            IpAddr::V6(v6) => {
                // Java hands an IPv4-mapped address back as an Inet4Address.
                if let Some(v4) = v6.to_ipv4_mapped() {
                    return disallowed_v4(v4.octets(), private_destination);
                }
                let b = v6.octets();
                if v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() {
                    return true;
                }
                if b[0] == 0xfe && (b[1] & 0xc0) == 0x80 {
                    return true; // link-local
                }
                if b[0] == 0xfe && (b[1] & 0xc0) == 0xc0 {
                    return true; // site-local
                }
                if b[0] == 0xfc || b[0] == 0xfd {
                    return !private_destination;
                }
                if b[0] == 0x00 && b[1] == 0x64 && b[2] == 0xff && b[3] == 0x9b {
                    return disallowed_v4([b[12], b[13], b[14], b[15]], private_destination);
                }
                if b[0] == 0x20 && b[1] == 0x02 {
                    return disallowed_v4([b[2], b[3], b[4], b[5]], private_destination);
                }
                false
            }
        }
    }
}

fn disallowed_v4(b: [u8; 4], private_destination: bool) -> bool {
    let (first, second) = (b[0], b[1]);
    if first == 0 || first == 127 {
        return true;
    }
    if first == 169 && second == 254 {
        return true;
    }
    if first == 192 && second == 0 && b[2] == 0 {
        return true;
    }
    if first == 198 && (second == 18 || second == 19) {
        return true;
    }
    if first >= 224 {
        return true;
    }
    if first == 10
        || (first == 172 && (16..=31).contains(&second))
        || (first == 192 && second == 168)
        || (first == 100 && (64..=127).contains(&second))
    {
        return !private_destination;
    }
    false
}

/// `String.trim()`: every character up to U+0020 at either end.
fn java_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c <= ' ')
}

async fn resolve_all(host: &str, port: u16) -> Option<Vec<IpAddr>> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Some(vec![ip]);
    }
    let found: Vec<IpAddr> = tokio::net::lookup_host((bare, port)).await.ok()?.map(|a| a.ip()).collect();
    (!found.is_empty()).then_some(found)
}

/// The parts of `java.net.URI` the validator reads.
struct JavaUri {
    scheme: Option<String>,
    host: Option<String>,
    user_info: bool,
    query: bool,
    fragment: bool,
    /// Decoded, like `getPath()`.
    path: String,
}

impl JavaUri {
    /// `None` where `new URI(value)` throws.
    fn parse(value: &str) -> Option<Self> {
        if value.is_empty()
            || value.chars().any(|c| c.is_control() || c.is_whitespace() || "\"<>\\^`{|}".contains(c))
            || !percent_ok(value)
        {
            return None;
        }
        let (scheme, rest) = match value.find(':') {
            Some(i)
                if i > 0
                    && value[..i].starts_with(|c: char| c.is_ascii_alphabetic())
                    && value[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) =>
            {
                (Some(value[..i].to_string()), &value[i + 1..])
            }
            Some(0) => return None,
            _ => (None, value),
        };
        let (before_fragment, fragment) = match rest.find('#') {
            Some(i) => (&rest[..i], true),
            None => (rest, false),
        };
        let (hierarchy, query) = match before_fragment.find('?') {
            Some(i) => (&before_fragment[..i], true),
            None => (before_fragment, false),
        };
        let (authority, path) = match hierarchy.strip_prefix("//") {
            Some(after) => match after.find('/') {
                Some(i) => (Some(&after[..i]), &after[i..]),
                None => (Some(after), ""),
            },
            None => (None, hierarchy),
        };
        let mut user_info = false;
        let mut host = None;
        if let Some(authority) = authority {
            let host_port = match authority.rfind('@') {
                Some(i) => {
                    user_info = true;
                    &authority[i + 1..]
                }
                None => authority,
            };
            host = server_host(host_port);
        }
        Some(Self { scheme, host, user_info, query, fragment, path: decode(path) })
    }
}

/// The host of a server-based authority, or `None` where Java falls back to a registry authority
/// (and `getHost()` answers null).
fn server_host(host_port: &str) -> Option<String> {
    let (host, port) = if host_port.starts_with('[') {
        let end = host_port.find(']')?;
        let host = &host_port[..=end];
        host[1..end].parse::<Ipv6Addr>().ok()?;
        (host, &host_port[end + 1..])
    } else {
        match host_port.rfind(':') {
            Some(i) => (&host_port[..i], &host_port[i..]),
            None => (host_port, ""),
        }
    };
    if !port.is_empty() && !(port.starts_with(':') && port[1..].chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    if host.is_empty() {
        return None;
    }
    if !host.starts_with('[') && host.parse::<Ipv4Addr>().is_err() {
        // A hostname: labels of letters, digits and hyphens, not starting or ending with a hyphen.
        let labels: Vec<&str> = host.trim_end_matches('.').split('.').collect();
        let ok = labels.iter().all(|l| {
            !l.is_empty()
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        }) && labels.last().is_some_and(|l| l.starts_with(|c: char| c.is_ascii_alphabetic()));
        if !ok {
            return None;
        }
    }
    Some(host.to_string())
}

fn percent_ok(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if !(bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit) && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)) {
                return false;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    true
}

fn decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(byte) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/* ── UpstreamPing ────────────────────────────────────────────────────── */

/// `ProviderPing`.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderPing {
    pub reachable: bool,
    pub status: u16,
    pub millis: u64,
    pub reason: &'static str,
}

/// `UpstreamPing.reach`: a HEAD, nothing presented, nothing read back.
pub async fn reach(
    destinations: Destinations,
    gateway: &GatewayConfig,
    base_url: &str,
    private_destination: bool,
) -> ProviderPing {
    let started = Instant::now();
    let outcome = tokio::time::timeout(gateway.ping_timeout, probe(destinations, gateway, base_url, private_destination)).await;
    let millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match outcome {
        Ok(Ok(status)) => ProviderPing { reachable: true, status, millis, reason: "ANSWERED" },
        Ok(Err(reason)) => ProviderPing { reachable: false, status: 0, millis, reason },
        Err(_) => ProviderPing { reachable: false, status: 0, millis, reason: "TIMED_OUT" },
    }
}

async fn probe(
    destinations: Destinations,
    gateway: &GatewayConfig,
    base_url: &str,
    private_destination: bool,
) -> Result<u16, &'static str> {
    let target = destinations.validate_shape(base_url, private_destination).await.map_err(|_| "UNREACHABLE")?;
    let url = reqwest::Url::parse(&target).map_err(|_| "UNREACHABLE")?;
    let host = url.host_str().ok_or("UNREACHABLE")?.to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let addresses = resolve_all(&host, port).await.ok_or("UNRESOLVED")?;
    // The address about to be connected to is the one checked, as the gateway's client does after
    // resolution: a name that rebinds between registration and now is still refused.
    let address = addresses[0];
    if destinations.is_disallowed(address, private_destination) {
        return Err("BLOCKED");
    }
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(gateway.connect_timeout)
        .timeout(gateway.response_timeout.max(Duration::from_secs(1)));
    if host.parse::<IpAddr>().is_err() && !host.starts_with('[') {
        builder = builder.resolve(&host, SocketAddr::new(address, port));
    }
    let client = builder.build().map_err(|_| "UNREACHABLE")?;
    match client.head(url).send().await {
        Ok(response) => Ok(response.status().as_u16()),
        Err(err) => Err(if looks_like_tls(&err) { "TLS_FAILED" } else { "UNREACHABLE" }),
    }
}

fn looks_like_tls(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = current {
        let text = format!("{e} {e:?}").to_ascii_lowercase();
        if text.contains("certificate") || text.contains("tls") || text.contains("handshake") {
            return true;
        }
        current = e.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strict() -> Destinations {
        Destinations { allow_private: false, offered: false }
    }

    fn message(r: Result<String, ToolFailure>) -> String {
        match r {
            Err(ToolFailure::Message(m)) => m,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn shapes_are_checked_like_java() {
        let d = strict();
        assert_eq!(message(d.validate_shape("x", false).await), "Provider URL must be absolute");
        assert_eq!(message(d.validate_shape("http://api.example.com", false).await), "Provider URL must use HTTPS");
        assert_eq!(message(d.validate_shape("https://api.example.com/a b", false).await), "Provider URL is not a valid absolute URL");
        assert!(message(d.validate_shape("https://u:p@api.example.com", false).await).contains("without credentials"));
        assert!(message(d.validate_shape("https://api.example.com/?q", false).await).contains("query"));
        assert!(message(d.validate_shape("https://api.example.com/a/../b", false).await).contains("traversal"));
        assert!(message(d.validate_shape("https://api.example.com/v1", true).await).contains("local network"));
        assert_eq!(d.validate_shape("  https://api.example.com/v1/ ", false).await.unwrap(), "https://api.example.com/v1/");
    }

    #[tokio::test]
    async fn literal_private_addresses_are_refused_when_resolved() {
        let d = strict();
        assert_eq!(message(d.validate("https://127.0.0.1").await), "Provider resolves to a private or local address");
        assert_eq!(message(d.validate("https://10.0.0.1").await), "Provider resolves to a private or local address");
    }

    #[test]
    fn address_rules_follow_java() {
        let d = strict();
        assert!(d.is_disallowed("169.254.169.254".parse().unwrap(), true));
        assert!(d.is_disallowed("192.168.1.1".parse().unwrap(), false));
        assert!(!d.is_disallowed("192.168.1.1".parse().unwrap(), true));
        assert!(d.is_disallowed("::ffff:127.0.0.1".parse().unwrap(), false));
        assert!(d.is_disallowed("fd00::1".parse().unwrap(), false));
        assert!(!d.is_disallowed("2606:4700::1111".parse().unwrap(), false));
        assert!(!Destinations { allow_private: true, offered: true }.is_disallowed("127.0.0.1".parse().unwrap(), false));
    }
}
