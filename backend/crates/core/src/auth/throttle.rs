//! Slows down credential guessing (`security/AuthenticationThrottle.java`), shared by every surface
//! that takes a secret. Keys name the surface and the client address, as in Java:
//! `admin:<ip>` (console sign-in and Basic), `gateway:<ip>` (API keys), `oauth:<ip>` (token
//! exchange), `mcp-oauth:<ip>` (MCP token endpoint).
//!
//! Per instance and in memory; at most 50 000 clients are tracked, least recently used evicted.

use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lru::LruCache;

const MAX_TRACKED_CLIENTS: usize = 50_000;

#[derive(Debug, Clone, Copy)]
struct Attempts {
    failures: u32,
    window_start: Instant,
    blocked_until: Option<Instant>,
}

pub struct AuthenticationThrottle {
    max_failures: u32,
    window: Duration,
    block: Duration,
    attempts: Mutex<LruCache<String, Attempts>>,
}

impl AuthenticationThrottle {
    pub fn new(max_failures: u32, window: Duration, block: Duration) -> Self {
        Self {
            max_failures,
            window,
            block,
            attempts: Mutex::new(LruCache::new(NonZeroUsize::new(MAX_TRACKED_CLIENTS).unwrap())),
        }
    }

    pub fn is_blocked(&self, client: &str) -> bool {
        self.blocked_for_seconds(client) > 0
    }

    /// How much longer this client stays blocked, rounded up and never zero while the block stands,
    /// so obeying `Retry-After` always clears it. Zero when not blocked.
    pub fn blocked_for_seconds(&self, client: &str) -> u64 {
        let mut attempts = self.attempts.lock().unwrap();
        let Some(current) = attempts.get(client) else { return 0 };
        let Some(until) = current.blocked_until else { return 0 };
        let now = Instant::now();
        if until <= now {
            return 0;
        }
        (until - now).as_secs().saturating_add(1).max(1)
    }

    pub fn record_failure(&self, client: &str) {
        let now = Instant::now();
        let mut attempts = self.attempts.lock().unwrap();
        let current = attempts.get(client).copied();
        let expired = current.is_none_or(|c| now.duration_since(c.window_start) >= self.window);
        let failures = if expired { 1 } else { current.unwrap().failures + 1 };
        let window_start = if expired { now } else { current.unwrap().window_start };
        let previous_block = if expired { None } else { current.unwrap().blocked_until };
        let blocked_until = if failures >= self.max_failures { Some(now + self.block) } else { previous_block };
        attempts.put(client.to_string(), Attempts { failures, window_start, blocked_until });
    }

    pub fn record_success(&self, client: &str) {
        self.attempts.lock().unwrap().pop(client);
    }

    pub fn reset(&self) {
        self.attempts.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_after_max_failures_and_reports_retry_after() {
        let t = AuthenticationThrottle::new(3, Duration::from_secs(300), Duration::from_secs(900));
        t.record_failure("admin:1.2.3.4");
        t.record_failure("admin:1.2.3.4");
        assert!(!t.is_blocked("admin:1.2.3.4"));
        t.record_failure("admin:1.2.3.4");
        assert!(t.is_blocked("admin:1.2.3.4"));
        let retry = t.blocked_for_seconds("admin:1.2.3.4");
        assert!((899..=900).contains(&retry), "{retry}");
        assert!(!t.is_blocked("admin:5.6.7.8"));
        t.record_success("admin:1.2.3.4");
        assert!(!t.is_blocked("admin:1.2.3.4"));
    }

    #[test]
    fn a_new_window_starts_over() {
        let t = AuthenticationThrottle::new(2, Duration::from_millis(20), Duration::from_secs(60));
        t.record_failure("k");
        std::thread::sleep(Duration::from_millis(30));
        t.record_failure("k");
        assert!(!t.is_blocked("k"));
        t.record_failure("k");
        assert!(t.is_blocked("k"));
    }
}
