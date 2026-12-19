//! How `DELETE /api/admin/providers/{id}/cache` learns how many stored responses it dropped.
//!
//! The response store lives in the gateway crate, and the providers crate may not depend on it. An
//! event cannot answer back, and the endpoint answers `{"purged": n}` (`TrafficPolicyRegistry
//! .forgetProvider` returned that count in Java). So the gateway installs a purger in its `init`:
//!
//! ```ignore
//! ctx.state.extensions.insert(ProviderCachePurger::new(move |provider_id| traffic.forget_provider(provider_id)));
//! ```
//!
//! The providers crate calls it when it is installed (0 otherwise), then publishes
//! `RegistryEvent::ProviderCachePurged` for anything else that holds per-provider state. A gateway
//! that also purges on that event finds nothing left, so doing both is harmless.

use uuid::Uuid;

type Purge = dyn Fn(Uuid) -> usize + Send + Sync;

/// Forgets everything held for one provider and says how many stored responses went with it.
pub struct ProviderCachePurger(Box<Purge>);

impl ProviderCachePurger {
    pub fn new(purge: impl Fn(Uuid) -> usize + Send + Sync + 'static) -> Self {
        Self(Box::new(purge))
    }

    /// Runs the purge for `provider_id`; returns how many stored responses were dropped.
    pub fn purge(&self, provider_id: Uuid) -> usize {
        (self.0)(provider_id)
    }
}
