//! The daily expiry sweep (`CredentialExpiryMonitor.java`).
//!
//! It says each thing once: a stage is claimed in the credential's own row
//! (`expiry_stage_notified`) before the announcement is written, so a second run, a restart or a
//! second instance on the same schedule finds nothing left to claim. Everything happens in one
//! transaction; mail leaves only after it commits.

use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use janus_core::audit::AuditService;
use janus_core::config::NotificationsConfig;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::mailer::ExpiryMailer;
use super::{EXPIRY_ONLY, ExpiryStage, NOTIFICATION_COLUMNS, Notification, NotificationRow, decode};

/// The two thresholds (`NotificationProperties.Expiry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thresholds {
    pub notice_days: u32,
    pub warning_days: u32,
}

impl Thresholds {
    /// The record's compact constructor: the warning is the later of the two.
    pub fn new(notice_days: u32, warning_days: u32) -> anyhow::Result<Self> {
        if warning_days > notice_days {
            anyhow::bail!(
                "janus.notifications.expiry.warning-days must not exceed notice-days; the warning is the later of the two"
            );
        }
        Ok(Self { notice_days, warning_days })
    }

    pub fn from_config(config: &NotificationsConfig) -> anyhow::Result<Self> {
        Self::new(config.notice_days, config.warning_days)
    }

