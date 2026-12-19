//! Hands the access token obtained when somebody connects an account (registry crate) to the
//! gateway's upstream token cache, so the first proxied call after consent does not pay a refresh
//! round trip. Java put it in `UpstreamTokenCache` directly; here the gateway installs a seeder in
//! its `init`:
//!
//! ```ignore
//! ctx.state.extensions.insert(UpstreamTokenSeeder::new(move |seed| tokens.seed(seed)));
//! ```
//!
//! The registry calls it after the connection is committed, when installed; without it nothing is
//! cached and the gateway refreshes on first use, which is still correct.

use std::time::Duration;

use uuid::Uuid;

/// An access token freshly obtained for one credential.
pub struct UpstreamTokenSeed {
    pub credential_id: Uuid,
    pub access_token: String,
    /// `expires_in` as the token endpoint stated it, when it did.
    pub expires_in: Option<Duration>,
    pub token_type: Option<String>,
}

type Seed = dyn Fn(UpstreamTokenSeed) + Send + Sync;

pub struct UpstreamTokenSeeder(Box<Seed>);

impl UpstreamTokenSeeder {
    pub fn new(seed: impl Fn(UpstreamTokenSeed) + Send + Sync + 'static) -> Self {
        Self(Box::new(seed))
    }

    pub fn seed(&self, token: UpstreamTokenSeed) {
        (self.0)(token)
    }
}
