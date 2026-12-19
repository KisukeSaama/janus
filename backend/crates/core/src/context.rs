//! What the current request is, readable from anywhere below the correlation layer.
//!
//! Spring kept the correlation identifier in the logging MDC (a thread local); here it is a tokio
//! task-local set by [`crate::http::correlation`] around the whole request. [`correlation_id`] reads
//! it, so an [`crate::error::ApiError`], an audit record or a log line can carry it without being
//! handed it.
//!
//! A task-local does not follow `tokio::spawn`. Work that leaves the request task either captures
//! `correlation_id()` first (the audit writer does) or is spawned with [`spawn`], which carries the
//! context over.

use std::future::Future;
use std::sync::Arc;

use tokio::task::JoinHandle;

/// The request currently being served.
#[derive(Clone, Debug)]
pub struct RequestContext {
    pub correlation_id: Arc<str>,
    /// The raw request path (no query), what Spring's `getRequestURI()` returned.
    pub path: Arc<str>,
}

tokio::task_local! {
    static CONTEXT: RequestContext;
}

/// Runs `fut` with `ctx` as the current request.
pub async fn scope<F: Future>(ctx: RequestContext, fut: F) -> F::Output {
    CONTEXT.scope(ctx, fut).await
}

/// The current request, when there is one.
pub fn current() -> Option<RequestContext> {
    CONTEXT.try_with(Clone::clone).ok()
}

/// The current request's correlation identifier, or a fresh one outside a request — the same rule
/// as `CorrelationIdFilter.current()`.
pub fn correlation_id() -> String {
    CONTEXT
        .try_with(|c| c.correlation_id.to_string())
        .unwrap_or_else(|_| uuid::Uuid::new_v4().to_string())
}

/// The current request path, when there is a request.
pub fn request_path() -> Option<String> {
    CONTEXT.try_with(|c| c.path.to_string()).ok()
}

/// `tokio::spawn`, carrying the current request context into the new task.
pub fn spawn<F>(fut: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match current() {
        Some(ctx) => tokio::spawn(CONTEXT.scope(ctx, fut)),
        None => tokio::spawn(fut),
    }
}
