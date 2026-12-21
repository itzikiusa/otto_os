//! Terminal attachments, size and writer ownership, input history and build holds.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use otto_core::Id;
use tokio::sync::broadcast;

use super::{AttachGuard, SessionManager};

impl SessionManager {
    /// Register a WS terminal viewer for `id` (called on attach). Returns an
    /// [`AttachGuard`] that decrements the count on drop, so every WS exit path
    /// (clean close, error, drop) releases the attachment. Each guard carries a
    /// daemon-unique connection id used by the SIZE-AUTHORITY policy below.
    pub fn attach(self: &Arc<Self>, id: &Id) -> AttachGuard {
        static CONN_SEQ: AtomicU64 = AtomicU64::new(1);
        let conn_id = CONN_SEQ.fetch_add(1, Ordering::Relaxed);
        self.touch(id);
        let first = {
            let mut n = self.attached.entry(id.clone()).or_insert(0);
            *n += 1;
            *n == 1
        };
        if first {
            // A long-unviewed session may run with a shallow history cap
            // (see UNVIEWED_HISTORY_AFTER): let it grow again from now.
            if let Some(h) = self.live_handle(id) {
                h.set_history_cap(otto_pty::EMULATOR_SCROLLBACK_LINES);
            }
        }
        self.attached_conns
            .entry(id.clone())
            .or_default()
            .push(conn_id);
        self.publish_grid(id);
        AttachGuard {
            manager: Arc::clone(self),
            id: id.clone(),
            conn_id,
        }
    }

    /// Decrement the attached-viewer count for `id`, removing the entry at zero.
    pub(super) fn detach(&self, id: &Id, conn_id: u64) {
        self.device_viewers.remove(&conn_id);
        // Leaving a pane is the last moment it was used (the cap's LRU clock).
        self.touch(id);
        if let Some(mut e) = self.attached.get_mut(id) {
            *e = e.saturating_sub(1);
            if *e == 0 {
                drop(e);
                self.attached.remove_if(id, |_, &v| v == 0);
            }
        }
        if let Some(mut conns) = self.attached_conns.get_mut(id) {
            conns.retain(|&c| c != conn_id);
            if conns.is_empty() {
                drop(conns);
                self.attached_conns.remove_if(id, |_, v| v.is_empty());
            }
        }
        self.conn_labels.remove(&conn_id);
        let removed_writer = self
            .active_writers
            .remove_if(id, |_, (owner_conn, _)| *owner_conn == conn_id)
            .is_some();
        if removed_writer {
            self.publish_active_writer(id, None);
        }
        // The owner leaving un-owns the grid for the viewers that remain (the
        // leaving socket dropped its receiver before this guard).
        self.publish_grid(id);
        self.grids.forget_if_unwatched(id);
        // Authority is STICKY: a departing owner does NOT release it. While
        // the user is away from the pane the session must keep the pane's
        // grid — releasing let a passive tile/preview re-pin the PTY narrow
        // and everything the agent printed meanwhile stayed hard-wrapped at
        // that width forever (the "old parts of the transcript are half
        // width" damage). The next claim/typing (pane re-attach claims on
        // open) simply takes authority over; a daemon restart clears the map.
    }

    /// SIZE AUTHORITY: the connection that most recently TYPED into a session
    /// owns its PTY size while attached. Multiple viewers share one PTY
    /// (open pane + tiled-overview tile + a phone/share tab), each fitting to
    /// its own box — last-writer-wins let a passive small viewer pin a wide
    /// desktop pane's TUI to ~80 cols (observed live: working sessions stuck
    /// at 80×48/60×47 while their pane was 150 cols). Typing claims the size;
    /// resizes from non-owners are ignored while the owner stays attached.
    pub fn note_input_authority(&self, id: &Id, conn_id: u64) {
        self.claim_input_authority(id, conn_id);
    }

    /// Optimistic [`Self::note_input_authority`] for the terminal socket
    /// (perf 01 N7): typing claims the size the moment the keystroke is
    /// QUEUED, so a `resize` right behind the first keystroke is not judged
    /// against stale authority while the PTY write is still pending. Returns
    /// the previous owner for [`Self::revert_input_authority`].
    pub fn claim_input_authority(&self, id: &Id, conn_id: u64) -> Option<u64> {
        let prev = self
            .grids
            .with_authority(id, || self.size_owner.insert(id.clone(), conn_id));
        if prev != Some(conn_id) {
            self.publish_grid(id);
        }
        prev
    }

