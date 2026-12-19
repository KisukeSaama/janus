//! The jobs nobody triggers (`@Scheduled`): fixed-delay loops and Spring 6-field cron schedules.
//!
//! A module registers its jobs in its `init` function through [`crate::module::ModuleContext`]:
//!
//! ```ignore
//! ctx.scheduler.fixed_delay("refresh-token-sweep", Duration::ZERO, cfg.oauth.refresh_sweep, {
//!     let state = ctx.state.clone();
//!     move || { let state = state.clone(); async move { sweep(&state).await } }
//! });
//! ctx.scheduler.cron("audit-retention", cfg.audit.sweep_cron.clone(), move || async { … });
//! ```
//!
//! A job returning `Err` is logged and runs again at its next turn, like a Spring task that threw.
//! Jobs stop being started once shutdown begins.

use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use chrono::Utc;
use chrono_tz::Tz;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// A Spring cron expression (`sec min hour day-of-month month day-of-week`) read in a zone.
#[derive(Clone)]
pub struct CronSchedule {
    expression: String,
    zone: Tz,
    schedule: Arc<cron::Schedule>,
}

impl std::fmt::Debug for CronSchedule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CronSchedule({:?} in {})", self.expression, self.zone.name())
    }
}

impl CronSchedule {
    pub fn parse(expression: &str, zone: Tz) -> anyhow::Result<Self> {
        let fields: Vec<&str> = expression.split_whitespace().collect();
        let translated = if expression.trim_start().starts_with('@') {
            expression.trim().to_string()
        } else {
            if fields.len() != 6 {
                bail!("a cron expression has six fields (second minute hour day month weekday), got {expression:?}");
            }
            let mut f: Vec<String> = fields.iter().map(|s| s.to_string()).collect();
            f[5] = spring_weekdays(&f[5]);
            f.join(" ")
        };
        let schedule =
            cron::Schedule::from_str(&translated).with_context(|| format!("unusable cron {expression:?}"))?;
        Ok(Self { expression: expression.trim().to_string(), zone, schedule: Arc::new(schedule) })
    }

    pub fn expression(&self) -> &str {
        &self.expression
    }

    pub fn zone(&self) -> Tz {
        self.zone
    }

    /// The next firing strictly after now.
    pub fn next(&self) -> Option<chrono::DateTime<Utc>> {
        self.schedule.upcoming(self.zone).next().map(|t| t.with_timezone(&Utc))
    }

    /// The next firing strictly after `after`.
    pub fn next_after(&self, after: chrono::DateTime<Utc>) -> Option<chrono::DateTime<Utc>> {
        self.schedule.after(&after.with_timezone(&self.zone)).next().map(|t| t.with_timezone(&Utc))
    }
}

/// Spring numbers weekdays 0-7 with 0 and 7 both Sunday; the `cron` crate numbers them 1-7 from
/// Sunday. Names mean the same in both, so numbers are rewritten as names.
fn spring_weekdays(field: &str) -> String {
    const NAMES: [&str; 8] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];
    let mut out = String::new();
    let mut chars = field.chars().peekable();
    let mut after_slash = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            let mut n = c.to_string();
            while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                n.push(*d);
                chars.next();
            }
            match (after_slash, n.parse::<usize>()) {
                (false, Ok(i)) if i < 8 => out.push_str(NAMES[i]),
                _ => out.push_str(&n),
            }
            after_slash = false;
        } else {
            after_slash = c == '/';
            out.push(c);
        }
    }
    out
}

type JobFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>> + Send + Sync>;

enum Trigger {
    FixedDelay { initial: Duration, delay: Duration },
    Cron(CronSchedule),
}

struct Job {
    name: &'static str,
    trigger: Trigger,
    run: JobFn,
}

/// Collects jobs during startup, then runs them until shutdown.
pub struct Scheduler {
    jobs: Vec<Job>,
    shutdown: CancellationToken,
}

impl Scheduler {
    pub fn new(shutdown: CancellationToken) -> Self {
        Self { jobs: Vec::new(), shutdown }
    }

