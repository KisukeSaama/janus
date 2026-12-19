//! Subscriptions held open (`GraphQlStreams.java`), and the line-by-line relay of a streamed answer
//! (`StreamRelay.java`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::HeaderMap;
use bytes::{Bytes, BytesMut};
use futures::{Stream, StreamExt};
use janus_core::error::ErrorCode;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::failure::Failure;
use crate::redact;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission {
    pub application_id: Uuid,
    /// The account the calling service belongs to, so disabling it closes what its services hold.
    pub owner_id: Uuid,
    pub grant_id: Uuid,
    pub credential_id: Uuid,
    pub provider_id: Uuid,
}

type Close = Box<dyn Fn() + Send + Sync>;

struct Held {
    admission: Admission,
    close: Arc<Close>,
}

#[derive(Default)]
struct Inner {
    open: HashMap<u64, Held>,
    per_application: HashMap<Uuid, u32>,
}

/// Every subscription the process holds open, so withdrawing access closes them.
pub struct GraphQlStreams {
    max_per_application: u32,
    ids: AtomicU64,
    inner: Arc<Mutex<Inner>>,
}

/// Held for as long as a subscription is open; dropping it releases the slot.
pub struct Registration {
    id: u64,
    application_id: Uuid,
    inner: Arc<Mutex<Inner>>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut inner = self.inner.lock().unwrap();
        if inner.open.remove(&self.id).is_none() {
            return;
        }
        if let Some(count) = inner.per_application.get_mut(&self.application_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                inner.per_application.remove(&self.application_id);
            }
        }
    }
}

impl GraphQlStreams {
    pub fn new(max_per_application: u32) -> Self {
        Self { max_per_application, ids: AtomicU64::new(0), inner: Arc::default() }
    }

    pub fn open(
        &self,
        admission: Admission,
        close: impl Fn() + Send + Sync + 'static,
    ) -> Result<Registration, Failure> {
        let mut inner = self.inner.lock().unwrap();
        let count = inner.per_application.entry(admission.application_id).or_insert(0);
        if self.max_per_application > 0 && *count >= self.max_per_application {
            return Err(Failure::throttled(
                ErrorCode::StreamLimit,
                format!("This application already holds {} open subscriptions", self.max_per_application),
                1,
                HeaderMap::new(),
            ));
        }
        *count += 1;
        let id = self.ids.fetch_add(1, Ordering::Relaxed) + 1;
        inner.open.insert(id, Held { admission, close: Arc::new(Box::new(close)) });
        Ok(Registration { id, application_id: admission.application_id, inner: self.inner.clone() })
    }

    fn close_where(&self, matches: impl Fn(&Admission) -> bool) -> usize {
        let doomed: Vec<Arc<Close>> = {
            let inner = self.inner.lock().unwrap();
            inner.open.values().filter(|h| matches(&h.admission)).map(|h| h.close.clone()).collect()
        };
        for close in &doomed {
            close();
        }
        doomed.len()
    }

    pub fn close_grant(&self, grant_id: Uuid) -> usize {
        self.close_where(|a| a.grant_id == grant_id)
    }

    pub fn close_credential(&self, credential_id: Uuid) -> usize {
        self.close_where(|a| a.credential_id == credential_id)
    }

    pub fn close_provider(&self, provider_id: Uuid) -> usize {
        self.close_where(|a| a.provider_id == provider_id)
    }

    pub fn close_application(&self, application_id: Uuid) -> usize {
        self.close_where(|a| a.application_id == application_id)
    }

    pub fn close_owner(&self, owner_id: Uuid) -> usize {
        self.close_where(|a| a.owner_id == owner_id)
    }

    pub fn active(&self) -> usize {
        self.inner.lock().unwrap().open.len()
    }
}

pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Splits a byte stream into lines, each scrubbed before it is relayed. A line longer than
/// [`MAX_LINE_BYTES`] is relayed in pieces rather than held.
pub struct Lines {
    secrets: Vec<String>,
    pending: BytesMut,
}

impl Lines {
    pub fn new(secrets: Vec<String>) -> Self {
        Self { secrets, pending: BytesMut::new() }
    }

