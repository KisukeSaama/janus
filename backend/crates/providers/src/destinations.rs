//! Whether an outbound destination is acceptable (`DestinationValidator.java`).
//!
//! Two questions are answered here: whether a provider URL is well formed and reachable at
//! registration time ([`DestinationValidator::validate`]), and whether a concrete resolved address may
//! be connected to ([`is_disallowed_address`], the pure classification). The second is asked again
//! at connection time by whoever connects (the gateway's client, the ping's client), because a name
//! that resolved to a public address during validation can resolve to a loopback address later.
//!
//! Private addresses are refused by default. `JANUS_ALLOW_PRIVATE_DESTINATIONS` lifts that for the
//! whole deployment (development only); a provider's own `allowPrivateDestination`, offered only
//! with `JANUS_PRIVATE_DESTINATIONS_ENABLED`, lifts it for that destination alone. Neither of the
//! per-destination paths reaches loopback, link-local, or the unspecified address.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use janus_core::config::GatewayConfig;
use janus_core::error::ApiError;

/// A refusal; its message travels back verbatim as a 400 `bad_request`, as the Java
/// `IllegalArgumentException` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationError(pub &'static str);

impl fmt::Display for DestinationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for DestinationError {}

impl From<DestinationError> for ApiError {
    fn from(err: DestinationError) -> Self {
        ApiError::bad_request(err.0)
    }
}

/// A URL that passed the shape rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    /// The value as given, trimmed: what `java.net.URI.toString()` returned.
    pub text: String,
    pub scheme: String,
    /// As `URI.getHost()`: an IPv6 literal keeps its brackets.
    pub host: String,
    pub port: Option<u16>,
    /// The raw (still encoded) path.
    pub path: String,
}

impl Destination {
    /// The host without IPv6 brackets, for resolution.
    pub fn host_name(&self) -> &str {
        self.host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(&self.host)
    }

