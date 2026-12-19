//! The clients the gateway calls upstreams with (`GatewayHttpClientConfig.java`), and the
//! destination rules they enforce (`DestinationValidator.java`).
//!
//! The address rule is enforced where the connection is made: every name is resolved by
//! [`GuardedResolver`], which refuses a name if any address it resolves to is one the destination
//! may not reach, so a DNS answer that changes between validation and connection (rebinding)
//! cannot steer a call inward. A literal address never reaches a resolver, so it is checked before
//! the request is sent ([`Outbound::check_literal`]).

use std::error::Error as StdError;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures::StreamExt;
use janus_core::config::GatewayConfig;
use janus_core::net_policy::is_disallowed_address;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

use crate::failure::{Failure, Transport};

/// Raised by the resolver when a destination resolves somewhere it may not go.
#[derive(Debug)]
pub struct BlockedDestination;

impl fmt::Display for BlockedDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Destination address is not permitted")
    }
}

impl StdError for BlockedDestination {}

/// Raised by the resolver when a name does not resolve at all.
#[derive(Debug)]
pub struct Unresolved;

impl fmt::Display for Unresolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Host could not be resolved")
    }
}

impl StdError for Unresolved {}

/// Resolves through the system and refuses disallowed answers.
#[derive(Debug, Clone)]
pub struct GuardedResolver {
    /// The destination was declared to be on a local network.
    pub private_destination: bool,
    /// `janus.gateway.allow-private-destinations`: nothing is refused.
    pub allow_private: bool,
}

impl GuardedResolver {
    pub fn disallowed(&self, address: IpAddr) -> bool {
        !self.allow_private && is_disallowed_address(address, self.private_destination)
    }
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let guard = self.clone();
        let host = name.as_str().to_string();
        Box::pin(async move {
            let resolved: Vec<SocketAddr> = match tokio::net::lookup_host((host.as_str(), 0)).await {
                Ok(addresses) => addresses.collect(),
                Err(_) => return Err(Box::new(Unresolved) as Box<dyn StdError + Send + Sync>),
            };
            if resolved.is_empty() {
                return Err(Box::new(Unresolved) as Box<dyn StdError + Send + Sync>);
            }
            if resolved.iter().any(|a| guard.disallowed(a.ip())) {
                tracing::warn!(host = %host, "Refused a connection to a disallowed address");
                return Err(Box::new(BlockedDestination) as Box<dyn StdError + Send + Sync>);
            }
            Ok(Box::new(resolved.into_iter()) as Addrs)
        })
    }
}

/// The two outbound clients and the limits they share.
#[derive(Clone)]
pub struct Outbound {
    public: reqwest::Client,
    private: reqwest::Client,
    pub allow_private: bool,
    pub private_offered: bool,
    pub max_response_bytes: u64,
    pub response_timeout: Duration,
    pub connect_timeout: Duration,
}

fn build(resolver: GuardedResolver, connect_timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .dns_resolver(Arc::new(resolver))
        .connect_timeout(connect_timeout)
        // An upstream's redirect is the caller's to follow, through Janus, or not at all.
        .redirect(reqwest::redirect::Policy::none())
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
        .expect("the gateway HTTP client can be built")
}

impl Outbound {
    pub fn new(config: &GatewayConfig) -> Self {
        let allow_private = config.allow_private_destinations;
        Self {
            public: build(GuardedResolver { private_destination: false, allow_private }, config.connect_timeout),
            private: build(GuardedResolver { private_destination: true, allow_private }, config.connect_timeout),
            allow_private,
            private_offered: config.private_destinations_enabled || allow_private,
            max_response_bytes: config.max_response_bytes,
            response_timeout: config.response_timeout.max(Duration::from_secs(1)),
            connect_timeout: config.connect_timeout,
        }
    }

    pub fn client(&self, private_destination: bool) -> &reqwest::Client {
        if private_destination { &self.private } else { &self.public }
    }

    /// A literal address is never resolved, so the address rule is applied to it here.
    pub fn check_literal(&self, url: &Url, private_destination: bool) -> Result<(), Failure> {
        let guard = GuardedResolver { private_destination, allow_private: self.allow_private };
        let address = match url.host() {
            Some(Host::Ipv4(v4)) => IpAddr::V4(v4),
            Some(Host::Ipv6(v6)) => IpAddr::V6(v6),
            _ => return Ok(()),
        };
        if guard.disallowed(address) { Err(Failure::Blocked) } else { Ok(()) }
    }

    /// `DestinationValidator.validateShape`: everything about a destination that can be decided
    /// without resolving it.
    pub fn validate_shape(&self, value: &str, private_destination: bool) -> Result<Url, String> {
        validate_shape(value, private_destination, self.allow_private, self.private_offered)
    }
}