    fn scrubbed(&mut self) -> Bytes {
        let line = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        let secrets: Vec<&str> = self.secrets.iter().map(String::as_str).collect();
        Bytes::from(redact::scrub_text(&line, &secrets))
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Bytes> {
        let mut out = Vec::new();
        let mut start = 0;
        for (i, b) in chunk.iter().enumerate() {
            if *b != b'\n' {
                continue;
            }
            self.pending.extend_from_slice(&chunk[start..=i]);
            out.push(self.scrubbed());
            start = i + 1;
        }
        self.pending.extend_from_slice(&chunk[start..]);
        if self.pending.len() > MAX_LINE_BYTES {
            out.push(self.scrubbed());
        }
        out
    }

    pub fn drain(&mut self) -> Option<Bytes> {
        if self.pending.is_empty() { None } else { Some(self.scrubbed()) }
    }
}

/// Relays an upstream byte stream line by line until it ends, goes quiet for `idle`, outlives
/// `lifetime` (zero: no limit), or `closed` is cancelled. `held` is dropped when the relay ends.
pub fn relay<S, H>(
    upstream: S,
    secrets: Vec<String>,
    idle: Duration,
    lifetime: Duration,
    closed: CancellationToken,
    held: H,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + Unpin + 'static,
    H: Send + 'static,
{
    let deadline = (!lifetime.is_zero()).then(|| tokio::time::Instant::now() + lifetime);
    // Zero: the upstream may stay quiet for as long as it likes.
    let idle = if idle.is_zero() { Duration::from_secs(365 * 24 * 3600) } else { idle };
    let state = (upstream, Lines::new(secrets), Vec::<Bytes>::new(), false, held);
    futures::stream::unfold(state, move |(mut upstream, mut lines, mut queue, mut done, held)| {
        let closed = closed.clone();
        async move {
            loop {
                if !queue.is_empty() {
                    let next = queue.remove(0);
                    return Some((Ok(next), (upstream, lines, queue, done, held)));
                }
                if done {
                    return None;
                }
                let lifetime_ends = async {
                    match deadline {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending().await,
                    }
                };
                let next = tokio::select! {
                    _ = closed.cancelled() => None,
                    _ = lifetime_ends => None,
                    next = tokio::time::timeout(idle, upstream.next()) => match next {
                        Ok(Some(Ok(chunk))) => Some(chunk),
                        _ => None,
                    },
                };
                match next {
                    Some(chunk) => queue.extend(lines.feed(&chunk)),
                    None => {
                        done = true;
                        if let Some(rest) = lines.drain() {
                            queue.push(rest);
                        }
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admission(application_id: Uuid) -> Admission {
        Admission {
            application_id,
            owner_id: Uuid::nil(),
            grant_id: Uuid::new_v4(),
            credential_id: Uuid::new_v4(),
            provider_id: Uuid::new_v4(),
        }
    }

    #[test]
    fn bounds_and_closes_what_an_application_holds() {
        let streams = GraphQlStreams::new(2);
        let app = Uuid::new_v4();
        let closed = Arc::new(AtomicU64::new(0));
        let c = closed.clone();
        let first = streams.open(admission(app), move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        let second = streams.open(admission(app), || {}).unwrap();
        let third = streams.open(admission(app), || {});
        assert_eq!(third.err().unwrap().code(), ErrorCode::StreamLimit);
        drop(second);
        let fourth = streams.open(admission(app), || {}).unwrap();
        assert_eq!(streams.active(), 2);
        assert_eq!(streams.close_application(app), 2);
        assert_eq!(closed.load(Ordering::SeqCst), 1);
        drop(first);
        drop(fourth);
        assert_eq!(streams.active(), 0);
    }

    #[test]
    fn splits_lines_and_scrubs_each() {
        let secret = "s3cret-value-long";
        let mut lines = Lines::new(vec![secret.into()]);
        let out = lines.feed(format!("data: {secret}\n\ndata: par").as_bytes());
        assert_eq!(out, vec![Bytes::from("data: [REDACTED]\n"), Bytes::from("\n")]);
        assert!(lines.feed(b"tial").is_empty());
        assert_eq!(lines.drain(), Some(Bytes::from("data: partial")));
        assert_eq!(lines.drain(), None);
    }
}