    /// The host as an address, when it is a literal one.
    pub fn host_address(&self) -> Option<IpAddr> {
        self.host_name().parse().ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DestinationValidator {
    allow_private: bool,
    private_destinations_offered: bool,
}

impl DestinationValidator {
    /// `allow_private` is `JANUS_ALLOW_PRIVATE_DESTINATIONS`; `private_destinations_enabled` is
    /// `JANUS_PRIVATE_DESTINATIONS_ENABLED`.
    pub fn new(allow_private: bool, private_destinations_enabled: bool) -> Self {
        // The development flag already reaches everything the per-destination setting admits, so a
        // deployment that set it would otherwise be refused a setting it has in effect anyway.
        Self { allow_private, private_destinations_offered: private_destinations_enabled || allow_private }
    }

    pub fn from_config(config: &GatewayConfig) -> Self {
        Self::new(config.allow_private_destinations, config.private_destinations_enabled)
    }

    pub fn allows_private_destinations(&self) -> bool {
        self.allow_private
    }

    /// Whether a destination may be registered as being on a local network.
    pub fn offers_private_destinations(&self) -> bool {
        self.private_destinations_offered
    }

    /// The shape of a provider URL, without resolving it.
    pub fn validate_shape(&self, value: &str, private_destination: bool) -> Result<Destination, DestinationError> {
        if private_destination && !self.private_destinations_offered {
            return Err(DestinationError("This deployment does not allow destinations on a local network"));
        }
        let uri = parse(java_trim(value)).map_err(|_| DestinationError("Provider URL is not a valid absolute URL"))?;
        let Some(scheme) = uri.scheme.clone() else {
            return Err(DestinationError("Provider URL must be absolute"));
        };
        let https = scheme.eq_ignore_ascii_case("https");
        let http = scheme.eq_ignore_ascii_case("http");
        // A service on the local network is reached by address or by a name only that network
        // resolves, and no certificate authority will issue for either.
        if !https && !((self.allow_private || private_destination) && http) {
            return Err(DestinationError("Provider URL must use HTTPS"));
        }
        let authority = uri.authority.as_ref();
        let host = authority.and_then(|a| a.host.clone());
        if host.is_none()
            || authority.is_some_and(|a| a.userinfo.is_some())
            || uri.query.is_some()
            || uri.fragment.is_some()
        {
            return Err(DestinationError(
                "Provider URL must be an absolute host URL without credentials, query, or fragment",
            ));
        }
        let path = uri.path.clone().unwrap_or_default();
        let decoded = percent_decode(&path);
        if decoded.contains("..") || decoded.contains("//") {
            return Err(DestinationError("Provider URL path must not contain traversal segments"));
        }
        Ok(Destination {
            text: java_trim(value).to_string(),
            scheme,
            host: host.unwrap_or_default(),
            port: authority.and_then(|a| a.port),
            path,
        })
    }

    /// A registered provider URL, including where it currently resolves to (skipped when the
    /// deployment allows private destinations).
    pub async fn validate(&self, value: &str, private_destination: bool) -> Result<Destination, DestinationError> {
        let destination = self.validate_shape(value, private_destination)?;
        if self.allow_private {
            return Ok(destination);
        }
        let port = destination.port.unwrap_or(443);
        let resolved: Vec<IpAddr> = match tokio::net::lookup_host((destination.host_name(), port)).await {
            Ok(addrs) => addrs.map(|a| a.ip()).collect(),
            Err(_) => return Err(DestinationError("Provider host cannot be resolved")),
        };
        if resolved.is_empty() {
            return Err(DestinationError("Provider host cannot be resolved"));
        }
        if resolved.iter().any(|ip| self.is_disallowed(*ip, private_destination)) {
            return Err(DestinationError(if private_destination {
                "Provider resolves to an address that is not on a local network"
            } else {
                "Provider resolves to a private or local address"
            }));
        }
        Ok(destination)
    }

    /// [`is_disallowed_address`], unless the deployment lifted the check entirely.
    pub fn is_disallowed(&self, address: IpAddr, private_destination: bool) -> bool {
        !self.allow_private && is_disallowed_address(address, private_destination)
    }
}

/// Whether `address` may not be connected to: loopback, unspecified, link-local, multicast,
/// reserved, benchmarking, IETF protocol assignments and the IPv6 forms embedding such an IPv4
/// address are always refused; the private (RFC 1918), carrier-grade NAT and unique-local ranges
/// only unless the destination was registered as being on a local network.
///
/// The connect-time rule shared by every outbound client. `JANUS_ALLOW_PRIVATE_DESTINATIONS` is not
/// applied here; see [`DestinationValidator::is_disallowed`].
pub fn is_disallowed_address(address: IpAddr, private_destination: bool) -> bool {
    match address {
        IpAddr::V4(v4) => is_disallowed_ipv4(v4.octets(), private_destination),
        IpAddr::V6(v6) => is_disallowed_ipv6(v6, private_destination),
    }
}

fn is_disallowed_ipv6(address: Ipv6Addr, private_destination: bool) -> bool {
    let b = address.octets();
    // ::ffff:a.b.c.d is an IPv4 address (Java turns it into an Inet4Address).
    if b[..10].iter().all(|x| *x == 0) && b[10] == 0xff && b[11] == 0xff {
        return is_disallowed_ipv4([b[12], b[13], b[14], b[15]], private_destination);
    }
    if address.is_unspecified() || address.is_loopback() {
        return true;
    }
    if b[0] == 0xfe && (b[1] & 0xc0) == 0x80 {
        return true; // fe80::/10 link-local
    }
    if b[0] == 0xff {
        return true; // multicast
    }
    if b[0] == 0xfe && (b[1] & 0xc0) == 0xc0 {
        return true; // fec0::/10 site-local, deprecated by RFC 3879
    }
    if b[0] == 0xfc || b[0] == 0xfd {
        return !private_destination; // fc00::/7 unique local
    }
    if b[0] == 0x00 && b[1] == 0x64 && b[2] == 0xff && b[3] == 0x9b {
        // 64:ff9b::/96 and 64:ff9b:1::/48 embed an IPv4 destination for NAT64.
        return is_disallowed_ipv4([b[12], b[13], b[14], b[15]], private_destination);
    }
    if b[0] == 0x20 && b[1] == 0x02 {
        return is_disallowed_ipv4([b[2], b[3], b[4], b[5]], private_destination); // 2002::/16 6to4
    }
    false
}

fn is_disallowed_ipv4(b: [u8; 4], private_destination: bool) -> bool {
    let (first, second) = (b[0], b[1]);
    if first == 0 || first == 127 {
        return true; // this network, loopback
    }
    if first == 169 && second == 254 {
        return true; // link-local, and cloud instance metadata
    }
    if first == 192 && second == 0 && b[2] == 0 {
        return true; // IETF protocol assignments
    }
    if first == 198 && (second == 18 || second == 19) {
        return true; // benchmarking
    }
    if first >= 224 {
        return true; // multicast, reserved, broadcast
    }
    // What a destination on a local network may resolve to, once it says that is what it is.
    if first == 10
        || (first == 172 && (16..=31).contains(&second))
        || (first == 192 && second == 168)
        || (first == 100 && (64..=127).contains(&second))
    {
        return !private_destination;
    }
    false
}

/// `String.trim()`: strips every char up to and including U+0020.
fn java_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c <= ' ')
}

