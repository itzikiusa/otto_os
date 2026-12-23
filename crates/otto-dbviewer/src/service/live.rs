//! What the DB Explorer tells open pages: "history has a new row", "this
//! connection's schema changed", and the last agent activities, so a page whose
//! event socket was down can learn how a query it saw start ended.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use otto_core::event::Event;
use otto_core::Id;

/// A change open pages show. Ids only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbChange {
    /// A query-history row was written (any connection, user or origin).
    History,
    /// A statement that changes the schema ran on this connection.
    Schema {
        connection_id: Id,
        workspace_id: Option<Id>,
    },
}

type Listener = Box<dyn Fn(DbChange) + Send + Sync>;

/// The daemon's listener, set once after construction (see
/// [`super::DbViewerService::on_change`]). Unset (unit tests): nobody listens.
#[derive(Clone, Default)]
pub(super) struct ChangeHook(Arc<OnceLock<Listener>>);

impl ChangeHook {
    pub(super) fn set(&self, f: impl Fn(DbChange) + Send + Sync + 'static) {
        let _ = self.0.set(Box::new(f));
    }

    pub(super) fn fire(&self, change: DbChange) {
        if let Some(f) = self.0.get() {
            f(change);
        }
    }
}

/// Activities kept for catching up. Previews are already clipped (10 rows of
/// 16 cells), so this bounds the log at a few MB; the oldest finished go first,
/// because a running one that is missing reads as lost.
const ACTIVITY_KEEP: usize = 64;

/// The latest state of the last [`ACTIVITY_KEEP`] agent DB activities, in
/// memory only: a restart forgets them (and ended whatever was running).
#[derive(Clone, Default)]
pub(super) struct ActivityLog(Arc<Mutex<VecDeque<Event>>>);

fn running(ev: &Event) -> bool {
    matches!(ev, Event::DbMcpActivity { status, .. } if status == "started")
}

fn activity_id(ev: &Event) -> Option<&str> {
    match ev {
        Event::DbMcpActivity { activity_id, .. } => Some(activity_id),
        _ => None,
    }
}

impl ActivityLog {
    /// Keep `ev`, replacing the earlier state of the same activity.
    pub(super) fn note(&self, ev: Event) {
        let Some(id) = activity_id(&ev) else { return };
        let mut log = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = log.iter_mut().find(|e| activity_id(e) == Some(id)) {
            *slot = ev;
            return;
        }
        if log.len() >= ACTIVITY_KEEP {
            let oldest = log.iter().position(|e| !running(e)).unwrap_or(0);
            log.remove(oldest);
        }
        log.push_back(ev);
    }

    pub(super) fn for_connection(&self, conn_id: &Id) -> Vec<Event> {
        let log = self.0.lock().unwrap_or_else(|e| e.into_inner());
        log.iter()
            .filter(|e| {
                matches!(e, Event::DbMcpActivity { connection_id, .. } if connection_id == conn_id)
            })
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activity(id: &str, conn: &str, status: &str) -> Event {
        Event::DbMcpActivity {
            workspace_id: "w".into(),
            connection_id: conn.into(),
            session_id: None,
            session_title: None,
            activity_id: id.into(),
            tool: "otto_db_query".into(),
            sql: None,
            node: None,
            status: status.into(),
            row_count: None,
            duration_ms: None,
            columns: vec![],
            rows_preview: vec![],
            error: None,
            ts: "2026-12-22T00:00:00Z".into(),
        }
    }

    fn states(log: &ActivityLog, conn: &str) -> Vec<(String, String)> {
        log.for_connection(&conn.to_string())
            .into_iter()
            .map(|e| match e {
                Event::DbMcpActivity {
                    activity_id,
                    status,
                    ..
                } => (activity_id, status),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn keeps_the_latest_state_per_activity_and_connection() {
        let log = ActivityLog::default();
        log.note(activity("a1", "c1", "started"));
        log.note(activity("a2", "c2", "started"));
        log.note(activity("a1", "c1", "finished"));
        assert_eq!(states(&log, "c1"), [("a1".into(), "finished".into())]);
        assert_eq!(states(&log, "c2"), [("a2".into(), "started".into())]);
    }

    #[test]
    fn drops_the_oldest_beyond_the_cap() {
        let log = ActivityLog::default();
        for i in 0..=ACTIVITY_KEEP {
            log.note(activity(&format!("a{i}"), "c1", "finished"));
        }
        let kept = states(&log, "c1");
        assert_eq!(kept.len(), ACTIVITY_KEEP);
        assert_eq!(kept[0].0, "a1");
    }

    #[test]
    fn a_running_activity_outlives_newer_finished_ones_but_not_the_cap() {
        let log = ActivityLog::default();
        log.note(activity("slow", "c1", "started"));
        for i in 0..ACTIVITY_KEEP * 2 {
            log.note(activity(&format!("a{i}"), "c1", "finished"));
        }
        let kept = states(&log, "c1");
        assert_eq!(kept.len(), ACTIVITY_KEEP);
        assert_eq!(kept[0], ("slow".into(), "started".into()));
        for i in 0..ACTIVITY_KEEP {
            log.note(activity(&format!("r{i}"), "c1", "started"));
        }
        let kept = states(&log, "c1");
        assert_eq!(kept.len(), ACTIVITY_KEEP);
        assert_eq!(kept[0].0, "r0", "all running: the oldest goes");
    }
}
