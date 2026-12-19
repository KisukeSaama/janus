//! `/api/admin/accounts` (`AccountAdminController`, `AccountService`, `RegistryTransfer`): the people
//! who may sign in, and what each of them is.
//!
//! The rule the module turns on: an administrator appoints, a super administrator arbitrates. An
//! ADMIN creates accounts and may appoint another administrator, but cannot edit or remove one.
//! Only a SUPER_ADMIN manages administrators, and only a SUPER_ADMIN can make another. Two further
//! invariants hold over the whole table: the deployment always keeps an enabled super administrator,
//! and nobody removes or disables their own account.
//!
//! The route table already restricts every path here to administrators; what is checked below is
//! what `AccountService` checked, and its refusals are 400 `bad_request` like Java's
//! `IllegalArgumentException`.

use std::sync::LazyLock;

use axum::extract::State;
use chrono::{DateTime, Utc};
use janus_core::auth::{normalise_username, policy};
use janus_core::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

pub const MIN_USERNAME_LENGTH: usize = 6;

const USERNAME_PATTERN: &str = "[a-z0-9][a-z0-9._-]{0,58}[a-z0-9]";
static USERNAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^(?:{USERNAME_PATTERN})$")).unwrap());

const COLUMNS: &str = "id, username, display_name, email, password_hash, role, enabled, password_changed_at, \
                       last_signed_in_at, created_at, updated_at";

/// A row of `accounts` (`Account.java`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Account {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: String,
    pub password_hash: String,
    pub role: AccountRole,
    pub enabled: bool,
    pub password_changed_at: DateTime<Utc>,
    pub last_signed_in_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A person as the console sees them. There is no field for the password, in any shape.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountResponse {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: String,
    pub role: AccountRole,
    pub enabled: bool,
    #[serde(with = "janus_core::json::instant")]
    pub password_changed_at: DateTime<Utc>,
    #[serde(
        with = "janus_core::json::instant_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_signed_in_at: Option<DateTime<Utc>>,
    #[serde(with = "janus_core::json::instant")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    pub updated_at: DateTime<Utc>,
}

impl From<Account> for AccountResponse {
    fn from(a: Account) -> Self {
        Self {
            id: a.id,
            username: a.username,
            display_name: a.display_name,
            email: a.email,
            role: a.role,
            enabled: a.enabled,
            password_changed_at: a.password_changed_at,
            last_signed_in_at: a.last_signed_in_at,
            created_at: a.created_at,
            updated_at: a.updated_at,
        }
    }
}

/// What an administrator may state about a person (`AccountRequest.java`).
///
/// `username` is set once and ignored by updates. `password` is optional on update, where blank
/// means "leave it alone". `currentPassword` is required only when somebody changes their own.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountRequest {
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub email: Option<String>,
    pub password: Option<String>,
    pub role: Option<AccountRole>,
    pub enabled: bool,
    pub current_password: Option<String>,
}

/// A request after the compact constructor's normalisation and Bean Validation.
#[derive(Debug, Clone)]
pub struct ValidRequest {
    pub username: String,
    pub display_name: String,
    pub email: String,
    pub password: Option<String>,
    pub role: AccountRole,
    pub enabled: bool,
    pub current_password: Option<String>,
}

impl AccountRequest {
    /// The record's compact constructor (lower-cased login and address, trimmed display name),
    /// then its constraints, answered all at once as 400 `validation_failed`.
    pub fn validate(self) -> ApiResult<ValidRequest> {
        let username = self.username.as_deref().map(normalise_username);
        let display_name = self.display_name.as_deref().map(|d| d.trim().to_string());
        let email = self.email.as_deref().map(|e| e.trim().to_lowercase());

        let mut v = Validator::new();
        v.not_blank("username", username.as_deref())
            .size("username", username.as_deref(), 0, 60)
            .pattern("username", username.as_deref(), &USERNAME, USERNAME_PATTERN);
        v.not_blank("displayName", display_name.as_deref())
            .size("displayName", display_name.as_deref(), 0, 120)
            .check(
                "displayName",
                !display_name
                    .as_deref()
                    .is_some_and(|d| d.chars().any(|c| c.is_ascii_control())),
                "must not contain control characters",
            );
        v.not_blank("email", email.as_deref())
            .email("email", email.as_deref())
            .size("email", email.as_deref(), 0, 200);
        v.size("password", self.password.as_deref(), 0, 200);
        v.not_null("role", &self.role);
        v.size("currentPassword", self.current_password.as_deref(), 0, 200);
        v.finish()?;

        Ok(ValidRequest {
            username: username.unwrap_or_default(),
            display_name: display_name.unwrap_or_default(),
            email: email.unwrap_or_default(),
            password: self.password,
            role: self.role.unwrap_or(AccountRole::User),
            enabled: self.enabled,
            current_password: self.current_password,
        })
    }
}

