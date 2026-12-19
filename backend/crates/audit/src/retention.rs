//! Keeps the journal from being the thing that fills the disk (`AuditRetentionSweep.java`,
//! `AuditRetentionProperties.java`).
//!
//! The only place allowed to remove from `audit_events`: on a schedule, by age, and by nothing else.
//! Traffic (written once per attempt at the door) and everything else age at their own rates. Both
//! are removed in bounded batches, each its own statement and therefore its own transaction, so the
//! gateway keeps writing between them. Nothing is journalled about the trim; the count goes to the
//! log.

use std::future::Future;

use chrono::{DateTime, Duration, Utc};
use janus_core::audit::AuditAction;
use janus_core::config::AuditConfig;
use sqlx::PgPool;

/// The high-volume half: a proxied call, and the three refusals at the door. What was actually
/// granted (a successful sign-in, a replayed refresh token) is administrative and stays.
pub const TRAFFIC: [AuditAction; 4] = [
    AuditAction::GatewayRequest,
    AuditAction::GatewayAuthentication,
    AuditAction::AdminAuthentication,
    AuditAction::OauthTokenIssued,
];

/// How many batches one run will do before leaving the rest for the next. A backstop, not a budget.
pub const MAX_BATCHES: u32 = 1_000;

/// The two ages and the batch size (`janus.audit.retention.*`). Zero days keeps forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    pub traffic_days: u32,
    pub administrative_days: u32,
    pub batch_size: u32,
}

impl Retention {
    /// The record's compact constructor: a batch of nothing is refused at startup. Negative ages
    /// cannot be expressed (they fail to parse into `u32` when the configuration is read).
    pub fn new(traffic_days: u32, administrative_days: u32, batch_size: u32) -> anyhow::Result<Self> {
        if batch_size < 1 {
            anyhow::bail!("janus.audit.retention.batch-size must be positive");
        }
        Ok(Self { traffic_days, administrative_days, batch_size })
    }

    pub fn from_config(config: &AuditConfig) -> anyhow::Result<Self> {
        Self::new(config.traffic_days, config.administrative_days, config.batch_size)
    }
}

