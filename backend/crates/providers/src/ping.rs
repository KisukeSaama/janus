//! "Is this API still there" (`UpstreamPing.java`, `ProviderPing.java`).
//!
//! A `HEAD` of the destination's base URL and nothing more: no credential, no path, no body read.
//! The probe obeys the same address rules as a proxied call, checked on the address actually about
//! to be connected to, so a diagnostic never becomes the one way to make Janus reach a private
//! address. Its deadline is its own (`JANUS_PING_TIMEOUT_SECONDS`), much shorter than a proxied
//! call's, because somebody is waiting in front of a console for the answer.

use std::error::Error as StdError;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::Serialize;

use crate::destinations::DestinationValidator;

/// Whether a registered destination answered, asked just now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPing {
    /// Whether an HTTP answer came back, whatever it said.
    pub reachable: bool,
    /// What it answered, or zero when nothing did.
    pub status: u16,
    /// How long the probe took, answered or not.
    pub millis: u64,
    pub reason: PingReason,
}

/// Why a probe ended the way it did, as a value the console can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PingReason {
    /// Something is listening and it replied.
    #[serde(rename = "ANSWERED")]
    Answered,
    /// Nothing came back before the probe's own deadline.
    #[serde(rename = "TIMED_OUT")]
    TimedOut,
    /// The host name does not resolve.
    #[serde(rename = "UNRESOLVED")]
    Unresolved,
    /// The TLS handshake could not be completed, commonly an expired or mismatched certificate.
    #[serde(rename = "TLS_FAILED")]
    TlsFailed,
    /// The name resolves to an address the gateway is not allowed to reach.
    #[serde(rename = "BLOCKED")]
    Blocked,
    /// Refused, reset, or no route: reached the network and got nowhere.
    #[serde(rename = "UNREACHABLE")]
    Unreachable,
}

impl ProviderPing {
    pub fn answered(status: u16, millis: u64) -> Self {
        Self { reachable: true, status, millis, reason: PingReason::Answered }
    }

    pub fn failed(reason: PingReason, millis: u64) -> Self {
        Self { reachable: false, status: 0, millis, reason }
    }
}

/// What the guarded resolver refuses with. Public so a test can build a chain that contains it.
#[derive(Debug)]
pub enum ResolveFailure {
    /// The name did not resolve.
    Unresolved(std::io::Error),
    /// It resolved to an address the address rules refuse (`BlockedDestinationException`).
    Blocked,
}

impl fmt::Display for ResolveFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unresolved(err) => write!(f, "host does not resolve: {err}"),
            Self::Blocked => f.write_str("Destination resolves to a private or local address"),
        }
    }
}

impl StdError for ResolveFailure {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Unresolved(err) => Some(err),
            Self::Blocked => None,
        }
    }
}

/// Resolves, then refuses every name with an address the rules do not admit. A connection is only
/// ever made to an address returned from here, which closes the rebinding window.
#[derive(Clone, Copy)]
struct GuardedResolver {
    validator: DestinationValidator,
    private_destination: bool,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let Self { validator, private_destination } = *self;
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|err| Box::new(ResolveFailure::Unresolved(err)) as Box<dyn StdError + Send + Sync>)?
                .collect();
            if addrs.is_empty() {
                let err = std::io::Error::new(std::io::ErrorKind::NotFound, "no addresses");
                return Err(Box::new(ResolveFailure::Unresolved(err)) as Box<dyn StdError + Send + Sync>);
            }
            if addrs.iter().any(|a| validator.is_disallowed(a.ip(), private_destination)) {
                return Err(Box::new(ResolveFailure::Blocked) as Box<dyn StdError + Send + Sync>);
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// An outbound client that never follows a redirect, never uses an environment proxy (which would
/// connect on its behalf, past every address rule) and only connects where the rules allow.
pub fn guarded_client(
    validator: DestinationValidator,
    private_destination: bool,
    connect_timeout: Duration,
) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(connect_timeout)
        .dns_resolver(Arc::new(GuardedResolver { validator, private_destination }))
        .build()
}

/// Knocks on a registered destination and reports whether anybody answered.
pub struct UpstreamPing {
    public: reqwest::Client,
    private: reqwest::Client,
    validator: DestinationValidator,
    timeout: Duration,
}

impl UpstreamPing {
    pub fn new(validator: DestinationValidator, connect_timeout: Duration, timeout: Duration) -> anyhow::Result<Self> {
        Ok(Self {
            public: guarded_client(validator, false, connect_timeout)?,
            private: guarded_client(validator, true, connect_timeout)?,
            validator,
            timeout,
        })
    }