/// What somebody holds, in the words the console uses for them (`RegistryTransfer.Holdings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Holdings {
    pub services: i64,
    pub apis: i64,
}

impl Holdings {
    pub fn any(&self) -> bool {
        self.services > 0 || self.apis > 0
    }

    pub fn describe(&self) -> String {
        format!("{} service(s) and {} API(s)", self.services, self.apis)
    }
}

#[derive(Debug, Deserialize)]
pub struct TransferQuery {
    to: Uuid,
}

// --- who may act on whom ------------------------------------------------------------------------

/// Whether the caller may act on this account at all. A person always manages their own; beyond
/// that, an administrator reaches ordinary accounts and a super administrator reaches everyone.
pub fn guard_management(
    caller: &ConsoleUser,
    target_id: Uuid,
    target_role: AccountRole,
) -> ApiResult<()> {
    if target_id == caller.id
        || caller.role == AccountRole::SuperAdmin
        || (caller.role == AccountRole::Admin && target_role == AccountRole::User)
    {
        return Ok(());
    }
    Err(ApiError::bad_request(
        "Only a super administrator manages administrator accounts",
    ))
}

/// Which roles the caller may hand out. Appointing a peer is allowed; appointing an arbiter is not.
pub fn guard_appointment(caller: &ConsoleUser, role: AccountRole) -> ApiResult<()> {
    if caller.role == AccountRole::SuperAdmin
        || (caller.role == AccountRole::Admin && role != AccountRole::SuperAdmin)
    {
        return Ok(());
    }
    Err(ApiError::bad_request(
        "Only a super administrator appoints a super administrator",
    ))
}

// --- handlers -----------------------------------------------------------------------------------

pub async fn list(
    State(state): State<AppState>,
    _user: ConsoleUser,
) -> ApiResult<ApiJson<Vec<AccountResponse>>> {
    let rows =
        sqlx::query_as::<_, Account>(&format!("SELECT {COLUMNS} FROM accounts ORDER BY username"))
            .fetch_all(&state.db)
            .await?;
    Ok(ApiJson(
        rows.into_iter().map(AccountResponse::from).collect(),
    ))
}

pub async fn create(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiJson(request): ApiJson<AccountRequest>,
) -> ApiResult<ApiJson<AccountResponse>> {
    let request = request.validate()?;
    guard_appointment(&user, request.role)?;
    if request.username.encode_utf16().count() < MIN_USERNAME_LENGTH {
        return Err(ApiError::bad_request(format!(
            "A username must be at least {MIN_USERNAME_LENGTH} characters"
        )));
    }
    if exists(&state, "username", &request.username).await? {
        return Err(ApiError::bad_request("That username is already taken"));
    }
    if exists(&state, "email", &request.email).await? {
        return Err(ApiError::bad_request(
            "That email address is already registered",
        ));
    }
    let password = request.password.as_deref().unwrap_or("");
    policy::require_acceptable(&request.username, password)?;
    let hash = encode(&state, password).await?;

    let mut tx = state.db.begin().await?;
    let account = sqlx::query_as::<_, Account>(&format!(
        "INSERT INTO accounts (id, username, display_name, email, password_hash, role, enabled) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING {COLUMNS}"
    ))
    .bind(Uuid::new_v4())
    .bind(&request.username)
    .bind(&request.display_name)
    .bind(&request.email)
    .bind(&hash)
    .bind(request.role)
    .bind(request.enabled)
    .fetch_one(&mut *tx)
    .await?;
    state
        .audit
        .record_admin(
            Some(&user),
            AuditAction::AccountCreated,
            None,
            Some(&account.username),
        )
        .await?;
    tx.commit().await?;
    Ok(ApiJson(account.into()))
}