/// One bounded delete, so the two age limits differ only in which rows they name.
pub trait Purge {
    /// At most `batch` rows older than `before` whose action is one of `actions`.
    fn delete_before_matching(
        &self,
        before: DateTime<Utc>,
        actions: &[&'static str],
        batch: u32,
    ) -> impl Future<Output = Result<u64, sqlx::Error>> + Send;

    /// At most `batch` rows older than `before` whose action is none of `actions`.
    fn delete_before_except(
        &self,
        before: DateTime<Utc>,
        actions: &[&'static str],
        batch: u32,
    ) -> impl Future<Output = Result<u64, sqlx::Error>> + Send;
}

/// The native deletes of `AuditEventRepository`: the identifiers are read first through the index on
/// the timestamp, with the ceiling inside the subquery, so the statement stays short whatever the
/// table has grown to.
impl Purge for PgPool {
    async fn delete_before_matching(
        &self,
        before: DateTime<Utc>,
        actions: &[&'static str],
        batch: u32,
    ) -> Result<u64, sqlx::Error> {
        let done = sqlx::query(
            "DELETE FROM audit_events WHERE id IN (\
               SELECT id FROM audit_events WHERE occurred_at < $1 AND action = ANY($2) LIMIT $3)",
        )
        .bind(before)
        .bind(actions)
        .bind(i64::from(batch))
        .execute(self)
        .await?;
        Ok(done.rows_affected())
    }

    async fn delete_before_except(
        &self,
        before: DateTime<Utc>,
        actions: &[&'static str],
        batch: u32,
    ) -> Result<u64, sqlx::Error> {
        let done = sqlx::query(
            "DELETE FROM audit_events WHERE id IN (\
               SELECT id FROM audit_events WHERE occurred_at < $1 AND NOT (action = ANY($2)) LIMIT $3)",
        )
        .bind(before)
        .bind(actions)
        .bind(i64::from(batch))
        .execute(self)
        .await?;
        Ok(done.rows_affected())
    }
}

fn traffic_names() -> Vec<&'static str> {
    TRAFFIC.iter().map(|a| a.as_str()).collect()
}

/// Removes what has aged out as of `now`, and answers how many rows went.
pub async fn trim(purge: &impl Purge, retention: Retention, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let traffic = traffic_names();
    let size = retention.batch_size;
    let calls = run("traffic events", retention.traffic_days, size, now, |before| {
        purge.delete_before_matching(before, &traffic, size)
    })
    .await?;
    let rest = run("administrative events", retention.administrative_days, size, now, |before| {
        purge.delete_before_except(before, &traffic, size)
    })
    .await?;
    Ok(calls + rest)
}

/// One age limit, applied a batch at a time until a short batch says there is nothing left.
async fn run<F, Fut>(what: &str, days: u32, size: u32, now: DateTime<Utc>, pass: F) -> Result<u64, sqlx::Error>
where
    F: Fn(DateTime<Utc>) -> Fut,
    Fut: Future<Output = Result<u64, sqlx::Error>>,
{
    if days == 0 {
        return Ok(0); // Kept forever: this deployment sends the journal somewhere else.
    }
    let before = now - Duration::days(i64::from(days));
    let mut total = 0u64;
    for _ in 0..MAX_BATCHES {
        let dropped = pass(before).await?;
        total += dropped;
        // A batch that came back short is the last one there was.
        if dropped < u64::from(size) {
            if total > 0 {
                tracing::info!("Trimmed {total} {what} older than {days} day(s)");
            }
            return Ok(total);
        }
    }
    tracing::warn!("Stopped after trimming {total} {what}; the rest is left for the next sweep");
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-08-11T03:45:00Z").unwrap().with_timezone(&Utc)
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Call {
        matching: bool,
        before: DateTime<Utc>,
        actions: Vec<&'static str>,
        batch: u32,
    }

    /// A scripted repository: each half answers from its queue, then `fallback`.
    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<Call>>,
        matching: Mutex<VecDeque<u64>>,
        matching_fallback: u64,
        except: Mutex<VecDeque<u64>>,
    }

    impl Fake {
        fn answering(matching: &[u64], fallback: u64) -> Self {
            Self {
                matching: Mutex::new(matching.iter().copied().collect()),
                matching_fallback: fallback,
                ..Self::default()
            }
        }
        fn calls(&self, matching: bool) -> Vec<Call> {
            self.calls.lock().unwrap().iter().filter(|c| c.matching == matching).cloned().collect()
        }
    }

    impl Purge for Fake {
        async fn delete_before_matching(
            &self,
            before: DateTime<Utc>,
            actions: &[&'static str],
            batch: u32,
        ) -> Result<u64, sqlx::Error> {
            self.calls.lock().unwrap().push(Call { matching: true, before, actions: actions.to_vec(), batch });
            Ok(self.matching.lock().unwrap().pop_front().unwrap_or(self.matching_fallback))
        }
        async fn delete_before_except(
            &self,
            before: DateTime<Utc>,
            actions: &[&'static str],
            batch: u32,
        ) -> Result<u64, sqlx::Error> {
            self.calls.lock().unwrap().push(Call { matching: false, before, actions: actions.to_vec(), batch });
            Ok(self.except.lock().unwrap().pop_front().unwrap_or(0))
        }
    }

    fn keeping(traffic: u32, administrative: u32, batch: u32) -> Retention {
        Retention::new(traffic, administrative, batch).unwrap()
    }

    #[tokio::test]
    async fn ages_traffic_and_everything_else_separately() {
        let fake = Fake::default();
        trim(&fake, keeping(30, 365, 5000), now()).await.unwrap();
        let traffic = fake.calls(true);
        let rest = fake.calls(false);
        assert_eq!(traffic.len(), 1);
        assert_eq!(traffic[0].before, now() - Duration::days(30));
        assert_eq!(traffic[0].batch, 5000);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].before, now() - Duration::days(365));
        assert_eq!(rest[0].batch, 5000);
    }

    #[tokio::test]
    async fn counts_every_per_request_action_as_traffic() {
        let fake = Fake::default();
        trim(&fake, keeping(30, 365, 5000), now()).await.unwrap();
        let mut actions = fake.calls(true)[0].actions.clone();
        actions.sort();
        assert_eq!(
            actions,
            vec!["ADMIN_AUTHENTICATION", "GATEWAY_AUTHENTICATION", "GATEWAY_REQUEST", "OAUTH_TOKEN_ISSUED"]
        );
    }

    #[tokio::test]
    async fn keeps_what_succeeded_out_of_the_traffic_half() {
        let fake = Fake::default();
        trim(&fake, keeping(30, 365, 5000), now()).await.unwrap();
        let actions = fake.calls(true)[0].actions.clone();
        for kept in ["ACCOUNT_SIGNED_IN", "OAUTH_TOKEN_REPLAYED", "GATEWAY_CACHE_PURGED", "CREDENTIAL_CREATED"] {
            assert!(!actions.contains(&kept), "{kept}");
        }
    }

    #[tokio::test]
    async fn applies_the_same_split_to_both_halves() {
        let fake = Fake::default();
        trim(&fake, keeping(30, 365, 5000), now()).await.unwrap();
        assert_eq!(fake.calls(true)[0].actions, fake.calls(false)[0].actions);
    }

    #[tokio::test]
    async fn removes_nothing_when_an_age_is_zero() {
        let fake = Fake::default();
        assert_eq!(trim(&fake, keeping(0, 0, 5000), now()).await.unwrap(), 0);
        assert!(fake.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn trims_traffic_even_when_the_rest_is_kept_forever() {
        let fake = Fake::default();
        trim(&fake, keeping(30, 0, 5000), now()).await.unwrap();
        assert_eq!(fake.calls(true).len(), 1);
        assert!(fake.calls(false).is_empty());
    }

    #[tokio::test]
    async fn keeps_going_while_every_batch_comes_back_full() {
        let fake = Fake::answering(&[100, 100, 40], 0);
        assert_eq!(trim(&fake, keeping(30, 0, 100), now()).await.unwrap(), 240);
        assert_eq!(fake.calls(true).len(), 3);
    }

    #[tokio::test]
    async fn stops_at_the_first_batch_that_comes_back_short() {
        let fake = Fake::answering(&[7], 0);
        assert_eq!(trim(&fake, keeping(30, 0, 100), now()).await.unwrap(), 7);
        assert_eq!(fake.calls(true).len(), 1);
    }

    #[tokio::test]
    async fn stops_immediately_when_there_is_nothing_to_remove() {
        let fake = Fake::default();
        assert_eq!(trim(&fake, keeping(30, 365, 5000), now()).await.unwrap(), 0);
        assert_eq!(fake.calls(true).len(), 1);
        assert_eq!(fake.calls(false).len(), 1);
    }

    #[tokio::test]
    async fn gives_up_rather_than_looping_when_the_backlog_never_ends() {
        let fake = Fake::answering(&[], 100);
        assert_eq!(trim(&fake, keeping(30, 0, 100), now()).await.unwrap(), 100_000);
        assert_eq!(fake.calls(true).len(), 1_000);
    }

    #[test]
    fn refuses_batch_sizes_that_make_no_sense() {
        assert!(Retention::new(30, 365, 0).is_err());
        // Negative ages never reach here: the configuration refuses them.
        assert!(
            janus_core::config::Config::load(&janus_core::config::Source::from_map([(
                "JANUS_AUDIT_TRAFFIC_RETENTION_DAYS",
                "-1"
            )]))
            .is_err()
        );
        assert!(
            janus_core::config::Config::load(&janus_core::config::Source::from_map([(
                "JANUS_AUDIT_RETENTION_DAYS",
                "-1"
            )]))
            .is_err()
        );
    }

    #[test]
    fn reads_its_defaults_from_the_configuration() {
        let config = janus_core::testing::config(&[]);
        assert_eq!(Retention::from_config(&config.audit).unwrap(), keeping(30, 365, 5000));
        assert_eq!(config.audit.sweep_cron.expression(), "0 45 3 * * *");
    }

    /// The gateway actions, listed so that adding one is a decision about which half it ages in.
    #[test]
    fn names_every_action_the_gateway_can_write() {
        let mut gateway: Vec<&str> =
            AuditAction::ALL.iter().map(|a| a.as_str()).filter(|a| a.starts_with("GATEWAY_")).collect();
        gateway.sort();
        assert_eq!(gateway, vec!["GATEWAY_AUTHENTICATION", "GATEWAY_CACHE_PURGED", "GATEWAY_REQUEST"]);
    }
}