// --- java.net.URI, as far as these rules need it -------------------------------------------------

#[derive(Debug, Default)]
struct Uri {
    scheme: Option<String>,
    authority: Option<Authority>,
    path: Option<String>,
    query: Option<String>,
    fragment: Option<String>,
}

#[derive(Debug, Default)]
struct Authority {
    userinfo: Option<String>,
    /// `None` when the authority is registry-based (not `[userinfo@]host[:port]`), as Java does.
    host: Option<String>,
    port: Option<u16>,
}

#[derive(Debug)]
struct SyntaxError;

const UNRESERVED_MARKS: &str = "-_.!~*'()";
const RESERVED: &str = ";/?:@&=+$,";

/// Whether `c` may appear (outside `[...]` and `%XX`) anywhere in a URI string.
fn is_uric(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphanumeric() || UNRESERVED_MARKS.contains(c) || RESERVED.contains(c)
    } else {
        // Java's "other" category: non-ASCII, not a control and not a space character.
        !c.is_control() && !c.is_whitespace()
    }
}

/// Every escape is `%` followed by two hex digits, and every other char is legal in `part`.
fn check_chars(part: &str, extra: &str) -> Result<(), SyntaxError> {
    let mut chars = part.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let (a, b) = (chars.next(), chars.next());
            if !(a.is_some_and(|a| a.is_ascii_hexdigit()) && b.is_some_and(|b| b.is_ascii_hexdigit())) {
                return Err(SyntaxError);
            }
        } else if !(is_uric(c) || extra.contains(c)) {
            return Err(SyntaxError);
        }
    }
    Ok(())
}