/// Applies everything the caller may change about a person. The username in the request is
/// ignored, and a blank password leaves the current one in place.
pub async fn update(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<AccountRequest>,
) -> ApiResult<ApiJson<AccountResponse>> {
    let request = request.validate()?;
    let mut tx = state.db.begin().await?;
    let account = require(&mut tx, id).await?;
    guard_management(&user, account.id, account.role)?;
    let role_changed = account.role != request.role;
    if role_changed {
        guard_appointment(&user, request.role)?;
    }

    let losing_last_super_admin = account.role == AccountRole::SuperAdmin
        && (request.role != AccountRole::SuperAdmin || !request.enabled)
        && is_last_enabled_super_admin(&mut tx, &account).await?;
    if losing_last_super_admin {
        return Err(ApiError::bad_request(
            "This is the last super administrator; appoint another one before changing this account",
        ));
    }
    if !request.enabled && account.id == user.id {
        return Err(ApiError::bad_request("An account cannot disable itself"));
    }
    if account.email != request.email && exists_in(&mut tx, "email", &request.email).await? {
        return Err(ApiError::bad_request(
            "That email address is already registered",
        ));
    }

    let new_password = request.password.as_deref().filter(|p| !p.trim().is_empty());
    let new_hash = match new_password {
        None => None,
        Some(password) => {
            // Changing your own means proving you know the current one: a session left open on an
            // unattended screen must not be enough to replace the password that opened it. An
            // administrator resetting somebody else's cannot supply it and is not asked to.
            if account.id == user.id {
                let proven = match request.current_password.as_deref() {
                    Some(current) => {
                        state
                            .passwords
                            .verify(current, &account.password_hash)
                            .await
                    }
                    None => false,
                };
                if !proven {
                    return Err(ApiError::bad_request(
                        "The current password is required to change it",
                    ));
                }
            }
            policy::require_acceptable(&account.username, password)?;
            Some(encode(&state, password).await?)
        }
    };

    let disabled = account.enabled && !request.enabled;
    // Hibernate writes the row (and its @PreUpdate stamp) only when something actually changed.
    let changed = account.display_name != request.display_name
        || account.email != request.email
        || account.enabled != request.enabled
        || role_changed
        || new_hash.is_some();
    let updated = sqlx::query_as::<_, Account>(&format!(
        "UPDATE accounts SET display_name = $2, email = $3, enabled = $4, role = $5, \
                password_hash = COALESCE($6, password_hash), \
                password_changed_at = CASE WHEN $6 IS NULL THEN password_changed_at ELSE now() END, \
                updated_at = CASE WHEN $7 THEN now() ELSE updated_at END \
          WHERE id = $1 RETURNING {COLUMNS}"
    ))
    .bind(account.id)
    .bind(&request.display_name)
    .bind(&request.email)
    .bind(request.enabled)
    .bind(request.role)
    .bind(new_hash.as_deref())
    .bind(changed)
    .fetch_one(&mut *tx)
    .await?;

    if new_hash.is_some() || role_changed || disabled {
        // Every other session opened with the old password ends with it; whoever learned it may
        // already be signed in. Ended before the commit on purpose, as Java did: if the commit
        // failed, the cost is a sign-in, while the other order costs what this exists to prevent.
        // The caller's own session is spared, so changing your own password does not sign you out.
        state
            .sessions
            .end_others(account.id, user.session_id.as_deref());
    }
    if new_hash.is_some() {
        state.passwords.clear_console_cache();
        state
            .audit
            .record_admin(
                Some(&user),
                AuditAction::AccountPasswordChanged,
                None,
                Some(&account.username),
            )
            .await?;
    }
    state
        .audit
        .record_admin(
            Some(&user),
            AuditAction::AccountUpdated,
            None,
            Some(&account.username),
        )
        .await?;
    tx.commit().await?;

    if new_hash.is_some() || role_changed || disabled {
        state.events.publish(RegistryEvent::AccountChanged {
            account_id: account.id,
        });
    }
    Ok(ApiJson(updated.into()))
}

pub async fn delete(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    let account = require(&mut tx, id).await?;
    guard_management(&user, account.id, account.role)?;
    if account.id == user.id {
        return Err(ApiError::bad_request("An account cannot delete itself"));
    }
    if account.role == AccountRole::SuperAdmin
        && is_last_enabled_super_admin(&mut tx, &account).await?
    {
        return Err(ApiError::bad_request(
            "This is the last super administrator; appoint another one before deleting this account",
        ));
    }
    // Said here rather than left to the foreign key, which would answer "conflicts with an existing
    // record" and leave the reader to guess which.
    let held = holdings(&mut tx, account.id).await?;
    if held.any() {
        return Err(ApiError::bad_request(format!(
            "This account still holds {}; hand them to another account first, or disable this one instead",
            held.describe()
        )));
    }
    sqlx::query("DELETE FROM accounts WHERE id = $1")
        .bind(account.id)
        .execute(&mut *tx)
        .await?;
    state
        .audit
        .record_admin(
            Some(&user),
            AuditAction::AccountDeleted,
            None,
            Some(&account.username),
        )
        .await?;
    tx.commit().await?;

    state.sessions.end_all(account.id);
    state.events.publish(RegistryEvent::AccountChanged {
        account_id: account.id,
    });
    Ok(())
}

