//! Token buckets (`gateway/RateLimiter.java`) and the per-address ceiling on Janus itself
//! (`security/ClientRateLimitFilter.java`).
//!
//! [`RateLimiter`] is reusable: the gateway crate keeps its own instance for the per-grant and
//! per-provider policies (deliberately separate from [`crate::state::Inner::client_limits`], so a
//! flood from many sources cannot evict the buckets protecting an upstream).

use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use lru::LruCache;

use crate::error::{ApiError, ErrorCode};
use crate::http::client_ip::ClientIp;
use crate::state::AppState;

const NANOS_PER_MINUTE: u128 = 60_000_000_000;
const MAX_TRACKED_BUCKETS: usize = 50_000;

/// The outcome of asking for a permit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub allowed: bool,
    /// The per-minute allowance in force; 0 when unmetered.
    pub limit: u32,
    /// Whole permits left after this decision.
    pub remaining: u64,
    /// How long until the next permit; zero when one is available.
    pub wait_millis: u64,
    /// How long until the bucket is full again.
    pub full_refill_millis: u64,
}

impl Decision {
    pub fn unlimited() -> Self {
        Self { allowed: true, limit: 0, remaining: 0, wait_millis: 0, full_refill_millis: 0 }
    }

    /// Whether a ceiling applied (and rate-limit headers are worth writing).
    pub fn measured(&self) -> bool {
        self.limit > 0
    }

    pub fn retry_after_seconds(&self) -> u64 {
        self.wait_millis.div_ceil(1000).max(1)
    }

    pub fn reset_seconds(&self) -> u64 {
        self.full_refill_millis.div_ceil(1000)
    }
}

struct Bucket {
    tokens: u64,
    last_refill: Instant,
}

/// Continuously refilled token buckets, at most 50 000 of them, least recently used evicted.
pub struct RateLimiter {
    buckets: Mutex<LruCache<String, Bucket>>,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self { buckets: Mutex::new(LruCache::new(NonZeroUsize::new(MAX_TRACKED_BUCKETS).unwrap())) }
    }
}

/// Burst defaults to a tenth of the allowance.
pub fn capacity(per_minute: u32, burst: u32) -> u64 {
    if burst > 0 { u64::from(burst) } else { u64::from((per_minute / 10).max(1)) }
}

fn millis(nanos: u128) -> u64 {
    (nanos / 1_000_000) as u64
}

impl RateLimiter {
    /// Takes one permit if the bucket holds one. Never waits.
    pub fn try_acquire(&self, key: &str, per_minute: u32, burst: u32) -> Decision {
        if per_minute == 0 {
            return Decision::unlimited();
        }
        let capacity = capacity(per_minute, burst);
        let nanos_per_token = (NANOS_PER_MINUTE / u128::from(per_minute)).max(1);
        let now = Instant::now();
        let mut buckets = self.buckets.lock().unwrap();
        if !buckets.contains(key) {
            buckets.put(key.to_string(), Bucket { tokens: capacity, last_refill: now });
        }
        let bucket = buckets.get_mut(key).expect("just inserted");

        let elapsed = now.duration_since(bucket.last_refill).as_nanos();
        if elapsed >= nanos_per_token {
            let earned = (elapsed / nanos_per_token) as u64;
            bucket.tokens = capacity.min(bucket.tokens.saturating_add(earned));
            bucket.last_refill = if bucket.tokens >= capacity {
                now
            } else {
                bucket.last_refill + Duration::from_nanos((u128::from(earned) * nanos_per_token) as u64)
            };
        }
        // A burst reduced by an administrator takes effect on the next call.
        bucket.tokens = bucket.tokens.min(capacity);

        let refill = |b: &Bucket| -> u64 {
            let missing = capacity.saturating_sub(b.tokens);
            if missing == 0 {
                return 0;
            }
            let since = now.duration_since(b.last_refill).as_nanos();
            millis((u128::from(missing) * nanos_per_token).saturating_sub(since))
        };
        if bucket.tokens >= 1 {
            bucket.tokens -= 1;
            return Decision {
                allowed: true,
                limit: per_minute,
                remaining: bucket.tokens,
                wait_millis: 0,
                full_refill_millis: refill(bucket),
            };
        }
        let since = now.duration_since(bucket.last_refill).as_nanos();
        Decision {
            allowed: false,
            limit: per_minute,
            remaining: 0,
            wait_millis: millis(nanos_per_token.saturating_sub(since)),
            full_refill_millis: refill(bucket),
        }
    }

