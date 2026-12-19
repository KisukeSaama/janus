//! `AppState`: everything a handler or a job can reach. Cheap to clone (one `Arc`).
//!
//! Module-specific state (the gateway's caches, the oauth token store…) is not a field here, so
//! that modules never edit core: a module creates it in its `init` and stores it with
//! [`Extensions::insert`]; its handlers read it back with `state.ext::<T>()`.

use std::any::{Any, TypeId};
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use dashmap::DashMap;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::audit::AuditService;
use crate::auth::applications::ApiKeyCache;
use crate::auth::bearer::{BearerAuthenticator, NoBearer};
use crate::auth::password::Passwords;
use crate::auth::session::SessionStore;
use crate::auth::throttle::AuthenticationThrottle;
use crate::config::Config;
use crate::events::{EventBus, RegistryEvent};
use crate::http::rate_limit::RateLimiter;
use crate::openbao::{OpenBaoClient, SecretDeletionQueue};

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

pub struct Inner {
    pub config: Arc<Config>,
    pub db: PgPool,
    /// A general outbound client (rustls, no redirects, the gateway's connect timeout). The gateway
    /// builds its own with its address checks; use this one for token endpoints, pings and mail
    /// relays only if they need nothing special.
    pub http: reqwest::Client,
    pub audit: AuditService,
    pub openbao: OpenBaoClient,
    pub secret_deletions: Arc<SecretDeletionQueue>,
    pub sessions: SessionStore,
    pub passwords: Passwords,
    pub throttle: AuthenticationThrottle,
    /// The per-address ceilings' buckets, kept apart from any policy bucket.
    pub client_limits: RateLimiter,
    pub api_keys: ApiKeyCache,
    pub events: EventBus,
    pub extensions: Extensions,
    pub shutdown: CancellationToken,
    bearer: OnceLock<Arc<dyn BearerAuthenticator>>,
}

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    /// Builds the state. Must run inside a tokio runtime (the audit writer starts here).
    pub fn new(config: Config, db: PgPool) -> anyhow::Result<Self> {
        Self::with_passwords(config, db, Passwords::default())
    }

    /// The same, with a chosen BCrypt cost (tests use 4).
    pub fn with_passwords(config: Config, db: PgPool, passwords: Passwords) -> anyhow::Result<Self> {
        let openbao = OpenBaoClient::new(&config.openbao)?;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(config.gateway.connect_timeout)
            .timeout(config.gateway.response_timeout)
            .build()?;
        let security = &config.security;
        let shutdown = CancellationToken::new();
        let inner = Arc::new(Inner {
            sessions: SessionStore::new(config.session.timeout, config.session.cookie_secure),
            throttle: AuthenticationThrottle::new(
                security.max_auth_failures,
                security.auth_failure_window,
                security.auth_block,
            ),
            audit: AuditService::new(db.clone(), shutdown.clone()),
            secret_deletions: Arc::new(SecretDeletionQueue::new(db.clone(), openbao.clone())),
            openbao,
            http,
            passwords,
            client_limits: RateLimiter::default(),
            api_keys: ApiKeyCache::default(),
            events: EventBus::default(),
            extensions: Extensions::default(),
            shutdown,
            bearer: OnceLock::new(),
            config: Arc::new(config),
            db,
        });
        // An application's key, owner or ownership changed: drop what the cache says about it.
        let weak = Arc::downgrade(&inner);
        inner.events.subscribe("api-key-cache", move |event| {
            let Some(inner) = weak.upgrade() else { return };
            match event {
                RegistryEvent::ApplicationChanged { application_id } => inner.api_keys.invalidate(*application_id),
                RegistryEvent::AccountChanged { .. } | RegistryEvent::RecordsTransferred { .. } => {
                    inner.api_keys.clear()
                }
                _ => {}
            }
        });
        // A credential or an API changed: whatever secret was read for it may be stale.
        let weak = Arc::downgrade(&inner);
        inner.events.subscribe("secret-cache", move |event| {
            let Some(inner) = weak.upgrade() else { return };
            if matches!(event, RegistryEvent::CredentialChanged { .. } | RegistryEvent::ProviderChanged { .. }) {
                inner.openbao.forget_secrets();
            }
        });
        Ok(Self(inner))
    }

    /// A module's own state, stored by its `init`. Panics if it was never stored: that is a wiring
    /// bug, found by the first test that calls the handler.
    pub fn ext<T: Send + Sync + 'static>(&self) -> Arc<T> {
        self.extensions.get::<T>().unwrap_or_else(|| {
            panic!("{} was not registered; call the module's init first", std::any::type_name::<T>())
        })
    }

    /// Installs the MCP bearer-token hook (once).
    pub fn set_bearer_authenticator(&self, authenticator: Arc<dyn BearerAuthenticator>) {
        if self.bearer.set(authenticator).is_err() {
            tracing::warn!("A bearer authenticator was already installed; the second one is ignored");
        }
    }

    pub fn bearer_authenticator(&self) -> Arc<dyn BearerAuthenticator> {
        self.bearer.get().cloned().unwrap_or_else(|| Arc::new(NoBearer))
    }
}

/// A type map of module state.
#[derive(Default)]
pub struct Extensions {
    map: DashMap<TypeId, Arc<dyn Any + Send + Sync>>,
}

impl Extensions {
    /// Stores `value` (replacing any earlier one of the same type) and returns it shared.
    pub fn insert<T: Send + Sync + 'static>(&self, value: T) -> Arc<T> {
        let shared = Arc::new(value);
        self.map.insert(TypeId::of::<T>(), shared.clone());
        shared
    }

    pub fn get<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.map.get(&TypeId::of::<T>()).and_then(|v| v.value().clone().downcast::<T>().ok())
    }
}