    /// Undo an optimistic claim whose write failed — only while `conn_id`
    /// still holds it (a newer claim by someone else stands).
    pub fn revert_input_authority(&self, id: &Id, conn_id: u64, prev: Option<u64>) {
        let reverted = self.grids.with_authority(id, || {
            let mut reverted = false;
            if let dashmap::mapref::entry::Entry::Occupied(mut e) =
                self.size_owner.entry(id.clone())
            {
                if *e.get() == conn_id {
                    reverted = true;
                    match prev {
                        Some(p) => {
                            e.insert(p);
                        }
                        None => {
                            e.remove();
                        }
                    }
                }
            }
            reverted
        });
        if reverted {
            self.publish_grid(id);
        }
    }

    /// Register an identifiable label for an attached WS connection (OT-05.08).
    pub fn register_conn_label(&self, conn_id: u64, label: String) {
        let trimmed = label.trim();
        if !trimmed.is_empty() {
            self.conn_labels.insert(conn_id, trimmed.to_string());
        }
    }

    /// Resolve the display label for `conn_id`, if registered (OT-05.08).
    pub fn conn_label(&self, conn_id: u64) -> Option<String> {
        self.conn_labels.get(&conn_id).map(|e| e.value().clone())
    }

    fn publish_active_writer(
        &self,
        id: &Id,
        writer: Option<(u64, crate::session_p5::WriterLeaseInfo)>,
    ) {
        if let Some(tx) = self.writer_watches.get(id) {
            let _ = tx.send(writer);
        }
    }

    /// Subscribe to active-writer changes for `id` (OT-05.17).
    pub fn writer_watch(
        &self,
        id: &Id,
    ) -> tokio::sync::watch::Receiver<Option<(u64, crate::session_p5::WriterLeaseInfo)>> {
        let current = self.active_writers.get(id).map(|e| e.value().clone());
        self.writer_watches
            .entry(id.clone())
            .or_insert_with(|| tokio::sync::watch::channel(current).0)
            .subscribe()
    }

    /// Current active writer for `id`, if an attached connection holds write control (OT-05.17).
    pub fn active_writer(&self, id: &Id) -> Option<(u64, crate::session_p5::WriterLeaseInfo)> {
        let entry = self.active_writers.get(id).map(|e| e.value().clone())?;
        let attached = self
            .attached_conns
            .get(id)
            .is_some_and(|c| c.contains(&entry.0));
        if attached {
            Some(entry)
        } else {
            self.active_writers.remove_if(id, |_, (c, _)| *c == entry.0);
            None
        }
    }

    /// Evaluate safe reattachment for `conn_id` against any live active writer (OT-05.17).
    pub fn evaluate_writer_reattach(
        &self,
        id: &Id,
        conn_id: u64,
        requester_can_write: bool,
    ) -> crate::session_p5::ReattachOffer {
        let active = self.active_writer(id).map(|(_, info)| info);
        let requester_id = format!("conn-{conn_id}");
        crate::session_p5::evaluate_reattach(active.as_ref(), &requester_id, requester_can_write)
    }

    /// Claim active write control for `conn_id` and notify other viewers (OT-05.17).
    pub fn claim_active_writer(
        &self,
        id: &Id,
        conn_id: u64,
        label: String,
    ) -> crate::session_p5::WriterLeaseInfo {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let info = crate::session_p5::WriterLeaseInfo {
            client_id: format!("conn-{conn_id}"),
            label,
            attached_at_ms: now_ms,
        };
        let changed = self
            .active_writers
            .get(id)
            .is_none_or(|e| e.value().0 != conn_id || e.value().1.label != info.label);
        self.active_writers
            .insert(id.clone(), (conn_id, info.clone()));
        if changed {
            self.publish_active_writer(id, Some((conn_id, info.clone())));
        }
        info
    }

    /// Record an input action with server-verified device origin into the
    /// session activity trail and broadcast it to live viewers (OT-05.14).
    pub fn record_input_trail(
        &self,
        id: &Id,
        origin: crate::session_p5::InputOrigin,
        device_label: Option<String>,
        raw_bytes: &[u8],
    ) -> crate::session_p5::InputTrailEntry {
        let seq = self.input_trail_seq.fetch_add(1, Ordering::Relaxed);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let preview = crate::session_p5::redact_input_preview(raw_bytes);
        let entry = crate::session_p5::InputTrailEntry {
            seq,
            session_id: id.to_string(),
            origin,
            device_label,
            byte_count: raw_bytes.len(),
            preview,
            timestamp_ms: now_ms,
        };
        let trail = self.input_trails.entry(id.clone()).or_insert_with(|| {
            std::sync::Mutex::new(crate::session_p5::SessionInputTrail::new(100))
        });
        if let Ok(mut guard) = trail.lock() {
            guard.record(entry.clone());
        }
        if let Some(tx) = self.input_trail_watches.get(id) {
            let _ = tx.send(entry.clone());
        }
        entry
    }

