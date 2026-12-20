//! Console sessions, in memory (Tomcat's session manager plus `ConsoleSessionRegistry.java`).
//!
//! A session is created only by signing in (`POST /api/admin/session`), carried by the
//! `JANUS_SESSION` cookie (HttpOnly, SameSite=Strict, Secure under `prod`, no Max-Age), and ends
//! after `JANUS_SESSION_TIMEOUT` without a request, on sign-out, or when its account's password
//! changes ([`SessionStore::end_others`]). A restart signs everybody out.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use uuid::Uuid;

use super::ConsoleUser;

pub const COOKIE_NAME: &str = "JANUS_SESSION";

struct Entry {
    user: ConsoleUser,
    last_access: Mutex<Instant>,
    /// The owner this session acts for, chosen with `PUT /api/admin/session/acting-as`. Only the
    /// choice is kept: what it allows is read again on every request.
    acting_for: Mutex<Option<Uuid>>,
}

pub struct SessionStore {
    timeout: Duration,
    cookie_secure: bool,
    sessions: DashMap<String, Entry>,
    by_account: DashMap<Uuid, HashSet<String>>,
}

impl SessionStore {
    pub fn new(timeout: Duration, cookie_secure: bool) -> Self {
        Self { timeout, cookie_secure, sessions: DashMap::new(), by_account: DashMap::new() }
    }

    /// Opens a session for `user` and returns its identifier.
    pub fn create(&self, user: &ConsoleUser) -> String {
        let bytes: [u8; 32] = rand::random();
        let id = hex::encode_upper(bytes);
        let mut stored = user.clone();
        stored.session_id = None;
        stored.acting = None;
        self.sessions.insert(
            id.clone(),
            Entry { user: stored, last_access: Mutex::new(Instant::now()), acting_for: Mutex::new(None) },
        );
        self.by_account.entry(user.id).or_default().insert(id.clone());
        id
    }

    /// The principal of a live session, refreshing its inactivity clock. Its `session_id` is set.
    pub fn get(&self, id: &str) -> Option<ConsoleUser> {
        let expired = {
            let entry = self.sessions.get(id)?;
            let mut last = entry.last_access.lock().unwrap();
            if last.elapsed() > self.timeout {
                true
            } else {
                *last = Instant::now();
                let mut user = entry.user.clone();
                user.session_id = Some(id.to_string());
                return Some(user);
            }
        };
        if expired {
            self.invalidate(id);
        }
        None
    }

    /// The owner session `id` acts for, if it acts for anybody.
    pub fn acting_for(&self, id: &str) -> Option<Uuid> {
        self.sessions.get(id).and_then(|e| *e.acting_for.lock().unwrap())
    }

    /// Makes session `id` act for `owner` (`None`: as its own person). False when no such session.
    pub fn set_acting_for(&self, id: &str, owner: Option<Uuid>) -> bool {
        match self.sessions.get(id) {
            Some(entry) => {
                *entry.acting_for.lock().unwrap() = owner;
                true
            }
            None => false,
        }
    }

    /// Ends one session.
    pub fn invalidate(&self, id: &str) {
        if let Some((_, entry)) = self.sessions.remove(id) {
            self.forget(entry.user.id, id);
        }
    }

    /// Ends every session `account` holds except `keep` (the one the request is made on, when the
    /// person is changing their own password). Returns how many were ended.
    pub fn end_others(&self, account: Uuid, keep: Option<&str>) -> usize {
        let ids: Vec<String> = self.by_account.get(&account).map(|s| s.iter().cloned().collect()).unwrap_or_default();
        let mut ended = 0;
        for id in ids {
            if keep == Some(id.as_str()) {
                continue;
            }
            if self.sessions.remove(&id).is_some() {
                ended += 1;
            }
            self.forget(account, &id);
        }
        ended
    }

    /// Ends every session `account` holds (an account deleted or disabled).
    pub fn end_all(&self, account: Uuid) -> usize {
        self.end_others(account, None)
    }

    /// Drops sessions idle past the timeout. Run every minute by the server.
    pub fn sweep(&self) -> usize {
        let stale: Vec<String> = self
            .sessions
            .iter()
            .filter(|e| e.last_access.lock().unwrap().elapsed() > self.timeout)
            .map(|e| e.key().clone())
            .collect();
        for id in &stale {
            self.invalidate(id);
        }
        stale.len()
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// The `Set-Cookie` value for a new session, as Tomcat writes it.
    pub fn cookie(&self, id: &str) -> String {
        let secure = if self.cookie_secure { "; Secure" } else { "" };
        format!("{COOKIE_NAME}={id}; Path=/{secure}; HttpOnly; SameSite=Strict")
    }

    fn forget(&self, account: Uuid, id: &str) {
        let empty = match self.by_account.get_mut(&account) {
            Some(mut ids) => {
                ids.remove(id);
                ids.is_empty()
            }
            None => false,
        };
        if empty {
            self.by_account.remove_if(&account, |_, ids| ids.is_empty());
        }
    }
}

/// The value of cookie `name` in a `Cookie` header map, if present.
pub fn read_cookie(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim().trim_matches('"').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AccountRole;

    fn user(id: u128) -> ConsoleUser {
        ConsoleUser {
            id: Uuid::from_u128(id),
            username: "ana".into(),
            display_name: "Ana".into(),
            role: AccountRole::User,
            assistant: None,
            session_id: None,
            acting: None,
        }
    }

    #[test]
    fn sessions_live_expire_and_end() {
        let store = SessionStore::new(Duration::from_millis(50), false);
        let a = store.create(&user(1));
        let b = store.create(&user(1));
        let c = store.create(&user(2));
        assert_eq!(store.get(&a).unwrap().session_id.as_deref(), Some(a.as_str()));
        assert_eq!(store.acting_for(&a), None);
        assert!(store.set_acting_for(&a, Some(Uuid::from_u128(9))));
        assert_eq!(store.acting_for(&a), Some(Uuid::from_u128(9)));
        assert_eq!(store.acting_for(&b), None);
        assert!(!store.set_acting_for("nope", None));
        assert_eq!(store.end_others(Uuid::from_u128(1), Some(&a)), 1);
        assert!(store.get(&b).is_none());
        assert!(store.get(&a).is_some());
        std::thread::sleep(Duration::from_millis(60));
        assert!(store.get(&c).is_none());
        assert_eq!(store.sweep(), 1);
        assert!(store.is_empty());
    }

    #[test]
    fn cookies_are_written_and_read_like_tomcat() {
        let store = SessionStore::new(Duration::from_secs(1), true);
        assert_eq!(store.cookie("ABC"), "JANUS_SESSION=ABC; Path=/; Secure; HttpOnly; SameSite=Strict");
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("cookie", "XSRF-TOKEN=t1; JANUS_SESSION=ABC".parse().unwrap());
        assert_eq!(read_cookie(&headers, COOKIE_NAME).as_deref(), Some("ABC"));
        assert_eq!(read_cookie(&headers, "XSRF-TOKEN").as_deref(), Some("t1"));
        assert_eq!(read_cookie(&headers, "nope"), None);
    }
}