/// Hands everything one account holds to another. Reserved to a super administrator: it moves
/// records between two registries, which is the one thing the separation otherwise forbids.
pub async fn transfer(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiPath(from_id): ApiPath<Uuid>,
    ApiQuery(query): ApiQuery<TransferQuery>,
) -> ApiResult<ApiJson<Holdings>> {
    if user.role != AccountRole::SuperAdmin {
        return Err(ApiError::bad_request(
            "Only a super administrator hands one account's records to another",
        ));
    }
    let mut tx = state.db.begin().await?;
    let from = require(&mut tx, from_id).await?;
    let to = require(&mut tx, query.to).await?;
    if from.id == to.id {
        return Err(ApiError::bad_request(
            "An account cannot be handed its own records",
        ));
    }

    let moved = holdings(&mut tx, from.id).await?;
    let clash: Option<String> = sqlx::query_scalar(
        "SELECT p.name FROM credentials c JOIN providers p ON p.id = c.provider_id \
          WHERE c.owner_id = $1 \
            AND EXISTS (SELECT 1 FROM credentials t WHERE t.owner_id = $2 AND t.provider_id = c.provider_id) \
          ORDER BY c.name LIMIT 1",
    )
    .bind(from.id)
    .bind(to.id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(provider) = clash {
        return Err(ApiError::bad_request(format!(
            "The destination account already activated {provider}"
        )));
    }

    let applications: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE applications SET owner_id = $2, updated_at = now() WHERE owner_id = $1 RETURNING id",
    )
    .bind(from.id)
    .bind(to.id)
    .fetch_all(&mut *tx)
    .await?;
    let credentials: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "UPDATE credentials SET owner_id = $2, updated_at = now() WHERE owner_id = $1 RETURNING id, provider_id",
    )
    .bind(from.id)
    .bind(to.id)
    .fetch_all(&mut *tx)
    .await?;

    state
        .audit
        .record_admin(
            Some(&user),
            AuditAction::AccountRecordsTransferred,
            None,
            Some(&format!(
                "{} -> {}: {}",
                from.username,
                to.username,
                moved.describe()
            )),
        )
        .await?;
    tx.commit().await?;

    // A verified key carries the owner it was issued under, and the gateway resolves a slug inside
    // that owner's namespace: every cache keyed on these records has to let go of them.
    for application_id in applications {
        state
            .events
            .publish(RegistryEvent::ApplicationChanged { application_id });
    }
    for (credential_id, provider_id) in credentials {
        state.events.publish(RegistryEvent::CredentialChanged {
            credential_id,
            provider_id: Some(provider_id),
        });
    }
    state.events.publish(RegistryEvent::RecordsTransferred {
        from_account: from.id,
        to_account: to.id,
    });
    Ok(ApiJson(moved))
}

// --- queries ------------------------------------------------------------------------------------

async fn require(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> ApiResult<Account> {
    sqlx::query_as::<_, Account>(&format!("SELECT {COLUMNS} FROM accounts WHERE id = $1"))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| ApiError::not_found("Account not found"))
}

/// Whether removing this account's administration would leave nobody holding it. A disabled super
/// administrator does not count: it cannot sign in, so it cannot arbitrate anything.
async fn is_last_enabled_super_admin(tx: &mut PgConnection, account: &Account) -> ApiResult<bool> {
    if !account.enabled {
        return Ok(false);
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM accounts WHERE role = $1 AND enabled")
            .bind(AccountRole::SuperAdmin)
            .fetch_one(&mut *tx)
            .await?;
    Ok(count <= 1)
}

/// `RegistryTransfer.holdings`: services (applications) and APIs (personal credentials).
async fn holdings(tx: &mut PgConnection, owner: Uuid) -> ApiResult<Holdings> {
    let (services, apis): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM applications WHERE owner_id = $1), \
                (SELECT count(*) FROM credentials WHERE owner_id = $1)",
    )
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    Ok(Holdings { services, apis })
}

async fn exists(state: &AppState, column: &'static str, value: &str) -> ApiResult<bool> {
    let mut conn = state.db.acquire().await?;
    exists_in(&mut conn, column, value).await
}

