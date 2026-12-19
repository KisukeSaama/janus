//! The audit journal's read side (list, CSV export, retention sweep) and expiry notifications (monitor, feed, mailer).
//!
//! Ported from `io.janus.audit (AuditAdminController, AuditCsv, AuditRetentionSweep), io.janus.notifications`. Routes use the Spring controllers' absolute paths; the server merges
//! this router with every other module's and applies the security chain by path. The audit writer
//! is core's (`janus_core::audit`).

pub mod csv;
pub mod journal;
pub mod notifications;
pub mod retention;

use std::sync::Arc;

use axum::Router;
use axum::routing::{delete, get, post};
use janus_core::module::ModuleContext;
use janus_core::state::AppState;

use notifications::mailer::ExpiryMailer;
use notifications::monitor::{CredentialExpiryMonitor, Thresholds};
use retention::Retention;

/// Every route this module answers.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/audit-events", get(journal::list))
        .route("/api/admin/audit-events/export", get(journal::export))
        .route("/api/admin/audit-events/summary", get(journal::summarize))
        .route("/api/admin/notifications", get(notifications::list_handler))
        .route("/api/admin/notifications/read", post(notifications::mark_all_read_handler))
        .route("/api/admin/notifications/{id}/read", post(notifications::mark_read_handler))
        .route("/api/admin/notifications/{id}", delete(notifications::dismiss_handler))
}

/// Registers the two daily jobs. Settings a Java record would have refused at startup are refused
/// here, which stops startup the same way.
pub fn init(ctx: &mut ModuleContext) -> anyhow::Result<()> {
    let config = ctx.state.config.clone();

    let retention = Retention::from_config(&config.audit)?;
    let state = ctx.state.clone();
    ctx.scheduler.cron("audit-retention-sweep", config.audit.sweep_cron.clone(), move || {
        let state = state.clone();
        async move {
            retention::trim(&state.db, retention, chrono::Utc::now()).await?;
            Ok(())
        }
    });

    let thresholds = Thresholds::from_config(&config.notifications)?;
    let mailer = ExpiryMailer::from_config(
        config.mail.as_ref(),
        config.notifications.email.clone(),
        config.notifications.check_cron.zone(),
    )?;
    let monitor = Arc::new(CredentialExpiryMonitor::new(ctx.state.db.clone(), thresholds, mailer));
    ctx.state.extensions.insert(monitor.clone());
    let state = ctx.state.clone();
    ctx.scheduler.cron("credential-expiry-monitor", config.notifications.check_cron.clone(), move || {
        let state = state.clone();
        let monitor = monitor.clone();
        async move {
            monitor.sweep(&state.audit).await?;
            Ok(())
        }
    });
    Ok(())
}
