//! Delegated access: one account acting in another's workspace, within a level the owner chose.
//!
//! A delegation (`delegations`, V31) lets a delegate *act for* an owner. While they do, every query
//! a handler scopes with [`ConsoleUser::owner_filter`] is scoped to the owner, every record they
//! create belongs to the owner, and the journal records the delegate as the actor in the owner's
//! journal. The delegate's own role travels with them: what belongs to no workspace (the API
//! catalogue, the accounts, the deployment's settings) stays theirs to manage exactly as their role
//! allows, so an administrator acting for a colleague can check that colleague's grants against the
//! catalogue entry and fix either without switching back.
//!
//! What a level allows is decided here, by method and path, before any handler runs
//! ([`permits`]), and denies by default: a route added later is out of reach of every delegate
//! until it is named here. The level is read from the database on every request
//! ([`resolve`]), so a delegation changed or ended applies at once, whatever sessions or
//! assistants are open.
//!
//! [`ConsoleUser::owner_filter`]: super::ConsoleUser::owner_filter

use std::fmt;
use std::str::FromStr;

use axum::http::Method;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

/// How far a delegate may go in the owner's workspace. Ordered: each level holds the ones below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DelegationLevel {
    /// Reads everything the owner can read; changes nothing.
    Viewer,
    /// Also creates and changes services, credentials (their values included, which nobody can read
    /// back) and grants, and approves enrolments.
    Editor,
    /// Also deletes them.
    Manager,
}

impl DelegationLevel {
    pub const ALL: [DelegationLevel; 3] = [Self::Viewer, Self::Editor, Self::Manager];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "VIEWER",
            Self::Editor => "EDITOR",
            Self::Manager => "MANAGER",
        }
    }
}

impl fmt::Display for DelegationLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DelegationLevel {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL.into_iter().find(|l| l.as_str() == s).ok_or_else(|| format!("unknown delegation level {s:?}"))
    }
}

crate::pg_text_enum!(DelegationLevel);

/// The workspace a request acts in when it is not the caller's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acting {
    pub owner_id: Uuid,
    pub username: String,
    pub display_name: String,
    /// `None` once the delegation no longer stands: revoked, left, or its owner disabled or deleted.
    /// Such a request still names the owner, so it can never fall back to the caller's own records
    /// by accident, and [`permits`] refuses everything it might do.
    pub level: Option<DelegationLevel>,
}

impl Acting {
    pub fn ended(&self) -> bool {
        self.level.is_none()
    }

    /// Whether this delegation allows what `need` stands for.
    pub fn allows(&self, need: DelegationLevel) -> bool {
        self.level.is_some_and(|level| level >= need)
    }
}

/// What `delegate` may do for `owner` now. Always answers: a delegation that does not stand comes
/// back ended rather than absent.
pub async fn resolve(db: &PgPool, delegate: Uuid, owner: Uuid) -> Result<Acting, sqlx::Error> {
    let row: Option<(String, String, bool, Option<DelegationLevel>)> = sqlx::query_as(
        "SELECT a.username, a.display_name, a.enabled, d.level FROM accounts a \
         LEFT JOIN delegations d ON d.owner_id = a.id AND d.delegate_id = $2 WHERE a.id = $1",
    )
    .bind(owner)
    .bind(delegate)
    .fetch_optional(db)
    .await?;
    Ok(match row {
        Some((username, display_name, enabled, level)) => {
            Acting { owner_id: owner, username, display_name, level: level.filter(|_| enabled && owner != delegate) }
        }
        None => Acting { owner_id: owner, username: String::new(), display_name: String::new(), level: None },
    })
}

/// The workspaces `delegate` may act in, owners enabled, by display name.
pub async fn received(db: &PgPool, delegate: Uuid) -> Result<Vec<Acting>, sqlx::Error> {
    let rows: Vec<(Uuid, String, String, DelegationLevel)> = sqlx::query_as(
        "SELECT a.id, a.username, a.display_name, d.level FROM delegations d JOIN accounts a ON a.id = d.owner_id \
         WHERE d.delegate_id = $1 AND a.enabled ORDER BY lower(a.display_name), a.username",
    )
    .bind(delegate)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(owner_id, username, display_name, level)| Acting {
            owner_id,
            username,
            display_name,
            level: Some(level),
        })
        .collect())
}

/// Reads "which account" the way a person or an assistant names one: its identifier or its login.
pub async fn owner_named(db: &PgPool, named: &str) -> Result<Option<Uuid>, sqlx::Error> {
    if let Ok(id) = Uuid::parse_str(named.trim()) {
        return Ok(Some(id));
    }
    sqlx::query_scalar("SELECT id FROM accounts WHERE username = $1")
        .bind(super::normalise_username(named))
        .fetch_optional(db)
        .await
}

/// `/x/**` in Spring matches `/x` and everything under it.
fn under(path: &str, prefix: &str) -> bool {
    path == prefix || path.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('/'))
}

/// The records a workspace holds: read at the lowest level, created and changed by an editor,
/// deleted by a manager.
const WORKSPACE: &[&str] = &[
    "/api/admin/applications",
    "/api/admin/credentials",
    "/api/admin/grants",
    "/api/admin/enrollments",
    "/api/admin/notifications",
];

