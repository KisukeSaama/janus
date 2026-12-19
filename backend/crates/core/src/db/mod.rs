//! The connection pool, the Flyway-compatible migration runner, and helpers for runtime queries.
//!
//! Conventions (see ARCHITECTURE.md): runtime `sqlx::query` / `query_as::<_, Row>` with
//! `#[derive(sqlx::FromRow)]` structs, never the `query!` macros; `TIMESTAMPTZ` ↔
//! `chrono::DateTime<Utc>`; Java enums stored as text implement [`pg_text_enum!`].

pub mod migrate;

use std::str::FromStr;

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

use crate::config::DatabaseConfig;

/// Opens the pool (`JANUS_DATABASE_POOL_SIZE`, 10 s to obtain a connection, like Hikari).
pub async fn connect(config: &DatabaseConfig) -> anyhow::Result<PgPool> {
    let options = PgConnectOptions::from_str(&config.url)?
        .username(&config.username)
        .password(&config.password)
        .options([("TimeZone", "UTC")]);
    let pool = PgPoolOptions::new()
        .max_connections(config.pool_size.max(1))
        .acquire_timeout(config.connect_timeout)
        .connect_with(options)
        .await?;
    Ok(pool)
}

/// Implements `sqlx::Type`, `Encode` and `Decode` for an enum stored as `VARCHAR`/`TEXT`, through
/// its `as_str()` and `FromStr` (which the enum must provide):
///
/// ```ignore
/// janus_core::pg_text_enum!(AuthType);
/// ```
#[macro_export]
macro_rules! pg_text_enum {
    ($ty:ty) => {
        impl ::sqlx::Type<::sqlx::Postgres> for $ty {
            fn type_info() -> ::sqlx::postgres::PgTypeInfo {
                <String as ::sqlx::Type<::sqlx::Postgres>>::type_info()
            }
            fn compatible(ty: &::sqlx::postgres::PgTypeInfo) -> bool {
                <String as ::sqlx::Type<::sqlx::Postgres>>::compatible(ty)
            }
        }
        impl<'r> ::sqlx::Decode<'r, ::sqlx::Postgres> for $ty {
            fn decode(value: ::sqlx::postgres::PgValueRef<'r>) -> Result<Self, ::sqlx::error::BoxDynError> {
                let raw = <&str as ::sqlx::Decode<::sqlx::Postgres>>::decode(value)?;
                <$ty as ::std::str::FromStr>::from_str(raw)
                    .map_err(|_| format!("unknown {} value {:?}", stringify!($ty), raw).into())
            }
        }
        impl<'q> ::sqlx::Encode<'q, ::sqlx::Postgres> for $ty {
            fn encode_by_ref(
                &self,
                buf: &mut ::sqlx::postgres::PgArgumentBuffer,
            ) -> Result<::sqlx::encode::IsNull, ::sqlx::error::BoxDynError> {
                <&str as ::sqlx::Encode<::sqlx::Postgres>>::encode(self.as_str(), buf)
            }
        }
    };
}
