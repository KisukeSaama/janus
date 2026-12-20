//! Turning a login into a [`ConsoleUser`] (`AccountUserDetailsService` + `DaoAuthenticationProvider`
//! with the caching `AdminPasswordEncoder`). Shared by the sign-in endpoint and HTTP Basic.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::password::Passwords;
use super::{AccountRole, ConsoleUser, normalise_username};

/// The columns authentication needs from `accounts`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AccountCredentials {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub password_hash: String,
    pub role: AccountRole,
    pub enabled: bool,
}

impl AccountCredentials {
    pub fn principal(&self) -> ConsoleUser {
        ConsoleUser {
            id: self.id,
            username: self.username.clone(),
            display_name: self.display_name.clone(),
            role: self.role,
            assistant: None,
            session_id: None,
            acting: None,
        }
    }
}

pub async fn find_by_username(db: &PgPool, username: &str) -> Result<Option<AccountCredentials>, sqlx::Error> {
    sqlx::query_as::<_, AccountCredentials>(
        "SELECT id, username, display_name, password_hash, role, enabled FROM accounts WHERE username = $1",
    )
    .bind(normalise_username(username))
    .fetch_optional(db)
    .await
}

pub async fn find_by_id(db: &PgPool, id: Uuid) -> Result<Option<AccountCredentials>, sqlx::Error> {
    sqlx::query_as::<_, AccountCredentials>(
        "SELECT id, username, display_name, password_hash, role, enabled FROM accounts WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Checks a console login. Unknown, disabled and wrong password are one answer (`None`), and an
/// unknown login still pays a comparison. A disabled account is refused before the password is
/// compared, as Spring's pre-authentication checks do.
pub async fn authenticate(
    db: &PgPool,
    passwords: &Passwords,
    username: &str,
    password: &str,
) -> Result<Option<ConsoleUser>, sqlx::Error> {
    let Some(account) = find_by_username(db, username).await? else {
        passwords.verify_decoy(password).await;
        return Ok(None);
    };
    if !account.enabled {
        return Ok(None);
    }
    if !passwords.verify_console(password, &account.password_hash).await {
        return Ok(None);
    }
    Ok(Some(account.principal()))
}

/// `AccountRepository.markSignedIn`: a targeted update that leaves `updated_at` alone.
pub async fn mark_signed_in(db: &PgPool, id: Uuid, at: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE accounts SET last_signed_in_at = $2 WHERE id = $1").bind(id).bind(at).execute(db).await?;
    Ok(())
}