fn parse(input: &str) -> Result<Uri, SyntaxError> {
    if input.is_empty() {
        // `new URI("")` is a valid, empty relative reference.
        return Ok(Uri { path: Some(String::new()), ..Uri::default() });
    }
    let mut uri = Uri::default();
    let (rest, fragment) = match input.split_once('#') {
        Some((rest, fragment)) => (rest, Some(fragment)),
        None => (input, None),
    };
    if let Some(fragment) = fragment {
        check_chars(fragment, "")?;
        uri.fragment = Some(fragment.to_string());
    }

    let mut rest = rest;
    if let Some(colon) = rest.find(':')
        && !rest[..colon].contains(['/', '?'])
    {
        let scheme = &rest[..colon];
        let mut chars = scheme.chars();
        let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
        if !valid {
            return Err(SyntaxError); // "Expected scheme name" / "Illegal character in scheme name"
        }
        uri.scheme = Some(scheme.to_string());
        rest = &rest[colon + 1..];
        if rest.is_empty() {
            return Err(SyntaxError); // "Expected scheme-specific part"
        }
        if !rest.starts_with('/') {
            // Opaque (`mailto:x`): no authority, no path.
            check_chars(rest, "")?;
            return Ok(uri);
        }
    }

    let (hier, query) = match rest.split_once('?') {
        Some((hier, query)) => (hier, Some(query)),
        None => (rest, None),
    };
    if let Some(query) = query {
        check_chars(query, "")?;
        uri.query = Some(query.to_string());
    }
    let path = if let Some(after) = hier.strip_prefix("//") {
        let end = after.find('/').unwrap_or(after.len());
        let (authority, path) = after.split_at(end);
        if authority.is_empty() {
            if path.is_empty() && query.is_none() && fragment.is_none() {
                return Err(SyntaxError); // "Expected authority"
            }
        } else {
            uri.authority = Some(parse_authority(authority)?);
        }
        path
    } else {
        hier
    };
    check_chars(path, "")?;
    uri.path = Some(path.to_string());
    Ok(uri)
}

fn parse_authority(authority: &str) -> Result<Authority, SyntaxError> {
    match parse_server(authority) {
        Ok(server) => Ok(server),
        // Not `[userinfo@]host[:port]`: Java falls back to a registry-based authority (no host), as
        // long as nothing in it is illegal there — brackets being the case that matters.
        Err(_) if !authority.contains(['[', ']']) => {
            check_chars(authority, "")?;
            Ok(Authority::default())
        }
        Err(err) => Err(err),
    }
}

fn parse_server(authority: &str) -> Result<Authority, SyntaxError> {
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(at) => (Some(&authority[..at]), &authority[at + 1..]),
        None => (None, authority),
    };
    if let Some(userinfo) = userinfo {
        if userinfo.contains(['@', '[', ']', '/', '?', '#']) {
            return Err(SyntaxError);
        }
        check_chars(userinfo, "")?;
    }
    let (host, port) = if let Some(inner) = hostport.strip_prefix('[') {
        let close = inner.find(']').ok_or(SyntaxError)?;
        let literal = &inner[..close];
        let literal_address = literal.split('%').next().unwrap_or_default();
        literal_address.parse::<Ipv6Addr>().map_err(|_| SyntaxError)?;
        (format!("[{literal}]"), &inner[close + 1..])
    } else {
        let end = hostport.find(':').unwrap_or(hostport.len());
        let (host, port) = hostport.split_at(end);
        if !(is_ipv4_literal(host) || is_hostname(host)) {
            return Err(SyntaxError);
        }
        (host.to_string(), port)
    };
    let port = match port.strip_prefix(':') {
        None if port.is_empty() => None,
        None => return Err(SyntaxError),
        Some("") => None,
        Some(digits) if digits.chars().all(|c| c.is_ascii_digit()) => Some(digits.parse::<u16>().map_err(|_| SyntaxError)?),
        Some(_) => return Err(SyntaxError),
    };
    Ok(Authority { userinfo: userinfo.map(str::to_string), host: Some(host), port })
}

fn is_ipv4_literal(host: &str) -> bool {
    host.parse::<Ipv4Addr>().is_ok()
}

/// RFC 2396 `hostname`: dot-separated labels of letters, digits and inner hyphens, an optional
/// trailing dot, and a rightmost label starting with a letter when there is more than one.
fn is_hostname(host: &str) -> bool {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.is_empty() {
        return false;
    }
    let labels: Vec<&str> = trimmed.split('.').collect();
    for label in &labels {
        let bytes = label.as_bytes();
        if bytes.is_empty()
            || !bytes[0].is_ascii_alphanumeric()
            || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
            || !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            return false;
        }
    }
    labels.len() == 1 || labels[labels.len() - 1].as_bytes()[0].is_ascii_alphabetic()
}

