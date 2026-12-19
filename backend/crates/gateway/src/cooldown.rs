//! Pauses an upstream asked for (`UpstreamCooldown.java`), and the endpoint identities a credential
//! has been seen to need (`IdentityMemory.java`).

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use dashmap::DashMap;
use uuid::Uuid;

use crate::model::Identity;
use crate::path::route_template;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pause {
    pub provider_id: Uuid,
    pub until: DateTime<Utc>,
    pub status: u16,
}

#[derive(Default)]
pub struct UpstreamCooldown {
    pauses: DashMap<String, Pause>,
}

impl UpstreamCooldown {
    pub fn key(provider_id: Uuid, credential_id: Uuid) -> String {
        format!("{provider_id}:{credential_id}")
    }

    /// Whole seconds left on a pause in force.
    pub fn remaining(&self, key: &str) -> Option<i64> {
        let pause = *self.pauses.get(key)?;
        let seconds = pause.until.timestamp() - Utc::now().timestamp();
        if seconds <= 0 {
            self.pauses.remove_if(key, |_, p| *p == pause);
            return None;
        }
        Some(seconds)
    }

    /// A shorter pause never shortens one already in force.
    pub fn pause(&self, key: &str, provider_id: Uuid, status: u16, seconds: i64) {
        if seconds <= 0 {
            return;
        }
        let proposed = Pause { provider_id, until: Utc::now() + Duration::seconds(seconds), status };
        self.pauses
            .entry(key.to_string())
            .and_modify(|current| {
                if current.until <= proposed.until {
                    *current = proposed;
                }
            })
            .or_insert(proposed);
    }

    pub fn resume(&self, key: &str) {
        self.pauses.remove(key);
    }

    pub fn active(&self) -> Vec<Pause> {
        let now = Utc::now();
        self.pauses.retain(|_, p| p.until >= now);
        self.pauses.iter().map(|p| *p.value()).collect()
    }

    pub fn clear_provider(&self, provider_id: Uuid) {
        self.pauses.retain(|_, p| p.provider_id != provider_id);
    }

    pub fn reset(&self) {
        self.pauses.clear();
    }
}

pub const MAX_TRACKED_ROUTES: usize = 50_000;
const MAX_OPERATION_KEY: usize = 200;
const GENERATION: usize = MAX_TRACKED_ROUTES / 2;

type Generation = HashMap<String, Identity>;

/// Two generations, so the memory stays bounded and what is still in use survives a rotation.
#[derive(Default)]
pub struct IdentityMemory {
    maps: Mutex<(Generation, Generation)>,
}

fn memory_key(credential_id: Uuid, method: &str, decoded_path: &str, operation: Option<&str>) -> String {
    let route = format!("{credential_id} {method} {}", route_template(Some(decoded_path)));
    match operation {
        None => route,
        Some(op) => {
            let op: String = op.chars().take(MAX_OPERATION_KEY).collect();
            format!("{route} {op}")
        }
    }
}

impl IdentityMemory {
    pub fn recall(
        &self,
        credential_id: Uuid,
        method: &str,
        decoded_path: &str,
        operation: Option<&str>,
    ) -> Option<Identity> {
        let key = memory_key(credential_id, method, decoded_path, operation);
        let mut maps = self.maps.lock().unwrap();
        if let Some(found) = maps.0.get(&key) {
            return Some(*found);
        }
        let found = maps.1.remove(&key)?;
        maps.0.entry(key).or_insert(found);
        Some(found)
    }

    pub fn remember(
        &self,
        credential_id: Uuid,
        method: &str,
        decoded_path: &str,
        operation: Option<&str>,
        identity: Identity,
    ) {
        let key = memory_key(credential_id, method, decoded_path, operation);
        let mut maps = self.maps.lock().unwrap();
        if maps.0.len() >= GENERATION {
            maps.1 = std::mem::take(&mut maps.0);
        }
        maps.0.insert(key, identity);
    }

    pub fn forget(&self, credential_id: Uuid) {
        let prefix = format!("{credential_id} ");
        let mut maps = self.maps.lock().unwrap();
        maps.0.retain(|k, _| !k.starts_with(&prefix));
        maps.1.retain(|k, _| !k.starts_with(&prefix));
    }

    pub fn reset(&self) {
        let mut maps = self.maps.lock().unwrap();
        maps.0.clear();
        maps.1.clear();
    }

