//! The contract every module crate fulfils, so the server can wire them without knowing them.
//!
//! ```ignore
//! // crates/<module>/src/lib.rs
//! pub fn routes() -> Router<AppState> {
//!     Router::new().route("/api/admin/grants", get(list).post(create))   // absolute paths
//! }
//!
//! pub fn init(ctx: &mut ModuleContext) -> anyhow::Result<()> {
//!     let caches = ctx.state.extensions.insert(MyCaches::new(&ctx.state.config));
//!     ctx.state.events.subscribe("grants-cache", move |e| caches.on_event(e));
//!     ctx.scheduler.fixed_delay("my-sweep", Duration::ZERO, Duration::from_secs(60), …);
//!     Ok(())
//! }
//! ```
//!
//! Routes use the same absolute paths as the Spring controllers; the server merges every module's
//! router and [`crate::http::app`] applies the security chain chosen by path, as Spring's
//! `securityMatcher`s did. `init` runs once at startup, after migrations and before serving.

use crate::scheduler::Scheduler;
use crate::state::AppState;

pub struct ModuleContext<'a> {
    pub state: AppState,
    pub scheduler: &'a mut Scheduler,
}