/// `URI.getPath()` decodes escapes; so must the traversal check.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(high << 4 | low);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    //! `DestinationValidatorTest`.
    use super::*;

    fn strict() -> DestinationValidator {
        DestinationValidator::new(false, false)
    }
    fn permissive() -> DestinationValidator {
        DestinationValidator::new(true, false)
    }
    /// Offers the per-destination exception without lifting the check for the whole deployment.
    fn offering_lan() -> DestinationValidator {
        DestinationValidator::new(false, true)
    }

    fn ip(literal: &str) -> IpAddr {
        literal.parse().unwrap()
    }

    fn ipv6(octets: [u8; 16]) -> IpAddr {
        IpAddr::V6(Ipv6Addr::from(octets))
    }

    #[tokio::test]
    async fn rejects_local_and_non_https_destinations() {
        assert!(strict().validate("http://example.com", false).await.is_err());
        assert_eq!(
            strict().validate("https://127.0.0.1", false).await.unwrap_err().0,
            "Provider resolves to a private or local address"
        );
        assert!(strict().validate("https://user@example.com", false).await.is_err());
    }

    #[tokio::test]
    async fn permits_explicit_private_destinations_only_in_opt_in_mode() {
        assert_eq!(permissive().validate("http://localhost:9000", false).await.unwrap().host, "localhost");
    }

    #[test]
    fn rejects_urls_carrying_a_query_or_fragment() {
        assert!(strict().validate_shape("https://api.example.com?token=x", false).is_err());
        assert!(strict().validate_shape("https://api.example.com#part", false).is_err());
        assert!(strict().validate_shape("https://api.example.com?", false).is_err());
    }

    #[test]
    fn rejects_traversal_in_the_base_path() {
        assert_eq!(
            strict().validate_shape("https://api.example.com/../internal", false).unwrap_err().0,
            "Provider URL path must not contain traversal segments"
        );
        assert!(strict().validate_shape("https://api.example.com/a//b", false).is_err());
        assert!(strict().validate_shape("https://api.example.com/%2e%2e/x", false).is_err());
    }

    #[test]
    fn rejects_non_absolute_and_unparsable_urls() {
        assert_eq!(strict().validate_shape("/relative", false).unwrap_err().0, "Provider URL must be absolute");
        assert_eq!(strict().validate_shape("not-a-url", false).unwrap_err().0, "Provider URL must be absolute");
        assert_eq!(
            strict().validate_shape("https://exa mple.com", false).unwrap_err().0,
            "Provider URL is not a valid absolute URL"
        );
        assert!(strict().validate_shape("https://[zz]/", false).is_err());
        assert!(strict().validate_shape("https://host/%zz", false).is_err());
    }

    #[test]
    fn a_host_that_is_not_a_host_name_is_refused() {
        let message = "Provider URL must be an absolute host URL without credentials, query, or fragment";
        assert_eq!(strict().validate_shape("https://under_score.example.com", false).unwrap_err().0, message);
        assert_eq!(strict().validate_shape("https:opaque", false).unwrap_err().0, message);
        assert_eq!(strict().validate_shape("https:///path", false).unwrap_err().0, message);
        assert_eq!(strict().validate_shape("https://user:pass@api.example.com", false).unwrap_err().0, message);
    }

    #[test]
    fn keeps_the_value_as_written_and_reads_its_parts() {
        let d = strict().validate_shape("  https://API.example.com:8443/v1/  ", false).unwrap();
        assert_eq!(d.text, "https://API.example.com:8443/v1/");
        assert_eq!(d.host, "API.example.com");
        assert_eq!(d.port, Some(8443));
        assert_eq!(d.path, "/v1/");
        let d = strict().validate_shape("https://[2606:2800:220:1::1]/x", false).unwrap();
        assert_eq!(d.host, "[2606:2800:220:1::1]");
        assert_eq!(d.host_address(), Some(ip("2606:2800:220:1::1")));
    }

    #[test]
    fn shape_validation_skips_resolution_but_keeps_every_other_rule() {
        assert_eq!(strict().validate_shape("https://host.invalid/base", false).unwrap().host, "host.invalid");
        assert!(strict().validate_shape("http://host.invalid", false).is_err());
    }

    #[test]
    fn blocks_the_address_ranges_that_reach_internal_infrastructure() {
        for literal in [
            "127.0.0.1",
            "0.0.0.0",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254", // cloud instance metadata
            "100.64.0.1",      // carrier-grade NAT
            "192.0.0.1",       // IETF protocol assignments
            "198.18.0.1",      // benchmarking
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "ff02::1",
            "fec0::1",
        ] {
            assert!(strict().is_disallowed(ip(literal), false), "expected {literal} to be blocked");
        }
    }

    #[test]
    fn blocks_ipv6_forms_that_embed_a_private_ipv4_address() {
        // ::ffff:127.0.0.1, an IPv4-mapped loopback address
        assert!(strict().is_disallowed(ipv6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 127, 0, 0, 1]), false));
        // 64:ff9b::10.1.1.1, NAT64 translation of a private address
        assert!(strict().is_disallowed(ipv6([0x00, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0, 10, 1, 1, 1]), false));
        // 2002:c0a8:0101::, 6to4 encapsulation of 192.168.1.1
        assert!(strict().is_disallowed(ipv6([0x20, 0x02, 192, 168, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), false));
    }

    #[test]
    fn allows_public_addresses() {
        assert!(!strict().is_disallowed(ip("93.184.216.34"), false));
        assert!(!strict().is_disallowed(ip("2606:2800:220:1::1"), false));
    }

    #[test]
    fn the_opt_in_mode_disables_address_filtering() {
        assert!(!permissive().is_disallowed(ip("127.0.0.1"), false));
        // The pure rule is unchanged by the flag.
        assert!(is_disallowed_address(ip("127.0.0.1"), false));
    }

    #[test]
    fn a_local_network_destination_reaches_the_lan_and_nothing_else() {
        for literal in [
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "100.64.0.1", // carrier-grade NAT, which a sizeable home ISP hands out
            "fc00::1",
            "fd12::1",
        ] {
            assert!(!offering_lan().is_disallowed(ip(literal), true), "expected {literal} to be reachable");
        }
    }

    #[test]
    fn a_local_network_destination_still_cannot_reach_janus_or_its_host() {
        for literal in [
            "127.0.0.1", // Janus itself, and the OpenBao it reads credentials from
            "0.0.0.0",
            "169.254.169.254", // cloud instance metadata
            "192.0.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(offering_lan().is_disallowed(ip(literal), true), "expected {literal} to stay blocked");
        }
    }

    #[test]
    fn the_exception_belongs_to_the_destination_rather_than_the_deployment() {
        assert!(offering_lan().is_disallowed(ip("192.168.1.10"), false));
        assert!(!offering_lan().is_disallowed(ip("192.168.1.10"), true));
    }

    #[test]
    fn a_local_network_destination_may_be_plain_http() {
        assert_eq!(offering_lan().validate_shape("http://192.168.1.10:32400", true).unwrap().port, Some(32400));
        assert!(offering_lan().validate_shape("http://192.168.1.10:32400", false).is_err());
    }

    #[tokio::test]
    async fn a_local_network_destination_resolving_outside_the_lan_is_refused() {
        assert_eq!(
            offering_lan().validate("http://127.0.0.1:32400", true).await.unwrap_err().0,
            "Provider resolves to an address that is not on a local network"
        );
        assert!(offering_lan().validate("http://192.168.1.10:32400", true).await.is_ok());
    }

    #[test]
    fn a_deployment_that_does_not_offer_local_networks_refuses_the_setting_outright() {
        assert!(!strict().offers_private_destinations());
        assert!(offering_lan().offers_private_destinations());
        // The development flag already reaches everything the per-destination setting admits.
        assert!(permissive().offers_private_destinations());

        let err = strict().validate_shape("http://192.168.1.10:32400", true).unwrap_err();
        assert!(err.0.contains("does not allow"), "{err}");
    }
}