    pub fn tracked(&self) -> usize {
        let maps = self.maps.lock().unwrap();
        maps.0.len() + maps.1.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldowns_report_extend_and_lift() {
        let c = UpstreamCooldown::default();
        let p = Uuid::new_v4();
        let key = UpstreamCooldown::key(p, Uuid::new_v4());
        assert_eq!(c.remaining(&key), None);
        c.pause(&key, p, 429, 120);
        assert!((118..=120).contains(&c.remaining(&key).unwrap()));
        c.pause(&key, p, 503, 5);
        assert!(c.remaining(&key).unwrap() > 100);
        c.resume(&key);
        c.pause(&key, p, 503, 5);
        c.pause(&key, p, 429, 300);
        assert!(c.remaining(&key).unwrap() > 200);
        assert_eq!(c.remaining(&UpstreamCooldown::key(p, Uuid::new_v4())), None);
        c.pause(&UpstreamCooldown::key(p, Uuid::new_v4()), p, 429, 0);
        assert_eq!(c.active().len(), 1);
        let other = Uuid::new_v4();
        c.pause(&UpstreamCooldown::key(other, Uuid::new_v4()), other, 429, 300);
        c.clear_provider(p);
        let active = c.active();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].provider_id, other);
        c.reset();
        assert!(c.active().is_empty());
    }

    #[tokio::test]
    async fn an_expired_pause_is_forgotten() {
        let c = UpstreamCooldown::default();
        let p = Uuid::new_v4();
        let key = UpstreamCooldown::key(p, Uuid::new_v4());
        c.pause(&key, p, 503, 1);
        assert!(c.remaining(&key).is_some());
        for _ in 0..40 {
            if c.remaining(&key).is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(c.remaining(&key).is_none());
        assert!(c.active().is_empty());
    }

    #[test]
    fn identity_memory_learns_by_endpoint() {
        let m = IdentityMemory::default();
        let c = Uuid::new_v4();
        assert_eq!(m.recall(c, "GET", "/me/playlists", None), None);
        m.remember(c, "GET", "/me/playlists", None, Identity::Account);
        assert_eq!(m.recall(c, "GET", "/me/playlists", None), Some(Identity::Account));
        m.remember(c, "GET", "/playlists/3cEYpjA9oz9GiPac4AsH4n", None, Identity::Account);
        assert_eq!(m.recall(c, "GET", "/playlists/6Qs4SXO9dwPj5GKvFOSXuI", None), Some(Identity::Account));
        assert_eq!(m.recall(c, "GET", "/search", None), None);
        assert_eq!(m.recall(c, "POST", "/me/playlists", None), None);
        assert_eq!(m.recall(Uuid::new_v4(), "GET", "/me/playlists", None), None);
        m.remember(c, "GET", "/me/playlists", None, Identity::App);
        assert_eq!(m.recall(c, "GET", "/me/playlists", None), Some(Identity::App));
        let other = Uuid::new_v4();
        m.remember(other, "GET", "/me/playlists", None, Identity::Account);
        m.forget(c);
        assert_eq!(m.recall(c, "GET", "/me/playlists", None), None);
        assert_eq!(m.recall(other, "GET", "/me/playlists", None), Some(Identity::Account));
    }

    fn section(i: usize) -> String {
        // Letters only, so each is a distinct template rather than an identifier.
        let letters: String =
            format!("{i:x}").chars().map(|c| (b'g' + c.to_digit(16).unwrap() as u8) as char).collect();
        format!("/section{letters}/items")
    }

    #[test]
    fn identity_memory_stays_bounded_and_keeps_what_is_in_use() {
        let m = IdentityMemory::default();
        let c = Uuid::new_v4();
        m.remember(c, "GET", "/me/playlists", None, Identity::Account);
        for i in 0..120_000 {
            m.remember(c, "GET", &section(i), None, Identity::App);
            if i % 1_000 == 0 {
                assert_eq!(m.recall(c, "GET", "/me/playlists", None), Some(Identity::Account));
            }
        }
        assert!(m.tracked() <= MAX_TRACKED_ROUTES);
        m.remember(c, "GET", "/me/albums", None, Identity::Account);
        assert_eq!(m.recall(c, "GET", "/me/albums", None), Some(Identity::Account));
    }
}