/// What a delegate may read and never change from here: the owner's journal, and the files and
/// addresses the console shows.
const READ_ONLY: &[&str] = &[
    "/api/admin/audit-events",
    "/api/admin/gateway/traffic",
    "/api/admin/agent-file",
    "/api/admin/oauth/callback",
    "/api/admin/mcp/server",
];

/// What belongs to no workspace and is decided by the caller's own role alone: reachable under any
/// standing delegation, then held by the role table and the handlers to what that role allows.
const ROLE_GRANTED: &[&str] =
    &["/api/admin/providers", "/api/admin/settings", "/api/admin/accounts", "/api/admin/gateway/cache"];

/// The delegated route table: whether a request acting for somebody at `level` may reach
/// `method path`. `None` (a delegation that ended) reaches only the session, which is how the
/// console leaves it.
///
/// Never reachable while acting: delegations (the owner's to give, from their own workspace) and
/// assistants' connections (each belongs to the person who let it in). What a role grants is not
/// this table's to refuse ([`ROLE_GRANTED`]).
pub fn permits(level: Option<DelegationLevel>, method: &Method, path: &str) -> bool {
    if under(path, "/api/admin/session") {
        return true;
    }
    let Some(level) = level else { return false };
    // Consenting to an assistant lets it in as the person consenting, never as the owner.
    if under(path, "/api/admin/mcp/authorizations") {
        return true;
    }
    if ROLE_GRANTED.iter().any(|p| under(path, p)) {
        return true;
    }
    let reading = method == Method::GET || method == Method::HEAD;
    if READ_ONLY.iter().any(|p| under(path, p)) {
        return reading;
    }
    if WORKSPACE.iter().any(|p| under(path, p)) {
        let need = if reading {
            DelegationLevel::Viewer
        } else if method == Method::DELETE {
            DelegationLevel::Manager
        } else {
            DelegationLevel::Editor
        };
        return level >= need;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use DelegationLevel::*;

    #[test]
    fn levels_are_ordered_and_travel_as_text() {
        assert!(Viewer < Editor && Editor < Manager);
        assert_eq!(serde_json::to_string(&Manager).unwrap(), "\"MANAGER\"");
        assert_eq!("EDITOR".parse::<DelegationLevel>().unwrap(), Editor);
        assert!("OWNER".parse::<DelegationLevel>().is_err());
    }

    #[test]
    fn the_delegated_table_denies_by_default() {
        let get = Method::GET;
        let post = Method::POST;
        let put = Method::PUT;
        let delete = Method::DELETE;
        let p = |l, m: &Method, path| permits(Some(l), m, path);

        // Reading the workspace.
        for l in DelegationLevel::ALL {
            assert!(p(l, &get, "/api/admin/applications"));
            assert!(p(l, &get, "/api/admin/credentials/x"));
            assert!(p(l, &get, "/api/admin/audit-events/summary"));
            assert!(p(l, &get, "/api/admin/providers"));
            assert!(p(l, &get, "/api/admin/session"));
        }
        // Changing it.
        assert!(!p(Viewer, &post, "/api/admin/applications"));
        assert!(p(Editor, &post, "/api/admin/applications"));
        assert!(p(Editor, &post, "/api/admin/applications/x/rotate-key"));
        assert!(p(Editor, &post, "/api/admin/credentials/x/secret"));
        assert!(p(Editor, &put, "/api/admin/grants/x"));
        assert!(p(Editor, &post, "/api/admin/enrollments/ABCD-EFGH/approve"));
        // Deleting from it.
        assert!(!p(Editor, &delete, "/api/admin/applications/x"));
        assert!(p(Manager, &delete, "/api/admin/applications/x"));
        assert!(p(Manager, &delete, "/api/admin/credentials/x/authorization"));
        // What a role grants is left to the role, whatever the level.
        for l in DelegationLevel::ALL {
            assert!(p(l, &get, "/api/admin/accounts"));
            assert!(p(l, &post, "/api/admin/accounts/x/transfer"));
            assert!(p(l, &post, "/api/admin/providers"));
            assert!(p(l, &delete, "/api/admin/providers/x"));
            assert!(p(l, &put, "/api/admin/settings"));
            assert!(p(l, &delete, "/api/admin/gateway/cache"));
        }
        assert!(!permits(None, &post, "/api/admin/providers"));
        // Never from here, whatever the level.
        for l in DelegationLevel::ALL {
            assert!(!p(l, &get, "/api/admin/delegations"));
            assert!(!p(l, &post, "/api/admin/delegations"));
            assert!(!p(l, &get, "/api/admin/mcp/connections"));
            assert!(!p(l, &delete, "/api/admin/mcp/connections/x"));
            assert!(!p(l, &get, "/api/admin/unknown"));
            assert!(!p(l, &get, "/api/admin/applicationsx"));
        }
        assert!(p(Viewer, &post, "/api/admin/mcp/authorizations/r/approve"));
        // A delegation that ended reaches the session and nothing else.
        assert!(permits(None, &get, "/api/admin/session"));
        assert!(permits(None, &delete, "/api/admin/session/acting-as"));
        assert!(!permits(None, &get, "/api/admin/applications"));
        assert!(!permits(None, &post, "/api/admin/mcp/authorizations/r/approve"));
    }
}