    /// Takes one permit, waiting up to `max_wait` (capped at a minute) for it.
    pub async fn acquire(&self, key: &str, per_minute: u32, burst: u32, max_wait: Duration) -> Decision {
        let deadline = Instant::now() + max_wait.min(Duration::from_secs(60));
        loop {
            let decision = self.try_acquire(key, per_minute, burst);
            if decision.allowed {
                return decision;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || Duration::from_millis(decision.wait_millis) > remaining {
                return decision;
            }
            tokio::time::sleep(Duration::from_millis(decision.wait_millis.max(1))).await;
        }
    }

    pub fn forget(&self, key: &str) {
        self.buckets.lock().unwrap().pop(key);
    }

    pub fn forget_prefix(&self, prefix: &str) {
        let mut buckets = self.buckets.lock().unwrap();
        let keys: Vec<String> = buckets.iter().filter(|(k, _)| k.starts_with(prefix)).map(|(k, _)| k.clone()).collect();
        for k in keys {
            buckets.pop(&k);
        }
    }

    pub fn reset(&self) {
        self.buckets.lock().unwrap().clear();
    }
}

/// The surface a path is metered as, or `None` when it is not metered (health, the console).
pub fn surface(path: &str) -> Option<&'static str> {
    if path.starts_with("/actuator/health") {
        return None;
    }
    if path.starts_with("/gateway/") {
        Some("gateway")
    } else if path.starts_with("/oauth/") {
        Some("oauth")
    } else if path == "/mcp" {
        Some("mcp")
    } else if path.starts_with("/api/") || path.starts_with("/.well-known/") || path.starts_with("/actuator/") {
        Some("admin")
    } else {
        None
    }
}

/// Refuses on volume before authentication: 429 `rate_limit_client` with `Retry-After`. Never
/// audited or logged per request.
pub async fn client_rate_limit(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let Some(surface) = surface(req.uri().path()) else { return next.run(req).await };
    let limits = state.config.security.rate_limit;
    let (per_minute, burst) = if surface == "gateway" {
        (limits.gateway_per_minute, limits.gateway_burst)
    } else {
        (limits.admin_per_minute, limits.admin_burst)
    };
    let client = req.extensions().get::<ClientIp>().map(|c| c.0.clone()).unwrap_or_default();
    let decision = state.client_limits.try_acquire(&format!("{surface}:{client}"), per_minute, burst);
    if !decision.allowed {
        tracing::trace!(surface, "janus.ratelimit.rejected");
        return ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimitClient,
            "Too many requests from this client",
        )
        .retry_after(decision.retry_after_seconds())
        .without_instance()
        .into_response();
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_allows_its_burst_then_refuses_with_a_wait() {
        let limiter = RateLimiter::default();
        for i in 0..5 {
            let d = limiter.try_acquire("k", 60, 5);
            assert!(d.allowed, "permit {i}");
            assert_eq!(d.remaining, 4 - i);
        }
        let refused = limiter.try_acquire("k", 60, 5);
        assert!(!refused.allowed);
        assert!(refused.wait_millis <= 1000 && refused.wait_millis > 900, "{}", refused.wait_millis);
        assert_eq!(refused.retry_after_seconds(), 1);
        assert!(limiter.try_acquire("other", 60, 5).allowed);
    }

    #[test]
    fn burst_zero_is_a_tenth_and_zero_rate_is_unmetered() {
        assert_eq!(capacity(1200, 0), 120);
        assert_eq!(capacity(5, 0), 1);
        let limiter = RateLimiter::default();
        assert!(!limiter.try_acquire("k", 0, 0).measured());
    }

    #[test]
    fn buckets_refill_continuously() {
        let limiter = RateLimiter::default();
        // 6000 a minute: one token every 10 ms.
        assert!(limiter.try_acquire("k", 6000, 1).allowed);
        assert!(!limiter.try_acquire("k", 6000, 1).allowed);
        std::thread::sleep(Duration::from_millis(15));
        assert!(limiter.try_acquire("k", 6000, 1).allowed);
    }

    #[test]
    fn a_reduced_burst_applies_at_once() {
        let limiter = RateLimiter::default();
        assert!(limiter.try_acquire("k", 60, 10).allowed);
        let d = limiter.try_acquire("k", 60, 2);
        assert!(d.allowed);
        assert_eq!(d.remaining, 1);
        limiter.forget_prefix("k");
        assert_eq!(limiter.try_acquire("k", 60, 10).remaining, 9);
    }

    #[test]
    fn surfaces_match_the_java_filter() {
        assert_eq!(surface("/gateway/x/y"), Some("gateway"));
        assert_eq!(surface("/oauth/token"), Some("oauth"));
        assert_eq!(surface("/mcp"), Some("mcp"));
        assert_eq!(surface("/mcp/authorize"), None);
        assert_eq!(surface("/api/admin/session"), Some("admin"));
        assert_eq!(surface("/.well-known/oauth-authorization-server"), Some("admin"));
        assert_eq!(surface("/actuator/metrics"), Some("admin"));
        assert_eq!(surface("/actuator/health/liveness"), None);
        assert_eq!(surface("/assets/app.js"), None);
    }

    #[tokio::test]
    async fn acquire_waits_briefly_for_a_permit() {
        let limiter = RateLimiter::default();
        assert!(limiter.try_acquire("p", 6000, 1).allowed);
        let d = limiter.acquire("p", 6000, 1, Duration::from_millis(200)).await;
        assert!(d.allowed);
        assert!(limiter.try_acquire("q", 1, 1).allowed);
        let d = limiter.acquire("q", 1, 1, Duration::from_millis(20)).await;
        assert!(!d.allowed);
    }
}