    /// `@Scheduled(initialDelay = initial, fixedDelay = delay)`: waits `initial`, runs, then waits
    /// `delay` after each run finishes. Spring's default initial delay is zero.
    pub fn fixed_delay<F, Fut>(&mut self, name: &'static str, initial: Duration, delay: Duration, job: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.jobs.push(Job {
            name,
            trigger: Trigger::FixedDelay { initial, delay },
            run: Arc::new(move || Box::pin(job())),
        });
    }

    /// `@Scheduled(cron = …, zone = …)`.
    pub fn cron<F, Fut>(&mut self, name: &'static str, schedule: CronSchedule, job: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.jobs.push(Job { name, trigger: Trigger::Cron(schedule), run: Arc::new(move || Box::pin(job())) });
    }

    pub fn job_names(&self) -> Vec<&'static str> {
        self.jobs.iter().map(|j| j.name).collect()
    }

    /// Starts every job on the current runtime.
    pub fn start(self) -> Vec<JoinHandle<()>> {
        self.jobs
            .into_iter()
            .map(|job| {
                let shutdown = self.shutdown.clone();
                tokio::spawn(async move { run_job(job, shutdown).await })
            })
            .collect()
    }
}

async fn run_job(job: Job, shutdown: CancellationToken) {
    let sleep = |d: Duration| {
        let shutdown = shutdown.clone();
        async move {
            tokio::select! {
                _ = tokio::time::sleep(d) => true,
                _ = shutdown.cancelled() => false,
            }
        }
    };
    let mut first = true;
    loop {
        let wait = match &job.trigger {
            Trigger::FixedDelay { initial, delay } => {
                if first {
                    *initial
                } else {
                    *delay
                }
            }
            Trigger::Cron(schedule) => match schedule.next() {
                Some(at) => (at - Utc::now()).to_std().unwrap_or_default(),
                None => return,
            },
        };
        first = false;
        if !sleep(wait).await {
            return;
        }
        if let Err(err) = (job.run)().await {
            tracing::error!("Scheduled job {} failed: {err:#}", job.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn spring_expressions_fire_when_spring_would() {
        let s = CronSchedule::parse("0 15 7 * * *", chrono_tz::UTC).unwrap();
        let after = Utc.with_ymd_and_hms(2026, 3, 1, 8, 0, 0).unwrap();
        assert_eq!(s.next_after(after).unwrap(), Utc.with_ymd_and_hms(2026, 3, 2, 7, 15, 0).unwrap());

        let paris = CronSchedule::parse("0 45 3 * * *", chrono_tz::Europe::Paris).unwrap();
        let after = Utc.with_ymd_and_hms(2026, 1, 10, 12, 0, 0).unwrap();
        assert_eq!(paris.next_after(after).unwrap(), Utc.with_ymd_and_hms(2026, 1, 11, 2, 45, 0).unwrap());
    }

    #[test]
    fn weekday_numbers_are_springs() {
        // 2026-03-02 is a Monday: Spring's 1.
        let s = CronSchedule::parse("0 0 9 * * 1", chrono_tz::UTC).unwrap();
        let after = Utc.with_ymd_and_hms(2026, 2, 28, 0, 0, 0).unwrap();
        assert_eq!(s.next_after(after).unwrap(), Utc.with_ymd_and_hms(2026, 3, 2, 9, 0, 0).unwrap());
        assert_eq!(spring_weekdays("0,7"), "SUN,SUN");
        assert_eq!(spring_weekdays("1-5"), "MON-FRI");
        assert_eq!(spring_weekdays("*/2"), "*/2");
    }

    #[test]
    fn five_fields_are_refused() {
        assert!(CronSchedule::parse("15 7 * * *", chrono_tz::UTC).is_err());
    }

    #[tokio::test]
    async fn fixed_delay_jobs_run_and_stop() {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let shutdown = CancellationToken::new();
        let mut s = Scheduler::new(shutdown.clone());
        let c = count.clone();
        s.fixed_delay("tick", Duration::ZERO, Duration::from_millis(10), move || {
            let c = c.clone();
            async move {
                c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
        });
        let handles = s.start();
        tokio::time::sleep(Duration::from_millis(60)).await;
        shutdown.cancel();
        for h in handles {
            h.await.unwrap();
        }
        assert!(count.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    }
}