    fn reached(&self, expires_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<ExpiryStage> {
        ExpiryStage::reached(expires_at, now, self.notice_days, self.warning_days)
    }
}

/// A standing announcement beside the credential it is about, as it is now (`None`: gone).
#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
    pub notification_id: Uuid,
    pub credential_id: Uuid,
    pub stage: ExpiryStage,
    pub announced_expiry: DateTime<Utc>,
    pub credential: Option<CredentialNow>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CredentialNow {
    pub enabled: bool,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Whether the current dates no longer support this announcement: its secret is gone or disabled,
/// its date moved (a different promise), or it has reached another stage.
pub fn superseded(standing: &Standing, thresholds: Thresholds, now: DateTime<Utc>) -> bool {
    let Some(credential) = standing.credential else { return true };
    if !credential.enabled {
        return true;
    }
    if credential.expires_at != Some(standing.announced_expiry) {
        return true;
    }
    thresholds.reached(credential.expires_at, now) != Some(standing.stage)
}

#[derive(FromRow)]
struct StandingRow {
    id: Uuid,
    credential_id: Uuid,
    stage: String,
    expires_at: DateTime<Utc>,
    current_id: Option<Uuid>,
    current_enabled: Option<bool>,
    current_expires_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct Expiring {
    id: Uuid,
    name: String,
    owner_id: Uuid,
    expires_at: Option<DateTime<Utc>>,
    provider_id: Uuid,
    provider_name: String,
}

pub struct CredentialExpiryMonitor {
    db: PgPool,
    thresholds: Thresholds,
    mailer: ExpiryMailer,
}

impl CredentialExpiryMonitor {
    pub fn new(db: PgPool, thresholds: Thresholds, mailer: ExpiryMailer) -> Self {
        Self { db, thresholds, mailer }
    }

    /// `@Scheduled` entry point: announce in one transaction, then mail what was raised.
    pub async fn sweep(&self, audit: &AuditService) -> anyhow::Result<Vec<Notification>> {
        let raised = self.announce_committed(audit, Utc::now()).await?;
        if !raised.is_empty() {
            // Nothing leaves the building before the announcement is durably recorded: a refused
            // relay must not roll back what the console already shows.
            self.mailer.send(&self.db, &raised).await;
        }
        Ok(raised)
    }

    /// [`announce`] in its own transaction, committed.
    pub async fn announce_committed(
        &self,
        audit: &AuditService,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Vec<Notification>> {
        let mut tx = self.db.begin().await?;
        let raised = self.announce(&mut tx, audit, now).await?;
        tx.commit().await?;
        Ok(raised)
    }

    /// Raises what the date makes true, once per stage per credential, inside `tx`.
    pub async fn announce(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        audit: &AuditService,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Vec<Notification>> {
        let horizon = now + Duration::days(i64::from(self.thresholds.notice_days));
        let mut raised = Vec::new();

        self.withdraw_superseded(tx, now).await?;

        let expiring = sqlx::query_as::<_, Expiring>(
            "SELECT c.id, c.name, c.owner_id, c.expires_at, p.id AS provider_id, p.name AS provider_name \
             FROM credentials c JOIN providers p ON p.id = c.provider_id \
             WHERE c.enabled = true AND c.expires_at IS NOT NULL AND c.expires_at <= $1 \
             ORDER BY c.expires_at",
        )
        .bind(horizon)
        .fetch_all(&mut **tx)
        .await?;

        for credential in expiring {
            let Some(stage) = self.thresholds.reached(credential.expires_at, now) else { continue };
            let Some(expires_at) = credential.expires_at else { continue };
            let claimed = sqlx::query(
                "UPDATE credentials SET expiry_stage_notified = $2 \
                 WHERE id = $1 AND (expiry_stage_notified IS NULL OR expiry_stage_notified <> $2)",
            )
            .bind(credential.id)
            .bind(stage.as_str())
            .execute(&mut **tx)
            .await?
            .rows_affected();
            if claimed == 0 {
                continue;
            }

            // A stage reached again after the deadline moved restates its row rather than adding a
            // second one; the operator needs the sentence once, with today's date on it.
            let raised_at = micros(now);
            let restated = decode(
                sqlx::query_as::<_, NotificationRow>(&format!(
                    "UPDATE notifications SET credential_name = $3, provider_name = $4, expires_at = $5, \
                     created_at = $6, read_at = NULL WHERE credential_id = $1 AND stage = $2 \
                     RETURNING {NOTIFICATION_COLUMNS}"
                ))
                .bind(credential.id)
                .bind(stage.as_str())
                .bind(&credential.name)
                .bind(&credential.provider_name)
                .bind(expires_at)
                .bind(raised_at)
                .fetch_all(&mut **tx)
                .await?,
            )?;
            let notification = match restated.into_iter().next() {
                Some(existing) => existing,
                None => {
                    let fresh = Notification {
                        id: Uuid::new_v4(),
                        stage,
                        credential_id: credential.id,
                        // The owner is copied; their address is not.
                        owner_id: credential.owner_id,
                        credential_name: credential.name.clone(),
                        provider_name: credential.provider_name.clone(),
                        expires_at,
                        created_at: raised_at,
                        read_at: None,
                    };
                    sqlx::query(
                        "INSERT INTO notifications (id, stage, credential_id, owner_id, credential_name, provider_name, \
                         expires_at, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                    )
                    .bind(fresh.id)
                    .bind(stage.as_str())
                    .bind(fresh.credential_id)
                    .bind(fresh.owner_id)
                    .bind(&fresh.credential_name)
                    .bind(&fresh.provider_name)
                    .bind(fresh.expires_at)
                    .bind(fresh.created_at)
                    .execute(&mut **tx)
                    .await?;
                    fresh
                }
            };
            raised.push(notification);

            let detail = detail(&credential.name, stage, expires_at, now);
            audit.record_system(stage.audit_action(), Some(credential.provider_id), Some(&detail)).await?;
        }

        if !raised.is_empty() {
            tracing::info!("Announced {} credential expiry stage(s)", raised.len());
        }
        Ok(raised)
    }

    /// Withdraws every announcement the current dates no longer support, and gives its stage back so
    /// it can be made again if it becomes true again.
    async fn withdraw_superseded(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        let rows = sqlx::query_as::<_, StandingRow>(&format!(
            "SELECT n.id, n.credential_id, n.stage, n.expires_at, c.id AS current_id, \
             c.enabled AS current_enabled, c.expires_at AS current_expires_at \
             FROM notifications n LEFT JOIN credentials c ON c.id = n.credential_id WHERE n.{EXPIRY_ONLY}"
        ))
        .fetch_all(&mut **tx)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }

        let mut withdrawn = Vec::new();
        let mut released = Vec::new();
        let mut seen = HashSet::new();
        for row in rows {
            let Some(stage) = ExpiryStage::parse(&row.stage) else { continue };
            let standing = Standing {
                notification_id: row.id,
                credential_id: row.credential_id,
                stage,
                announced_expiry: row.expires_at,
                credential: row.current_id.map(|_| CredentialNow {
                    enabled: row.current_enabled.unwrap_or(false),
                    expires_at: row.current_expires_at,
                }),
            };
            if superseded(&standing, self.thresholds, now) {
                withdrawn.push(standing.notification_id);
                if standing.credential.is_some() && seen.insert(standing.credential_id) {
                    released.push(standing.credential_id);
                }
            }
        }
        if withdrawn.is_empty() {
            return Ok(());
        }

        sqlx::query("DELETE FROM notifications WHERE id = ANY($1)").bind(&withdrawn).execute(&mut **tx).await?;
        if !released.is_empty() {
            sqlx::query("UPDATE credentials SET expiry_stage_notified = NULL WHERE id = ANY($1)")
                .bind(&released)
                .execute(&mut **tx)
                .await?;
        }
        tracing::info!("Withdrew {} announcement(s) the current deadlines no longer support", withdrawn.len());
        Ok(())
    }
}

fn micros(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(at.timestamp_micros()).unwrap_or(at)
}

fn detail(name: &str, stage: ExpiryStage, expires_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let days = ExpiryStage::days_remaining(expires_at, now);
    if stage == ExpiryStage::Expired {
        format!("{name} expired {} day(s) ago", days.abs())
    } else {
        format!("{name} expires in {days} day(s)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-08-10T09:00:00Z").unwrap().with_timezone(&Utc)
    }

    fn standing(stage: ExpiryStage, announced_days: i64, credential: Option<CredentialNow>) -> Standing {
        Standing {
            notification_id: Uuid::new_v4(),
            credential_id: Uuid::new_v4(),
            stage,
            announced_expiry: now() + Duration::days(announced_days),
            credential,
        }
    }

    fn live(days: i64) -> Option<CredentialNow> {
        Some(CredentialNow { enabled: true, expires_at: Some(now() + Duration::days(days)) })
    }

    const T: Thresholds = Thresholds { notice_days: 30, warning_days: 7 };

    #[test]
    fn leaves_a_standing_announcement_alone_while_it_is_still_true() {
        assert!(!superseded(&standing(ExpiryStage::Warning, 3, live(3)), T, now()));
    }

    #[test]
    fn withdraws_what_a_postponed_deadline_no_longer_supports() {
        let mut s = standing(ExpiryStage::Warning, 5, live(120));
        assert!(superseded(&s, T, now()));
        // The same date, but its stage moved on.
        s = standing(ExpiryStage::Notice, 3, live(3));
        assert!(superseded(&s, T, now()));
    }

    #[test]
    fn withdraws_for_a_disabled_or_missing_secret() {
        let disabled = Some(CredentialNow { enabled: false, expires_at: Some(now() + Duration::days(3)) });
        assert!(superseded(&standing(ExpiryStage::Warning, 3, disabled), T, now()));
        assert!(superseded(&standing(ExpiryStage::Warning, 3, None), T, now()));
    }

    #[test]
    fn the_warning_may_not_come_before_the_notice() {
        assert!(Thresholds::new(7, 30).is_err());
        assert_eq!(Thresholds::new(30, 7).unwrap(), T);
        assert_eq!(Thresholds::from_config(&janus_core::testing::config(&[]).notifications).unwrap(), T);
    }

    #[test]
    fn the_audit_detail_counts_days_either_side_of_the_date() {
        assert_eq!(detail("k", ExpiryStage::Warning, now() + Duration::days(5), now()), "k expires in 5 day(s)");
        assert_eq!(detail("k", ExpiryStage::Expired, now() - Duration::days(2), now()), "k expired 2 day(s) ago");
    }

    /// Mail leaves only after the announcements are committed, one message to the owner's address.
    #[tokio::test]
    async fn the_sweep_mails_the_owner_once_the_announcements_are_recorded() {
        use crate::notifications::mailer::tests::{Recorder, settings};
        use crate::notifications::mailer::{ExpiryMailer, MailSender};
        use std::sync::Arc;

        let Some(db) = janus_core::testing::TestDb::create().await else { return };
        let state = janus_core::testing::state(db.pool.clone());
        janus_core::auth::bootstrap::initialize(&state.db, &state.passwords, "Sturdy-Passw0rd", "ops@example.com")
            .await
            .unwrap();
        let provider = Uuid::new_v4();
        let credential = Uuid::new_v4();
        sqlx::query("INSERT INTO providers (id, name, slug, base_url, auth_type) VALUES ($1, 'Payments', 'payments', 'https://api.example.com', 'BEARER')")
            .bind(provider)
            .execute(&db.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO credentials (id, name, provider_id, auth_type, secret_path, owner_id, expires_at) \
             VALUES ($1, 'payments-live', $2, 'BEARER', 'janus/x', $3, now() + interval '2 days')",
        )
        .bind(credential)
        .bind(provider)
        .bind(Uuid::from_u128(1))
        .execute(&db.pool)
        .await
        .unwrap();

        let recorder = Arc::new(Recorder::default());
        let mailer =
            ExpiryMailer::new(Some(recorder.clone() as Arc<dyn MailSender>), settings(true, &[]), chrono_tz::Tz::UTC);
        let monitor = CredentialExpiryMonitor::new(db.pool.clone(), T, mailer);
        let raised = monitor.sweep(&state.audit).await.unwrap();
        assert_eq!(raised.len(), 1);
        {
            let sent = recorder.sent.lock().unwrap();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].to, ["ops@example.com"]);
            assert!(sent[0].subject.starts_with("[Janus] payments-live expires in"));
        }
        // Nothing new to say, nothing new to send.
        assert!(monitor.sweep(&state.audit).await.unwrap().is_empty());
        assert_eq!(recorder.sent.lock().unwrap().len(), 1);
        db.drop().await;
    }
}