    /// Return recent input activity trail entries for `id` (OT-05.14).
    pub fn input_trail_entries(&self, id: &Id) -> Vec<crate::session_p5::InputTrailEntry> {
        self.input_trails
            .get(id)
            .and_then(|e| e.lock().ok().map(|g| g.entries().iter().cloned().collect()))
            .unwrap_or_default()
    }

    /// Subscribe to live input trail entries for `id` (OT-05.14).
    pub fn subscribe_input_trail(
        &self,
        id: &Id,
    ) -> broadcast::Receiver<crate::session_p5::InputTrailEntry> {
        self.input_trail_watches
            .entry(id.clone())
            .or_insert_with(|| broadcast::channel(64).0)
            .subscribe()
    }

    /// Arm a build-scoped stay-awake hold that prevents idle/cap suspension
    /// only until `build_id` exits (OT-05.15).
    pub fn arm_stay_awake_until_build_exits(
        &self,
        id: &Id,
        build_id: String,
        command: String,
    ) -> crate::session_p5::StayAwakeScope {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let state = self.build_stay_awake.entry(id.clone()).or_insert_with(|| {
            std::sync::Mutex::new(crate::session_p5::BuildStayAwakeState::default())
        });
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.arm_until_build_exits(build_id, command, now_ms);
        guard.scope().clone()
    }

    /// Release a build-scoped stay-awake hold when its build exits, leaving
    /// independently pinned (`keep_alive`) sessions untouched (OT-05.15).
    pub fn release_stay_awake_on_build_exit(
        &self,
        id: &Id,
        build_id: Option<&str>,
        exit_code: i32,
    ) -> bool {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let Some(state) = self.build_stay_awake.get(id) else {
            return false;
        };
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.on_build_exited(build_id, exit_code, now_ms)
    }

    /// Clear any active build-scoped stay-awake hold on `id` (OT-05.15).
    pub fn clear_stay_awake(&self, id: &Id) {
        if let Some(state) = self.build_stay_awake.get(id) {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.clear();
        }
    }

    /// Current build-scoped stay-awake state for `id` (OT-05.15).
    pub fn stay_awake_scope(&self, id: &Id) -> crate::session_p5::StayAwakeScope {
        self.build_stay_awake
            .get(id)
            .map(|s| s.lock().unwrap_or_else(|e| e.into_inner()).scope().clone())
            .unwrap_or(crate::session_p5::StayAwakeScope::Off)
    }

    /// True while a build-scoped stay-awake hold is active for `id` (OT-05.15).
    pub fn has_build_stay_awake(&self, id: &Id) -> bool {
        self.build_stay_awake
            .get(id)
            .is_some_and(|s| s.lock().unwrap_or_else(|e| e.into_inner()).keeps_awake())
    }

    /// `id`'s grid + ATTACHED size owner as viewers see it (crate::grid).
    pub fn grid_state(&self, id: &Id) -> crate::grid::GridState {
        crate::grid::grid_state(&self.live, &self.attached_conns, &self.size_owner, id)
    }

    /// Subscribe to `id`'s grid feed (the WS loop sends each change).
    pub fn grid_watch(&self, id: &Id) -> tokio::sync::watch::Receiver<crate::grid::GridState> {
        self.grids.watch(id, || self.grid_state(id))
    }

    /// Push `id`'s grid to its viewers when it changed (every resize and
    /// size-authority change calls this).
    pub fn publish_grid(&self, id: &Id) {
        self.grids.publish(id, || self.grid_state(id));
    }

    /// Whether `conn_id` may resize `id` under the size-authority policy:
    /// yes when it IS the owner, or when nobody has ever claimed/typed (a
    /// session only ever watched by claim-less embeds — e.g. a vault-run or
    /// workflow panel — is sized by whoever views it). Once claimed, only a
    /// newer claim/typing transfers the right — never a passive viewer, not
    /// even while the owner is detached (see the sticky note in `detach`).
    pub fn may_resize(&self, id: &Id, conn_id: u64) -> bool {
        match self.size_owner.get(id).map(|e| *e) {
            None => true,
            Some(owner) => owner == conn_id,
        }
    }

    /// Distinct terminal sessions attached through this owner's device token.
    /// Multiple panes watching the same session still count once.
    pub fn device_session_ids(&self, owner: &Id, device: &Id) -> Vec<Id> {
        let mut ids = Vec::new();
        for viewer in &self.device_viewers {
            let (user_id, device_id, session_id) = viewer.value();
            if user_id == owner && device_id == device {
                ids.push(session_id.clone());
            }
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Number of WS terminal viewers currently attached to `id`.
    pub fn attached_count(&self, id: &Id) -> usize {
        self.attached.get(id).map(|e| *e).unwrap_or(0)
    }

    /// True when at least one WS viewer is attached to `id`.
    pub fn is_attached(&self, id: &Id) -> bool {
        self.attached_count(id) > 0
    }
}
