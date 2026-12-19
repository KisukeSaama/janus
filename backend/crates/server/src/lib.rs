//! Wires every module, its jobs and the embedded console into one application.

pub mod console;
pub mod healthcheck;

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::Context;
use axum::Router;
use janus_core::config::Config;
use janus_core::module::ModuleContext;
use janus_core::scheduler::Scheduler;
use janus_core::state::AppState;

/// Every module's routes, merged. Paths are absolute, so the order does not matter; a route
/// declared twice panics at startup (and in the tests).
pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(janus_accounts::routes())
        .merge(janus_registry::routes())
        .merge(janus_providers::routes())
        .merge(janus_audit::routes())
        .merge(janus_oauth::routes())
        .merge(janus_gateway::routes())
}

/// Runs every module's `init`.
pub fn init_modules(ctx: &mut ModuleContext) -> anyhow::Result<()> {
    janus_accounts::init(ctx).context("accounts")?;
    janus_registry::init(ctx).context("registry")?;
    janus_providers::init(ctx).context("providers")?;
    janus_audit::init(ctx).context("audit")?;
    janus_oauth::init(ctx).context("oauth")?;
    janus_gateway::init(ctx).context("gateway")?;
    Ok(())
}

/// Core's own housekeeping: session expiry, the vault token, queued vault deletions.
pub fn core_jobs(state: &AppState, scheduler: &mut Scheduler) {
    let s = state.clone();
    scheduler.fixed_delay("console-session-sweep", Duration::from_secs(60), Duration::from_secs(60), move || {
        let s = s.clone();
        async move {
            s.sessions.sweep();
            Ok(())
        }
    });
    let s = state.clone();
    let openbao = &state.config.openbao;
    scheduler.fixed_delay(
        "openbao-token-renewal",
        openbao.token_renewal_initial_delay,
        openbao.token_renewal_interval,
        move || {
            let s = s.clone();
            async move {
                janus_core::openbao::renew_token(&s.openbao).await;
                Ok(())
            }
        },
    );
    let s = state.clone();
    scheduler.fixed_delay("openbao-secret-deletion", Duration::ZERO, openbao.secret_deletion_retry, move || {
        let s = s.clone();
        async move { Ok(s.secret_deletions.retry_pending().await?) }
    });
}

/// The whole application over `state`, with the embedded console.
pub fn app(state: AppState) -> Router {
    janus_core::http::app(state, routes(), Some(console::router()))
}

/// Starts Janus: configuration, logging, database, migrations, bootstrap account, modules, jobs,
/// then serves until SIGTERM / Ctrl-C.
pub async fn run() -> anyhow::Result<()> {
    let config = Config::from_env()?;
    janus_core::logging::init(&config.logging);
    tracing::info!(profiles = ?config.profiles, "Starting Janus");

    let pool = janus_core::db::connect(&config.database).await.context("connecting to PostgreSQL")?;
    janus_core::db::migrate::run(&pool).await.context("migrating the schema")?;
    let state = AppState::new(config, pool)?;
    janus_core::auth::bootstrap::initialize(
        &state.db,
        &state.passwords,
        &state.config.admin.password,
        &state.config.admin.email,
    )
    .await
    .context("initialising the bootstrap account")?;

    let mut scheduler = Scheduler::new(state.shutdown.clone());
    core_jobs(&state, &mut scheduler);
    init_modules(&mut ModuleContext { state: state.clone(), scheduler: &mut scheduler })?;
    let jobs = scheduler.start();
    if !console::is_embedded() {
        tracing::warn!("This binary carries no console build; / answers with a placeholder page");
    }

    let bind = state.config.server.bind;
    let listener = tokio::net::TcpListener::bind(bind).await.with_context(|| format!("binding {bind}"))?;
    tracing::info!("Janus listening on {bind}");
    let app = app(state.clone()).into_make_service_with_connect_info::<SocketAddr>();

    let shutdown = state.shutdown.clone();
    let graceful = state.config.server.graceful_shutdown;
    let timeout = state.config.server.shutdown_timeout;
    let server = tokio::spawn(async move {
        axum::serve(listener, app).with_graceful_shutdown(async move { shutdown.cancelled().await }).await
    });

    wait_for_signal().await;
    tracing::info!("Shutting down");
    state.shutdown.cancel();
    if graceful {
        match tokio::time::timeout(timeout, server).await {
            Ok(result) => result??,
            Err(_) => tracing::warn!("In-flight requests did not finish within {timeout:?}; stopping anyway"),
        }
    } else {
        server.abort();
    }
    for job in jobs {
        job.abort();
    }
    state.audit.drain().await;
    state.db.close().await;
    tracing::info!("Janus stopped");
    Ok(())
}

async fn wait_for_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
