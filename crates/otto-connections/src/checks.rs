//! The last connection test each person ran, so every window and device of
//! theirs shows the same "Can't connect" (Connections page). In memory: a
//! restart forgets them, as nothing here is worth a table.
//!
//! Kept **per person**: a governed connection can answer two people
//! differently, and a failure text is only for whoever was allowed to test.

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use otto_core::Id;
use serde::Serialize;

/// One test's outcome, as `GET /connections/checks` returns it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConnectionCheck {
    pub connection_id: Id,
    pub ok: bool,
    /// Why it failed, as the test itself reported it.
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    pub checked_at: DateTime<Utc>,
}

/// Results kept per person; the oldest goes first.
const KEEP_PER_USER: usize = 500;

#[derive(Default)]
struct State {
    /// user → connection → last result.
    by_user: HashMap<Id, HashMap<Id, ConnectionCheck>>,
    /// Bumped when a connection is edited or deleted: a test that began
    /// before says nothing about the profile as it is now.
    edits: HashMap<Id, u64>,
}

#[derive(Default)]
pub struct ConnectionChecks(Mutex<State>);

impl ConnectionChecks {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Call before a test starts; pass the value to [`Self::record`].
    pub fn revision(&self, conn_id: &Id) -> u64 {
        self.state().edits.get(conn_id).copied().unwrap_or(0)
    }

    pub fn record(&self, user_id: &Id, revision: u64, check: ConnectionCheck) {
        let mut s = self.state();
        if s.edits.get(&check.connection_id).copied().unwrap_or(0) != revision {
            return;
        }
        let mine = s.by_user.entry(user_id.clone()).or_default();
        mine.insert(check.connection_id.clone(), check);
        if mine.len() > KEEP_PER_USER {
            let oldest = mine
                .values()
                .min_by_key(|c| c.checked_at)
                .map(|c| c.connection_id.clone());
            if let Some(id) = oldest {
                mine.remove(&id);
            }
        }
    }

    /// The connection was edited or deleted: every result about it is void.
    pub fn forget(&self, conn_id: &Id) {
        let mut s = self.state();
        *s.edits.entry(conn_id.clone()).or_default() += 1;
        for mine in s.by_user.values_mut() {
            mine.remove(conn_id);
        }
    }

    pub fn for_user(&self, user_id: &Id) -> Vec<ConnectionCheck> {
        self.state()
            .by_user
            .get(user_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(conn: &str, ok: bool) -> ConnectionCheck {
        ConnectionCheck {
            connection_id: conn.into(),
            ok,
            message: "refused".into(),
            latency_ms: None,
            server_version: None,
            checked_at: Utc::now(),
        }
    }

    #[test]
    fn results_are_per_person_and_the_last_one_wins() {
        let c = ConnectionChecks::default();
        let (me, other) = ("u1".to_string(), "u2".to_string());
        c.record(&me, 0, check("c1", false));
        c.record(&me, 0, check("c1", true));
        assert_eq!(c.for_user(&me).len(), 1);
        assert!(c.for_user(&me)[0].ok);
        assert!(c.for_user(&other).is_empty());
    }

    #[test]
    fn an_edit_voids_results_and_the_test_in_flight() {
        let c = ConnectionChecks::default();
        let (me, id) = ("u1".to_string(), "c1".to_string());
        c.record(&me, c.revision(&id), check("c1", false));
        let before = c.revision(&id);
        c.forget(&id);
        assert!(c.for_user(&me).is_empty());
        c.record(&me, before, check("c1", false));
        assert!(c.for_user(&me).is_empty(), "a test of the old profile");
        c.record(&me, c.revision(&id), check("c1", true));
        assert_eq!(c.for_user(&me).len(), 1);
    }
}
