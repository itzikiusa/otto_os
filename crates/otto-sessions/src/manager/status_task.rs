//! PTY status and what the session waits on its owner for, for one process
//! incarnation.

use super::*;
use crate::attention::Waiting;

impl SessionManager {
    /// The approval dialog or closing question of a live agent, as of its last
    /// status tick. Unread notices are separate: looking at a prompt or a
    /// question does not answer it.
    pub(crate) fn waiting(&self, id: &Id) -> Option<Waiting> {
        self.waiting.get(id).map(|w| w.clone())
    }

    /// Per-session status task: every 2s classify working/idle
    /// ([`status_classify`]); on exit mark `exited` and stop. When an [`OutputScanner`] is
    /// configured, also spawns a sibling task that streams the PTY's live
    /// output into the scanner (mid-session re-auth detection).
    /// `readopted`: `handle` is a held PTY re-adopted after a daemon restart.
    /// Until it prints something new, its status ticks are corrections, not
    /// activity, so they must not stamp `last_active_at` (A14) — the first
    /// tick turns the adoption's `Running` into `Idle`.
    pub(super) fn start_status_task(
        &self,
        session: &Session,
        handle: Arc<PtyHandle>,
        readopted: bool,
    ) {
        let (id, workspace_id) = (session.id.clone(), session.workspace_id.clone());
        let waiting_map = Arc::clone(&self.waiting);
        waiting_map.remove(&id);
        let agents_map = Arc::clone(&self.agents);
        agents_map.remove(&id);
        let provider = session.provider.clone();
        if self.cli_family(&provider) == "muse" {
            if let Some(pid) = handle.pid() {
                self.spawn_muse_id_capture(id.clone(), pid);
            }
        }
        let mut classifier =
            status_classify::StatusClassifier::new(self, session, Arc::clone(&handle), readopted);
        // Mid-session output scan: subscribe to the PTY broadcast and forward
        // chunks to the scanner. Ends when the PTY closes (broadcast Closed).
        if let Some(scanner) = self.output_scanner.clone() {
            let mut rx = handle.subscribe();
            let scan_id = id.clone();
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(chunk) => scanner.on_output(&scan_id, &provider, &chunk),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                scanner.on_session_end(&scan_id);
            });
        }

        // Status-write ownership. This task speaks for ONE process incarnation
        // (`handle`); every lifecycle op (suspend / archive / remove / restart /
        // kill / ensure_live) runs under the session's resume lock and, when it
        // replaces or retires the process, untracks the handle from `live` and
        // writes its own final status. So a write from here is only valid while
        // `live` still maps THIS handle, checked and written under that same
        // lock — a late exit or tick of a superseded incarnation can never
        // overwrite a newer decision (suspend's `Reconnectable`, a respawn's
        // `Running`, or a removed row's `SessionRemoved`).
        let repo = self.repo.clone();
        let events = self.events.clone();
        let live = Arc::clone(&self.live);
        let locks = Arc::clone(&self.resume_locks);
        let suspend_cpu = Arc::clone(&self.suspend_cpu);
        let suspend_hold = Arc::clone(&self.suspend_hold);
        let passive_resume = Arc::clone(&self.passive_resume);
        let auth = self.auth.clone();
        let mcp_tokens = Arc::clone(&self.mcp_tokens);
        let attached = Arc::clone(&self.attached);
        let grid_maps = (Arc::clone(&self.grids), Arc::clone(&self.attached_conns));
        let size_owner = Arc::clone(&self.size_owner);
        let ingest_tokens = Arc::clone(&self.ingest_tokens);
        let confirmed_exits = Arc::clone(&self.confirmed_exits);
        tokio::spawn(async move {
            let mut exit_rx = handle.on_exit();
            let mut current = SessionStatus::Running;
            let mut waiting: Option<Waiting> = None;
            let mut agents = child_agents::AgentsRunning::default();
            // A re-adopted handle's (back-dated) last-output clock: while it
            // still reads this, nothing new happened since the restart.
            let mut adopted_quiet_at = readopted.then(|| handle.last_output_at());
            // Unviewed-history cap (UNVIEWED_HISTORY_AFTER): one in-memory map
            // read per tick; `attach` restores the full cap.
            let mut unviewed_since: Option<std::time::Instant> = None;
            let mut unviewed_capped = false;
            let mut interval = tokio::time::interval(STATUS_TICK);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        if attached.get(&id).is_some_and(|n| *n > 0) {
                            unviewed_since = None;
                            unviewed_capped = false;
                        } else if !unviewed_capped {
                            let since = *unviewed_since.get_or_insert_with(std::time::Instant::now);
                            if since.elapsed() >= UNVIEWED_HISTORY_AFTER {
                                handle.set_history_cap(otto_pty::UNVIEWED_SCROLLBACK_LINES);
                                unviewed_capped = true;
                            }
                        }
                        let next = classifier.next(current).await;
                        let next_waiting = classifier.waiting();
                        let next_agents = classifier.agents();
                        if next != current || next_waiting != waiting.as_ref() || next_agents != agents {
                            // A lifecycle op in flight owns the status right
                            // now: don't wait behind it (a respawn can take
                            // seconds) — retry on the next tick instead.
                            let lock = session_lock(&locks, &id);
                            let Ok(_guard) = lock.try_lock() else {
                                continue;
                            };
                            if !maps_handle(&live, &id, &handle) {
                                // Superseded: the exit arm finishes this task.
                                continue;
                            }
                            if next_agents != agents {
                                agents_map.insert(id.clone(), next_agents);
                                if next_agents.told() != agents.told() {
                                    let _ = events.send(Event::SessionAgents {
                                        session_id: id.clone(),
                                        workspace_id: workspace_id.clone(),
                                        working_agents: next_agents.shown,
                                        waits_for_command: next_agents.command,
                                    });
                                }
                                agents = next_agents;
                            }
                            // A client drops the open question when a session
                            // starts to work. With its agents working it stays
                            // open: say so again.
                            let mut reopened = false;
                            if next != current {
                                reopened = next == SessionStatus::Working && waiting.is_some();
                                let quiet = adopted_quiet_at
                                    .is_some_and(|at| handle.last_output_at() == at);
                                let wrote = if quiet {
                                    repo.update_status_keep_activity(&id, next).await
                                } else {
                                    repo.update_status(&id, next).await
                                };
                                // Announce only what was stored, or the UI and the
                                // row (a reload, a restart) disagree. `current` keeps
                                // the old value, so the next tick retries the write.
                                if let Err(e) = wrote {
                                    tracing::warn!(session = %id, status = ?next, "status write failed; retrying next tick: {e}");
                                    continue;
                                }
                                current = next;
                                if !quiet {
                                    adopted_quiet_at = None;
                                }
                                let _ = events.send(Event::SessionStatus {
                                    session_id: id.clone(),
                                    workspace_id: workspace_id.clone(),
                                    status: next,
                                });
                            }
                            // A dialog or a question can appear or disappear on
                            // an already idle screen. Publish these edges
                            // independently of unread notices and without
                            // stamping new activity.
                            if next_waiting != waiting.as_ref() || reopened {
                                let before = std::mem::replace(&mut waiting, next_waiting.cloned());
                                match &waiting {
                                    Some(w) => waiting_map.insert(id.clone(), w.clone()),
                                    None => waiting_map.remove(&id).map(|(_, w)| w),
                                };
                                for (reason, text) in attention_edges(before.as_ref(), waiting.as_ref()) {
                                    let _ = events.send(Event::SessionAttention {
                                        session_id: id.clone(),
                                        workspace_id: workspace_id.clone(),
                                        reason: reason.into(),
                                        text,
                                    });
                                }
                            }
                        }
                    }
                    code = wait_exit_code(&mut exit_rx) => {
                        let lock = session_lock(&locks, &id);
                        let guard = lock.lock().await;
                        // Evict the dead handle so its emulator + ring buffer
                        // are dropped (no accumulation across many sessions) —
                        // but ONLY if `live` still maps THIS handle. A respawn
                        // (restart/ensure_live) kills this PTY and inserts a
                        // fresh handle under the same id; without the identity
                        // check, this superseded task's exit would evict the new
                        // handle, orphaning its process (alive but untracked, so
                        // suspend/archive never kill it). See `evict_if_same`.
                        let owned = evict_if_same(&live, &id, &handle);
                        confirmed_exits.insert(id.clone(), std::time::SystemTime::now());
                        if owned {
                            // A real exit of the current process (the CLI quit,
                            // crashed, or `kill_session` killed it in place).
                            waiting_map.remove(&id);
                            agents_map.remove(&id);
                            suspend_cpu.remove(&id);
                            suspend_hold.remove(&id);
                            passive_resume.remove(&id);
                            ingest_tokens.remove(&id);
                            // Its MCP credential has no live holder any more
                            // (a resume mints a fresh one).
                            if let Ok(s) = repo.get(&id).await {
                                if let Err(e) = revoke_session_credentials(auth.as_ref(), &mcp_tokens, &s.created_by, &id).await {
                                    tracing::warn!(session = %id, "revoke exited session credentials: {e}");
                                }
                            }
                            // The process IS gone, so viewers hear it either way;
                            // a row left `working`/`idle` is not live (`is_live`
                            // decides resumes) and boot's dormant pass resets it.
                            if let Err(e) = repo.update_status(&id, SessionStatus::Exited).await {
                                tracing::warn!(session = %id, "exit status write failed: {e}");
                            }
                            let _ = events.send(Event::SessionStatus {
                                session_id: id.clone(),
                                workspace_id: workspace_id.clone(),
                                status: SessionStatus::Exited,
                            });
                            // Viewers learn the grid is gone (0×0, ws.md).
                            let (grids, conns) = &grid_maps;
                            grids.publish(&id, || crate::grid::grid_state(&live, conns, &size_owner, &id));
                        } else {
                            // Retired by a lifecycle op that already wrote the
                            // final status (suspend → Reconnectable, restart →
                            // Running, archive/shutdown → Exited, remove → row
                            // gone). Writing `Exited` here was the bug.
                            tracing::debug!(session = %id, code = ?code, "superseded PTY exited; status left to its lifecycle op");
                        }
                        drop(guard);
                        // Don't leak a lock entry for a session nobody else is
                        // serializing on (e.g. one that was just removed).
                        // Strong count 2 = the map + our clone; anyone holding
                        // or queued on it has a clone, so it stays.
                        locks.remove_if(&id, |_, l| Arc::strong_count(l) == 2);
                        break;
                    }
                }
            }
        });
    }
}

/// The `session_attention` events, as `(reason, text)`, that take a client from
/// `before` to `after`. Another question replaces the open one with a single
/// `question_open`.
fn attention_edges(
    before: Option<&Waiting>,
    after: Option<&Waiting>,
) -> impl Iterator<Item = (&'static str, Option<String>)> {
    let closed = before
        .filter(|b| after.is_none_or(|a| a.kind != b.kind))
        .map(|b| (b.reasons().1, None));
    let opened = after.map(|a| (a.reasons().0, a.text.clone()));
    closed.into_iter().chain(opened)
}