async fn exists_in(conn: &mut PgConnection, column: &'static str, value: &str) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM accounts WHERE {column} = $1)"
    ))
    .bind(value)
    .fetch_one(&mut *conn)
    .await?)
}

/// `PasswordEncoder.encode`, whose refusal of a value over 72 bytes is an `IllegalArgumentException`.
async fn encode(state: &AppState, password: &str) -> ApiResult<String> {
    if password.len() > 72 {
        return Err(ApiError::bad_request(
            "password cannot be more than 72 bytes",
        ));
    }
    Ok(state.passwords.hash(password).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(role: AccountRole) -> ConsoleUser {
        ConsoleUser {
            id: Uuid::from_u128(7),
            username: "caller".into(),
            display_name: "Someone".into(),
            role,
            assistant: None,
            session_id: None,
        }
    }

    fn request(username: &str, role: Option<AccountRole>) -> AccountRequest {
        AccountRequest {
            username: Some(username.into()),
            display_name: Some("  Someone ".into()),
            email: Some(" Bobby6@Example.com ".into()),
            password: None,
            role,
            enabled: true,
            current_password: None,
        }
    }

    #[test]
    fn an_administrator_appoints_peers_but_not_arbiters() {
        let admin = caller(AccountRole::Admin);
        assert!(guard_appointment(&admin, AccountRole::Admin).is_ok());
        assert!(guard_appointment(&admin, AccountRole::User).is_ok());
        let refused = guard_appointment(&admin, AccountRole::SuperAdmin).unwrap_err();
        assert_eq!(refused.status().as_u16(), 400);
        assert_eq!(
            refused.detail(),
            Some("Only a super administrator appoints a super administrator")
        );
        assert!(
            guard_appointment(&caller(AccountRole::SuperAdmin), AccountRole::SuperAdmin).is_ok()
        );
        assert!(guard_appointment(&caller(AccountRole::User), AccountRole::User).is_err());
    }

    #[test]
    fn peers_do_not_hold_power_over_each_other() {
        let admin = caller(AccountRole::Admin);
        let other = Uuid::from_u128(8);
        assert!(guard_management(&admin, other, AccountRole::User).is_ok());
        assert!(guard_management(&admin, other, AccountRole::Admin).is_err());
        assert!(guard_management(&admin, other, AccountRole::SuperAdmin).is_err());
        assert!(guard_management(&admin, admin.id, AccountRole::Admin).is_ok());
        let sa = caller(AccountRole::SuperAdmin);
        assert!(guard_management(&sa, other, AccountRole::Admin).is_ok());
        assert!(guard_management(&sa, other, AccountRole::SuperAdmin).is_ok());
        assert!(guard_management(&caller(AccountRole::User), other, AccountRole::User).is_err());
    }

    #[test]
    fn a_request_is_normalised_before_it_is_validated() {
        let valid = request("  BOBBY6 ", Some(AccountRole::User))
            .validate()
            .unwrap();
        assert_eq!(valid.username, "bobby6");
        assert_eq!(valid.display_name, "Someone");
        assert_eq!(valid.email, "bobby6@example.com");
    }

    #[test]
    fn constraints_are_answered_per_field() {
        let mut bad = request("-bad name-", None);
        bad.display_name = Some("tab\there".into());
        bad.email = Some("nope".into());
        let err = bad.validate().unwrap_err();
        let errors = err.errors().unwrap();
        assert_eq!(
            errors["username"],
            format!("must match \"{USERNAME_PATTERN}\"")
        );
        assert_eq!(errors["displayName"], "must not contain control characters");
        assert_eq!(errors["email"], "must be a well-formed email address");
        assert_eq!(errors["role"], "must not be null");

        let mut blank = request(" ", Some(AccountRole::User));
        blank.password = Some("x".repeat(201));
        let errors = blank.validate().unwrap_err().errors().unwrap().clone();
        assert_eq!(errors["username"], "must not be blank");
        assert_eq!(errors["password"], "size must be between 0 and 200");
    }

    #[test]
    fn holdings_read_as_the_console_words_them() {
        let held = Holdings {
            services: 2,
            apis: 0,
        };
        assert!(held.any());
        assert_eq!(held.describe(), "2 service(s) and 0 API(s)");
        assert!(
            !Holdings {
                services: 0,
                apis: 0
            }
            .any()
        );
        assert_eq!(
            serde_json::to_value(held).unwrap(),
            serde_json::json!({"services": 2, "apis": 0})
        );
    }
}
