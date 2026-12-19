//! Gives the bootstrap account its password, once (`BootstrapAccountInitializer.java`).
//!
//! V7 inserts the row with the unmatchable hash `!`; the first start replaces it with the hash of
//! `JANUS_ADMIN_PASSWORD`, which is never read again afterwards. Until somebody sets a real
//! address, `JANUS_ADMIN_EMAIL` replaces the migration's `admin@localhost`; and the account carries
//! the reserved username `kisuke`.

use anyhow::bail;
use sqlx::PgPool;

use super::password::Passwords;
use super::policy::check_password;
use super::{BOOTSTRAP_HASH, BOOTSTRAP_ID, BOOTSTRAP_USERNAME};

/// What the migration inserts. An address nobody reads.
pub const PLACEHOLDER_EMAIL: &str = "admin@localhost";

#[derive(sqlx::FromRow)]
struct Row {
    username: String,
    display_name: String,
    email: String,
    password_hash: String,
}

/// Returns whether the password was set by this run.
pub async fn initialize(db: &PgPool, passwords: &Passwords, password: &str, email: &str) -> anyhow::Result<bool> {
    let email = email.trim();
    let mut tx = db.begin().await?;
    let Some(mut row) = sqlx::query_as::<_, Row>(
        "SELECT username, display_name, email, password_hash FROM accounts WHERE id = $1 FOR UPDATE",
    )
    .bind(BOOTSTRAP_ID)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    let mut dirty = false;

    if !email.is_empty() && email != row.email {
        if row.email != PLACEHOLDER_EMAIL {
            tracing::debug!(
                "The bootstrap account already has an address of its own; janus.admin.email is not applied"
            );
        } else {
            let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE email = $1)")
                .bind(email)
                .fetch_one(&mut *tx)
                .await?;
            if taken {
                tracing::warn!(
                    "janus.admin.email is '{email}', which another account already uses; it was not applied"
                );
            } else {
                row.email = email.to_string();
                dirty = true;
                tracing::info!("The bootstrap administrator will receive expiry notices at {email}");
            }
        }
    }

    if row.username != BOOTSTRAP_USERNAME {
        let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE username = $1)")
            .bind(BOOTSTRAP_USERNAME)
            .fetch_one(&mut *tx)
            .await?;
        if taken {
            bail!(
                "The username '{BOOTSTRAP_USERNAME}' is reserved for the bootstrap super-administrator but another account already uses it"
            );
        }
        if row.username == row.display_name {
            row.display_name = BOOTSTRAP_USERNAME.to_string();
        }
        row.username = BOOTSTRAP_USERNAME.to_string();
        dirty = true;
    }

    let awaiting = row.password_hash == BOOTSTRAP_HASH;
    if awaiting {
        if let Err(reason) = check_password(BOOTSTRAP_USERNAME, password) {
            tracing::warn!(
                "The bootstrap administrator password is weak ({reason}). Change it from the console before this deployment holds anything real."
            );
        }
        row.password_hash = passwords.hash(password).await?;
    }

    if dirty || awaiting {
        sqlx::query(
            "UPDATE accounts SET username = $2, display_name = $3, email = $4, password_hash = $5, \
             password_changed_at = CASE WHEN $6 THEN now() ELSE password_changed_at END, updated_at = now() \
             WHERE id = $1",
        )
        .bind(BOOTSTRAP_ID)
        .bind(&row.username)
        .bind(&row.display_name)
        .bind(&row.email)
        .bind(&row.password_hash)
        .bind(awaiting)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    if awaiting {
        tracing::info!(
            "Bootstrap administrator '{}' is ready; janus.admin.password will not be read again",
            row.username
        );
    }
    Ok(awaiting)
}
