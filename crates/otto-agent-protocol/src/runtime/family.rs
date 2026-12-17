//! One Stop for a thread and its subagents (T3 Code: "Stop on a thread also
//! stops the subagents it delegated to", `task_cancel`, MIT, Copyright (c)
//! 2026 T3 Tools Inc.): the thread's running turn, and every open subagent
//! opened from it — and theirs — with its turn and its background work; with
//! `background`, the thread's own background work too (the waiting line's
//! Stop). A subagent stopped this way does not wake the thread again: its
//! "was stopped" reply is dropped (the notice still says it), and replies
//! already queued for the thread are removed.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use otto_core::agent_runtime::{FamilyStopResp, RuntimeSessionStatus};

use super::*;

/// How long after a family stop a subagent's "stopped" reply is dropped
/// (its interrupted turn ends asynchronously).
const QUIET: Duration = Duration::from_secs(20);

fn stopped() -> &'static Mutex<HashMap<Id, Instant>> {
    static S: std::sync::OnceLock<Mutex<HashMap<Id, Instant>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

/// Whether session `sid` was stopped with its family within [`QUIET`]
/// (its reply then wakes nobody).
pub(super) fn recently_stopped(sid: &Id) -> bool {
    let mut m = stopped().lock().unwrap_or_else(|e| e.into_inner());
    m.retain(|_, at| at.elapsed() < QUIET);
    m.contains_key(sid)
}

fn mark_stopped(ids: &[Id]) {
    let mut quiet = stopped().lock().unwrap_or_else(|e| e.into_inner());
    for sid in ids {
        quiet.insert(sid.clone(), Instant::now());
    }
}

/// `id`, then every open thread opened below it, in order — below a closed
/// one too (it may still have open ones under it).
pub(super) fn family_ids(id: &Id, rows: &[RuntimeSession]) -> Vec<Id> {
    let mut children: HashMap<Id, Vec<&Id>> = HashMap::with_capacity(rows.len());
    let mut closed: HashSet<&Id> = HashSet::new();
    for r in rows {
        if r.status == RuntimeSessionStatus::Closed {
            closed.insert(&r.id);
        }
        if let Some(o) = r.child_of() {
            children.entry(o.id).or_default().push(&r.id);
        }
    }
    let mut ids = vec![id.clone()];
    let mut seen: HashSet<&Id> = HashSet::with_capacity(rows.len() + 1);
    seen.insert(id);
    let mut i = 0;
    while i < ids.len() {
        if let Some(kids) = children.get(&ids[i]) {
            for &kid in kids {
                if seen.insert(kid) {
                    ids.push(kid.clone());
                }
            }
        }
        i += 1;
    }
    let mut first = true;
    ids.retain(|s| std::mem::take(&mut first) || !closed.contains(s));
    ids
}

impl AgentRuntime {
    /// `id` and every open thread opened below it (a step's sub-threads),
    /// `id` a sub-thread itself too.
    pub async fn family(&self, id: &Id) -> Vec<Id> {
        let Ok(me) = self.get(id).await else {
            return vec![id.clone()];
        };
        let rows = self
            .linked(me.parent_id.as_ref().unwrap_or(&me.id))
            .await
            .unwrap_or_default();
        family_ids(id, &rows)
    }

    /// A linked group by its root, closed members included, live state
    /// applied — not the person's 500-row list, which leaves engine threads
    /// out and drops old members.
    pub(super) async fn linked(&self, root: &Id) -> Result<Vec<RuntimeSession>> {
        let recs = self.inner.repo.list_linked(root).await?;
        Ok(self.with_live(recs))
    }

    /// `POST /runtime-sessions/{id}/stop-family`.
    pub async fn stop_family(&self, id: &Id, background: bool) -> Result<FamilyStopResp> {
        let me = self.get(id).await?;
        let rows = self.linked(me.parent_id.as_ref().unwrap_or(&me.id)).await?;
        let ids = family_ids(id, &rows);
        // Only what it delegated to is quiet: the thread Stop was pressed on,
        // when itself a subagent, still tells its lead it was stopped.
        mark_stopped(&ids[1..]);
        let mut out = FamilyStopResp {
            subagents: ids.len().saturating_sub(1) as u32,
            ..FamilyStopResp::default()
        };
        for (n, sid) in ids.iter().enumerate() {
            // Before its turn ends: a queued reply must not start a new one.
            self.drop_wakes(sid).await;
            if self.interrupt(sid).await.unwrap_or(false) {
                out.turns += 1;
            }
            let bg = (n > 0 || background) && self.background_count(sid).await.unwrap_or(0) > 0;
            if bg {
                if let Ok(r) = self.stop_all_tasks(sid).await {
                    out.tasks += r.results.len() as u32;
                }
            }
        }
        Ok(out)
    }

    /// Remove the subagent replies waiting in `id`'s queue.
    async fn drop_wakes(&self, id: &Id) {
        let Ok(live) = self.live(id).await else {
            return;
        };
        if !live.lock().proj.queue.iter().any(|q| q.wake.is_some()) {
            return;
        }
        let _prompt = live.prompt_lock.lock().await;
        let mut st = live.lock();
        if st.proj.queue.iter().any(|q| q.wake.is_some()) {
            st.proj.queue.retain(|q| q.wake.is_none());
            emit_queue(&self.inner, &live, &mut st);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::agent_runtime::{ChildOpener, RuntimeAccessMode, RuntimeProvider};

    fn row(id: &str, of: Option<&str>, status: RuntimeSessionStatus) -> RuntimeSession {
        RuntimeSession {
            title_auto: false,
            id: id.into(),
            workspace_id: "w".into(),
            provider: RuntimeProvider::Codex,
            title: id.into(),
            cwd: "/tmp".into(),
            model: None,
            effort: None,
            native_thread_id: None,
            status,
            access_mode: RuntimeAccessMode::ApprovalRequired,
            created_by: "u".into(),
            created_at: Utc::now(),
            last_active_at: Utc::now(),
            last_sequence: 0,
            parent_id: of.map(|_| "lead".into()),
            ui_control: None,
            background_tasks: Vec::new(),
            capabilities: Default::default(),
            meta: of.map(|o| children::child_meta(&o.into(), ChildOpener::Agent)),
            last_turn_status: None,
            last_error_class: None,
        }
    }

    #[test]
    fn the_family_is_the_thread_its_open_subagents_and_theirs() {
        use RuntimeSessionStatus::{Closed, Idle, Working};
        let rows = [
            row("lead", None, Working),
            row("a", Some("lead"), Working),
            row("b", Some("lead"), Closed),
            row("a1", Some("a"), Idle),
            row("b1", Some("b"), Working),
            row("x", Some("other"), Working),
        ];
        let ids: Vec<String> = family_ids(&"lead".into(), &rows)
            .iter()
            .map(|i| i.to_string())
            .collect();
        assert_eq!(ids, ["lead", "a", "a1", "b1"], "below a closed one too");
    }

    #[test]
    fn a_stopped_family_stays_quiet_for_a_while() {
        let id: Id = "quiet-test".into();
        assert!(!recently_stopped(&id));
        stopped().lock().unwrap().insert(id.clone(), Instant::now());
        assert!(recently_stopped(&id));
    }
}