pub fn validate_shape(
    value: &str,
    private_destination: bool,
    allow_private: bool,
    private_offered: bool,
) -> Result<Url, String> {
    if private_destination && !private_offered {
        return Err("This deployment does not allow destinations on a local network".into());
    }
    let value = value.trim();
    let Some((scheme, rest)) = value.split_once("://") else {
        return Err("Provider URL must be absolute".into());
    };
    let url = Url::parse(value).map_err(|_| "Provider URL is not a valid absolute URL".to_string())?;
    let https = scheme.eq_ignore_ascii_case("https");
    let http = scheme.eq_ignore_ascii_case("http");
    if !https && !((allow_private || private_destination) && http) {
        return Err("Provider URL must use HTTPS".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty()
        || url.host().is_none()
        || authority.contains('@')
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Provider URL must be an absolute host URL without credentials, query, or fragment".into());
    }
    let raw_path = &rest[authority.len()..];
    if raw_path.contains("..") || raw_path.contains("//") {
        return Err("Provider URL path must not contain traversal segments".into());
    }
    Ok(url)
}

/// Names what went wrong underneath a call that produced no response.
pub fn classify(err: &reqwest::Error) -> Failure {
    let mut source: Option<&(dyn StdError + 'static)> = Some(err);
    let mut refused = false;
    let mut tls = false;
    while let Some(current) = source {
        if current.is::<BlockedDestination>() {
            return Failure::Blocked;
        }
        if current.is::<Unresolved>() {
            return Failure::Transport(Transport::Unresolved);
        }
        if current.is::<rustls::Error>() {
            tls = true;
        }
        if let Some(io) = current.downcast_ref::<std::io::Error>() {
            match io.kind() {
                std::io::ErrorKind::ConnectionRefused => refused = true,
                std::io::ErrorKind::TimedOut => return Failure::Transport(Transport::Timeout),
                _ => {}
            }
            if io.get_ref().is_some_and(|inner| inner.is::<rustls::Error>()) {
                tls = true;
            }
        }
        source = current.source();
    }
    if err.is_timeout() {
        Failure::Transport(Transport::Timeout)
    } else if tls {
        Failure::Transport(Transport::Tls)
    } else if refused {
        Failure::Transport(Transport::Refused)
    } else {
        Failure::Transport(Transport::Other)
    }
}

/// Reads a whole response body, refusing one past `limit` bytes and one that stalls past `timeout`.
pub async fn read_body(
    response: reqwest::Response,
    limit: u64,
    deadline: tokio::time::Instant,
) -> Result<Bytes, Failure> {
    if response.content_length().is_some_and(|l| l > limit) {
        return Err(Failure::ResponseTooLarge);
    }
    let mut stream = response.bytes_stream();
    let mut body = BytesMut::new();
    loop {
        let next = match tokio::time::timeout_at(deadline, stream.next()).await {
            Ok(next) => next,
            Err(_) => return Err(Failure::Transport(Transport::Timeout)),
        };
        match next {
            None => return Ok(body.freeze()),
            Some(Ok(chunk)) => {
                if body.len() as u64 + chunk.len() as u64 > limit {
                    return Err(Failure::ResponseTooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            Some(Err(err)) => return Err(classify(&err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(v: &str) -> Result<Url, String> {
        validate_shape(v, false, false, false)
    }

    #[test]
    fn validates_the_shape_of_a_destination() {
        assert!(shape("https://api.example.com/v1").is_ok());
        assert_eq!(shape("http://api.example.com").unwrap_err(), "Provider URL must use HTTPS");
        assert!(validate_shape("http://10.0.0.5", true, false, true).is_ok());
        assert!(validate_shape("http://10.0.0.5", true, false, false).unwrap_err().contains("local network"));
        for bad in ["https://user:pw@api.example.com", "https://api.example.com?x=1", "https://api.example.com/#f"] {
            assert!(shape(bad).unwrap_err().contains("without credentials"), "{bad}");
        }
        assert!(shape("https://api.example.com/a/../b").unwrap_err().contains("traversal"));
        assert!(shape("https://api.example.com/a//b").unwrap_err().contains("traversal"));
        assert!(shape("api.example.com").is_err());
    }

    #[test]
    fn refuses_a_disallowed_literal_unless_the_deployment_allows_everything() {
        let mut config = janus_core::testing::config(&[]).gateway.clone();
        config.allow_private_destinations = false;
        let outbound = Outbound::new(&config);
        let local = Url::parse("http://127.0.0.1:8080/x").unwrap();
        assert!(matches!(outbound.check_literal(&local, false), Err(Failure::Blocked)));
        let lan = Url::parse("http://10.1.2.3/x").unwrap();
        assert!(outbound.check_literal(&lan, false).is_err());
        assert!(outbound.check_literal(&lan, true).is_ok());
        assert!(outbound.check_literal(&Url::parse("https://93.184.216.34/").unwrap(), false).is_ok());
        config.allow_private_destinations = true;
        assert!(Outbound::new(&config).check_literal(&local, false).is_ok());
    }

    #[tokio::test]
    async fn the_resolver_refuses_a_name_that_resolves_inward() {
        let guard = GuardedResolver { private_destination: false, allow_private: false };
        let refused = guard.resolve("localhost".parse().unwrap()).await;
        let err = refused.err().expect("localhost is refused");
        assert!(err.is::<BlockedDestination>());
        let open = GuardedResolver { private_destination: false, allow_private: true };
        assert!(open.resolve("localhost".parse().unwrap()).await.is_ok());
    }
}
