//! Where credential material is read from: OpenBao in a deployment, a map in tests.

use dashmap::DashMap;
use futures::future::BoxFuture;
use janus_core::openbao::{OpenBaoClient, OpenBaoError};

use crate::failure::Failure;

pub trait SecretStore: Send + Sync + 'static {
    fn read<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<String, Failure>>;
    fn write<'a>(&'a self, path: &'a str, value: &'a str) -> BoxFuture<'a, Result<(), Failure>>;
}

fn failure(err: OpenBaoError) -> Failure {
    match err {
        OpenBaoError::Unavailable(message) => Failure::SecretStore(message),
        other => Failure::internal(other),
    }
}

pub struct OpenBaoSecrets(pub OpenBaoClient);

impl SecretStore for OpenBaoSecrets {
    fn read<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<String, Failure>> {
        Box::pin(async move { self.0.read_cached(path).await.map_err(failure) })
    }

    fn write<'a>(&'a self, path: &'a str, value: &'a str) -> BoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move { self.0.write(path, value).await.map_err(failure) })
    }
}

/// Secrets held in memory, for tests. A path never written reads as a missing secret.
#[derive(Default)]
pub struct MemorySecrets {
    pub values: DashMap<String, String>,
    /// When set, every read fails as an unavailable vault would.
    pub unavailable: std::sync::atomic::AtomicBool,
}

impl MemorySecrets {
    pub fn with(pairs: &[(&str, &str)]) -> Self {
        let secrets = Self::default();
        for (path, value) in pairs {
            secrets.values.insert(path.to_string(), value.to_string());
        }
        secrets
    }
}

impl SecretStore for MemorySecrets {
    fn read<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<String, Failure>> {
        Box::pin(async move {
            if self.unavailable.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(Failure::SecretStore("unavailable".into()));
            }
            self.values.get(path).map(|v| v.clone()).ok_or_else(|| Failure::internal(OpenBaoError::Missing))
        })
    }

    fn write<'a>(&'a self, path: &'a str, value: &'a str) -> BoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            self.values.insert(path.to_string(), value.to_string());
            Ok(())
        })
    }
}