    /// `private_destination`: whether the destination is registered as being on a local network,
    /// which the probe obeys too, or the console would report a LAN service as blocked while the
    /// gateway reaches it perfectly well.
    pub async fn reach(&self, base_url: &str, private_destination: bool) -> ProviderPing {
        let started = Instant::now();
        let outcome = self.probe(base_url, private_destination).await;
        let millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match outcome {
            Ok(status) => ProviderPing::answered(status, millis),
            Err(reason) => ProviderPing::failed(reason, millis),
        }
    }

    async fn probe(&self, base_url: &str, private_destination: bool) -> Result<u16, PingReason> {
        // The shape only, as the gateway does on every request: where the name currently points is
        // checked at connection time, which is the check a probe cannot get out of date.
        let target =
            self.validator.validate_shape(base_url, private_destination).map_err(|_| PingReason::Unreachable)?;
        // A literal address is connected to without resolution, so it is checked here.
        if let Some(address) = target.host_address()
            && self.validator.is_disallowed(address, private_destination)
        {
            return Err(PingReason::Blocked);
        }
        let client = if private_destination { &self.private } else { &self.public };
        match tokio::time::timeout(self.timeout, client.head(&target.text).send()).await {
            Err(_) => Err(PingReason::TimedOut),
            Ok(Err(err)) => Err(reason_for(&err)),
            // Released rather than read: an answer's body is somebody's home page, and this asks a
            // yes-or-no question.
            Ok(Ok(response)) => Ok(response.status().as_u16()),
        }
    }
}

/// The cause, named. A transport failure arrives wrapped in a layer or two, so the chain is walked
/// rather than the outermost error matched, and only the category travels back, never the message.
pub fn reason_for(failure: &(dyn StdError + 'static)) -> PingReason {
    let mut current = Some(failure);
    while let Some(err) = current {
        if let Some(found) = classify(err) {
            return found;
        }
        current = err.source();
    }
    PingReason::Unreachable
}

fn classify(err: &(dyn StdError + 'static)) -> Option<PingReason> {
    if let Some(failure) = err.downcast_ref::<ResolveFailure>() {
        return Some(match failure {
            ResolveFailure::Blocked => PingReason::Blocked,
            ResolveFailure::Unresolved(_) => PingReason::Unresolved,
        });
    }
    if err.downcast_ref::<tokio::time::error::Elapsed>().is_some() {
        return Some(PingReason::TimedOut);
    }
    if let Some(err) = err.downcast_ref::<reqwest::Error>()
        && err.is_timeout()
    {
        return Some(PingReason::TimedOut);
    }
    if err.downcast_ref::<rustls::Error>().is_some() {
        return Some(PingReason::TlsFailed);
    }
    if let Some(io) = err.downcast_ref::<std::io::Error>() {
        if io.kind() == std::io::ErrorKind::TimedOut {
            return Some(PingReason::TimedOut);
        }
        // `io::Error::source` skips the error it wraps; that is where rustls puts its own.
        if let Some(inner) = io.get_ref() {
            let inner: &(dyn StdError + 'static) = inner;
            let found = reason_for(inner);
            if found != PingReason::Unreachable {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Wrapper(Box<dyn StdError + Send + Sync>);
    impl fmt::Display for Wrapper {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("request failed")
        }
    }
    impl StdError for Wrapper {
        fn source(&self) -> Option<&(dyn StdError + 'static)> {
            Some(&*self.0)
        }
    }

    fn wrapped(cause: impl StdError + Send + Sync + 'static) -> Wrapper {
        Wrapper(Box::new(Wrapper(Box::new(cause))))
    }

    #[test]
    fn names_each_layer_through_its_wrappers() {
        assert_eq!(reason_for(&wrapped(ResolveFailure::Blocked)), PingReason::Blocked);
        let unresolved = ResolveFailure::Unresolved(std::io::Error::other("nx"));
        assert_eq!(reason_for(&wrapped(unresolved)), PingReason::Unresolved);
        let tls = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::Expired),
        );
        assert_eq!(reason_for(&wrapped(tls)), PingReason::TlsFailed);
        let refused = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "connection refused");
        assert_eq!(reason_for(&wrapped(refused)), PingReason::Unreachable);
        let slow = std::io::Error::new(std::io::ErrorKind::TimedOut, "slow");
        assert_eq!(reason_for(&wrapped(slow)), PingReason::TimedOut);
    }

    #[test]
    fn serialises_like_the_record() {
        let json = serde_json::to_value(ProviderPing::answered(401, 42)).unwrap();
        assert_eq!(json, serde_json::json!({"reachable": true, "status": 401, "millis": 42, "reason": "ANSWERED"}));
        let json = serde_json::to_value(ProviderPing::failed(PingReason::TimedOut, 5000)).unwrap();
        assert_eq!(json["reason"], "TIMED_OUT");
        assert_eq!(json["status"], 0);
    }
}
