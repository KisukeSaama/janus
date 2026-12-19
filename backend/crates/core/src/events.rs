//! In-process notifications between modules that may not depend on each other.
//!
//! In Java a service called the caches it invalidated directly (`ApiKeyCache.invalidate`,
//! `AuthorizationCache`, `TrafficPolicyRegistry`, `ResponseCache`, the token stores…). Here the
//! module that changed something publishes what changed, after its transaction committed, and the
//! modules holding derived state subscribe during their `init`. Delivery is synchronous: when
//! `publish` returns, every subscriber has dropped what it held, so the change takes effect on the
//! next request exactly as the README promises.
//!
//! Subscribers must be quick and must not block (they run on the publishing request).

use std::sync::{Arc, RwLock};

use uuid::Uuid;

/// Something whose derived state other modules may hold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegistryEvent {
    /// An application was updated, disabled, deleted, handed to another owner, or had its key
    /// rotated: verified keys, issued tokens and open streams it admitted must go.
    ApplicationChanged { application_id: Uuid },
    /// A provider (API) was created, updated or deleted: cached destinations, policies, buckets.
    ProviderChanged { provider_id: Uuid },
    /// Stored responses for one provider were purged on request.
    ProviderCachePurged { provider_id: Uuid },
    /// Every stored response was purged (`DELETE /api/admin/gateway/cache`).
    GatewayCachePurged,
    /// A credential was updated, disabled, deleted, authorised or had its consent withdrawn.
    CredentialChanged { credential_id: Uuid, provider_id: Option<Uuid> },
    /// A grant was created, updated or deleted.
    GrantChanged { grant_id: Uuid, application_id: Uuid, provider_id: Uuid },
    /// An account was disabled, deleted, or had its password or role changed: MCP tokens acting
    /// for it must stop working.
    AccountChanged { account_id: Uuid },
    /// Records changed owner (`RegistryTransfer`).
    RecordsTransferred { from_account: Uuid, to_account: Uuid },
    /// The deployment's settings changed.
    SettingsChanged,
}

type Subscriber = Arc<dyn Fn(&RegistryEvent) + Send + Sync>;

#[derive(Default)]
pub struct EventBus {
    subscribers: RwLock<Vec<(&'static str, Subscriber)>>,
}

impl EventBus {
    /// Registers `handler` under a name used in logs.
    pub fn subscribe(&self, name: &'static str, handler: impl Fn(&RegistryEvent) + Send + Sync + 'static) {
        self.subscribers.write().unwrap().push((name, Arc::new(handler)));
    }

    /// Delivers `event` to every subscriber before returning. A panicking subscriber is logged and
    /// does not stop the others.
    pub fn publish(&self, event: RegistryEvent) {
        let subscribers: Vec<_> = self.subscribers.read().unwrap().clone();
        for (name, handler) in subscribers {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(&event)));
            if result.is_err() {
                tracing::error!("Event subscriber {name} panicked on {event:?}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn every_subscriber_hears_every_event_synchronously() {
        let bus = EventBus::default();
        let seen = Arc::new(AtomicUsize::new(0));
        let s = seen.clone();
        bus.subscribe("count", move |_| {
            s.fetch_add(1, Ordering::SeqCst);
        });
        bus.subscribe("panics", |_| panic!("boom"));
        let s = seen.clone();
        bus.subscribe("count-again", move |e| {
            if matches!(e, RegistryEvent::GatewayCachePurged) {
                s.fetch_add(10, Ordering::SeqCst);
            }
        });
        bus.publish(RegistryEvent::GatewayCachePurged);
        assert_eq!(seen.load(Ordering::SeqCst), 11);
    }
}
