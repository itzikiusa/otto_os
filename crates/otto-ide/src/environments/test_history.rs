//! Test history: the last [`SESSIONS_PER_CONFIG`] finished test sessions of each run
//! configuration (per user and project), kept in memory like the finished runs.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use otto_core::domain::User;
use otto_core::{Error, Result};

use crate::types::{IdeRunState, IdeTestSession};

pub(super) const SESSIONS_PER_CONFIG: usize = 10;
const MAX_SESSIONS: usize = 200;

#[derive(Default)]
pub(crate) struct TestHistory {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Run id -> (owner, history key) for runs that have not finished yet.
    running: HashMap<String, (String, String)>,
    /// Newest first: (owner, key, session).
    sessions: VecDeque<(String, String, IdeTestSession)>,
}

/// One configuration's history: a coverage run belongs to the same configuration.
fn history_key(project_key: &str, title: &str) -> String {
    let title = title.strip_suffix(" (Coverage)").unwrap_or(title);
    format!("{project_key}\u{1f}{title}")
}

impl TestHistory {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn begin(&self, run_id: &str, owner: &str, project_key: &str, title: &str) {
        self.lock().running.insert(
            run_id.to_string(),
            (owner.to_string(), history_key(project_key, title)),
        );
    }

    /// The run ended: keep it when it ran tests, dropping that configuration's oldest past
    /// [`SESSIONS_PER_CONFIG`] and the oldest overall past [`MAX_SESSIONS`].
    pub(super) fn record(&self, run: &IdeRunState) {
        let mut inner = self.lock();
        let Some((owner, key)) = inner.running.remove(&run.id) else {
            return;
        };
        if run.tests.is_empty() {
            return;
        }
        inner.sessions.push_front((
            owner.clone(),
            key.clone(),
            IdeTestSession {
                run_id: run.id.clone(),
                title: run.title.clone(),
                runner: run.runner,
                status: run.status,
                started_at: run.started_at.clone(),
                duration_ms: run.duration_ms,
                tests: run.tests.clone(),
            },
        ));
        let mut seen = 0;
        inner.sessions.retain(|(o, k, _)| {
            if *o == owner && *k == key {
                seen += 1;
                seen <= SESSIONS_PER_CONFIG
            } else {
                true
            }
        });
        inner.sessions.truncate(MAX_SESSIONS);
    }

    /// The sessions of `run_id`'s configuration, newest first (the run's own included once
    /// it finished). Empty for a run that is no longer known.
    pub(super) fn sessions_for(&self, user: &User, run_id: &str) -> Result<Vec<IdeTestSession>> {
        let inner = self.lock();
        let found: Option<(&str, &str)> = inner
            .running
            .get(run_id)
            .map(|(o, k)| (o.as_str(), k.as_str()))
            .or_else(|| {
                inner
                    .sessions
                    .iter()
                    .find(|(_, _, s)| s.run_id == run_id)
                    .map(|(o, k, _)| (o.as_str(), k.as_str()))
            });
        let Some((owner, key)) = found else {
            return Ok(Vec::new());
        };
        if owner != user.id && !otto_core::auth::root_authority(user) {
            return Err(Error::Forbidden(
                "cannot access an IDE run owned by another user".into(),
            ));
        }
        Ok(inner
            .sessions
            .iter()
            .filter(|(o, k, _)| o == owner && k == key)
            .map(|(_, _, s)| s.clone())
            .collect())
    }
}
