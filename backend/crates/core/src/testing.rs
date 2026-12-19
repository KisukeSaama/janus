//! Helpers for tests in every crate.
//!
//! ```ignore
//! #[tokio::test]
//! async fn lists_grants() {
//!     let Some(db) = janus_core::testing::TestDb::create().await else { return };   // skipped without a DB
//!     let state = janus_core::testing::state(db.pool.clone());
//!     …
//!     db.drop().await;
//! }
//! ```
//!
//! [`TestDb::create`] reads `JANUS_TEST_DATABASE_URL` (set by `scripts/cargo.sh` when
//! `scripts/test-db.sh start` is running), creates a database of its own on that server, migrates
//! it and returns it; without the variable it returns `None` and the test should return early.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};
use std::str::FromStr;

use crate::auth::password::Passwords;
use crate::config::{Config, Source};
use crate::state::AppState;

/// A configuration with every default, plus `vars`.
pub fn config(vars: &[(&str, &str)]) -> Config {
    Config::load(&Source::from_map(vars.iter().copied())).expect("test configuration")
}

/// State over `pool` with defaults and BCrypt cost 4.
pub fn state(pool: PgPool) -> AppState {
    state_with(config(&[]), pool)
}

pub fn state_with(config: Config, pool: PgPool) -> AppState {
    AppState::with_passwords(config, pool, Passwords::new(4)).expect("state")
}

/// A pool that never connects, for tests that do not touch the database.
pub fn lazy_pool() -> PgPool {
    PgPoolOptions::new().connect_lazy("postgres://janus:janus@127.0.0.1:1/none").expect("lazy pool")
}

pub struct TestDb {
    pub pool: PgPool,
    pub name: String,
    admin_url: String,
}

impl TestDb {
    /// A fresh, migrated database, or `None` when `JANUS_TEST_DATABASE_URL` is unset.
    pub async fn create() -> Option<Self> {
        let db = Self::create_empty().await?;
        crate::db::migrate::run(&db.pool).await.expect("migrations");
        Some(db)
    }

    /// A fresh database with nothing in it.
    pub async fn create_empty() -> Option<Self> {
        let admin_url = std::env::var("JANUS_TEST_DATABASE_URL").ok()?;
        let name = format!("janus_test_{}", uuid::Uuid::new_v4().simple());
        let mut admin = PgConnection::connect(&admin_url).await.expect("test database server");
        sqlx::raw_sql(&format!("CREATE DATABASE {name}")).execute(&mut admin).await.expect("create database");
        admin.close().await.ok();
        let options = PgConnectOptions::from_str(&admin_url).expect("url").database(&name);
        let pool = PgPoolOptions::new().max_connections(5).connect_with(options).await.expect("connect");
        Some(Self { pool, name, admin_url })
    }

    /// Drops the database. Call at the end of the test (a leaked one disappears with the container).
    pub async fn drop(self) {
        self.pool.close().await;
        if let Ok(mut admin) = PgConnection::connect(&self.admin_url).await {
            let _ =
                sqlx::raw_sql(&format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name)).execute(&mut admin).await;
        }
    }
}
