//! `janus.gateway.requests` (`GatewayMetrics.java`): one timer per destination, outcome, cache
//! status, HTTP status and GraphQL operation kind, served in the Actuator metric format at
//! `/actuator/metrics/janus.gateway.requests`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dashmap::DashMap;
use janus_core::audit::AuditOutcome;
use serde_json::{Value, json};

use crate::graphql::OperationType;
use crate::response_cache::CacheStatus;

pub const TIMER: &str = "janus.gateway.requests";
const UNKNOWN: &str = "unknown";
const NONE: &str = "none";
const TAGS: [&str; 5] = ["provider", "outcome", "cache", "status", "graphql"];

/// Every tag but the destination, which is the outer key: recording allocates nothing once a
/// series exists.
type Rest = (AuditOutcome, Option<CacheStatus>, u16, Option<OperationType>);

#[derive(Default)]
struct Series {
    count: AtomicU64,
    total_nanos: AtomicU64,
    max_nanos: AtomicU64,
}

#[derive(Default)]
pub struct GatewayMetrics {
    series: DashMap<String, DashMap<Rest, Series>>,
}

fn tags(provider: &str, rest: &Rest) -> [String; 5] {
    [
        provider.to_string(),
        rest.0.as_str().to_string(),
        rest.1.map_or(UNKNOWN, CacheStatus::name).to_string(),
        rest.2.to_string(),
        rest.3.map_or(NONE, OperationType::wire).to_string(),
    ]
}

impl GatewayMetrics {
    pub fn record(
        &self,
        provider_slug: Option<&str>,
        outcome: AuditOutcome,
        cache: Option<CacheStatus>,
        status: u16,
        elapsed: Duration,
        operation: Option<OperationType>,
    ) {
        let provider = provider_slug.unwrap_or(UNKNOWN);
        let rest = (outcome, cache, status, operation);
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        let apply = |series: &DashMap<Rest, Series>| {
            if let Some(s) = series.get(&rest) {
                s.count.fetch_add(1, Ordering::Relaxed);
                s.total_nanos.fetch_add(nanos, Ordering::Relaxed);
                s.max_nanos.fetch_max(nanos, Ordering::Relaxed);
                return;
            }
            let s = series.entry(rest).or_default();
            s.count.fetch_add(1, Ordering::Relaxed);
            s.total_nanos.fetch_add(nanos, Ordering::Relaxed);
            s.max_nanos.fetch_max(nanos, Ordering::Relaxed);
        };
        if let Some(series) = self.series.get(provider) {
            apply(&series);
            return;
        }
        apply(&self.series.entry(provider.to_string()).or_default());
    }

    fn each(&self, mut visit: impl FnMut([String; 5], u64, u64, u64)) {
        for outer in self.series.iter() {
            for inner in outer.value().iter() {
                let s = inner.value();
                visit(
                    tags(outer.key(), inner.key()),
                    s.count.load(Ordering::Relaxed),
                    s.total_nanos.load(Ordering::Relaxed),
                    s.max_nanos.load(Ordering::Relaxed),
                );
            }
        }
    }

    /// The number of distinct series, for tests.
    pub fn series(&self) -> usize {
        self.series.iter().map(|s| s.value().len()).sum()
    }

    /// Count and total time of the series matching every `(tag, value)` given.
    pub fn find(&self, filters: &[(&str, &str)]) -> Option<(u64, Duration)> {
        let mut found = None::<(u64, u64)>;
        self.each(|tags, count, total, _| {
            if matches(&tags, filters) {
                let (c, t) = found.unwrap_or_default();
                found = Some((c + count, t + total));
            }
        });
        found.map(|(c, t)| (c, Duration::from_nanos(t)))
    }

    /// The Actuator answer for `GET /actuator/metrics/janus.gateway.requests?tag=k:v`; `None` when no
    /// recorded series matches, which Actuator answers with 404.
    pub fn actuator(&self, filters: &[(String, String)]) -> Option<Value> {
        let filters: Vec<(&str, &str)> = filters.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (mut count, mut total, mut max) = (0u64, 0u64, 0u64);
        let mut available: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        let mut any = false;
        self.each(|tags, c, t, m| {
            if !matches(&tags, &filters) {
                return;
            }
            any = true;
            count += c;
            total += t;
            max = max.max(m);
            for (i, name) in TAGS.iter().enumerate() {
                if !filters.iter().any(|(k, _)| k == name) {
                    available.entry(name).or_default().insert(tags[i].clone());
                }
            }
        });
        if !any {
            return None;
        }
        Some(json!({
            "name": TIMER,
            "baseUnit": "seconds",
            "measurements": [
                {"statistic": "COUNT", "value": count as f64},
                {"statistic": "TOTAL_TIME", "value": Duration::from_nanos(total).as_secs_f64()},
                {"statistic": "MAX", "value": Duration::from_nanos(max).as_secs_f64()},
            ],
            "availableTags": available.into_iter().map(|(tag, values)| json!({"tag": tag, "values": values})).collect::<Vec<_>>(),
        }))
    }
}

fn matches(tags: &[String; 5], filters: &[(&str, &str)]) -> bool {
    filters.iter().all(|(k, v)| TAGS.iter().position(|t| t == k).is_some_and(|i| tags[i] == *v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_one_call_with_its_destination_and_outcome() {
        let m = GatewayMetrics::default();
        m.record(Some("spotify"), AuditOutcome::Success, Some(CacheStatus::Hit), 200, Duration::from_millis(12), None);
        let (count, total) =
            m.find(&[("provider", "spotify"), ("outcome", "SUCCESS"), ("cache", "HIT"), ("status", "200")]).unwrap();
        assert_eq!((count, total), (1, Duration::from_millis(12)));
    }

    #[test]
    fn tags_what_is_not_known_rather_than_omitting_it() {
        let m = GatewayMetrics::default();
        m.record(None, AuditOutcome::Denied, None, 404, Duration::from_nanos(1), None);
        assert!(m.find(&[("provider", "unknown"), ("cache", "unknown"), ("graphql", "none")]).is_some());
    }

    #[test]
    fn keeps_one_series_per_destination_and_outcome() {
        let m = GatewayMetrics::default();
        for slug in ["spotify", "spotify", "stripe"] {
            m.record(Some(slug), AuditOutcome::Success, Some(CacheStatus::Miss), 200, Duration::from_nanos(1), None);
        }
        assert_eq!(m.series(), 2);
        assert_eq!(m.find(&[("provider", "spotify")]).unwrap().0, 2);
        let report = m.actuator(&[("provider".into(), "spotify".into())]).unwrap();
        assert_eq!(report["measurements"][0]["value"], 2.0);
        assert!(m.actuator(&[("provider".into(), "nobody".into())]).is_none());
    }
}
