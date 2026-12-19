//! Per-session entity projection with secondary indexes for O(page) paging
//! and O(1) streaming-item lookup.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Utc};
use otto_core::agent_runtime::{
    McpServerStatus, PlanArtifact, ProviderCommand, ProviderSession, ProviderThread, ProviderTurn,
    RuntimeEvent, RuntimeEventBody, RuntimeRequest, RuntimeSnapshot, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use otto_core::Id;
use otto_state::{RawRuntimeEntityRow, RuntimeEntityRow};

use super::{
    paging, QueuedRecord, K_COMMANDS, K_ITEM, K_MCP, K_PLAN, K_QUEUE, K_REQUEST, K_SESSION,
    K_THREAD, K_TURN,
};

/// Ordered turn index entry carrying precomputed prefix maxima of item ordinals
/// so cursor paging seeks directly in O(log T) and reads prefix bounds in O(1).
#[derive(Clone, Debug)]
pub(super) struct TurnIndexEntry {
    pub(super) ordinal: u32,
    pub(super) id: Id,
    pub(super) max_item_ord: u32,
    pub(super) prefix_max_item_ord: u32,
}

/// Every entity's latest state (+ the sequence that set it).
#[derive(Default)]
pub(crate) struct Projection {
    pub(super) session: Option<ProviderSession>,
    pub(super) thread: Option<ProviderThread>,
    pub(super) turns: HashMap<Id, ProviderTurn>,
    /// Ascending turn entries with running `prefix_max_item_ord` for O(log T)
    /// cursor seek and O(1) prefix-max queries during paging.
    pub(super) turn_entries: Vec<TurnIndexEntry>,
    /// Ascending ordinals of non-terminal turns for O(1) earliest-pinned lookup.
    pub(super) open_turn_ordinals: BTreeSet<u32>,
    pub(super) items: HashMap<Id, TurnItem>,
    /// Turn id → item ids belonging to that turn.
    pub(super) items_by_turn: HashMap<Id, Vec<Id>>,
    /// Turn id → max item ordinal within that turn.
    pub(super) turn_max_item_ord: HashMap<Id, u32>,
    /// Turnless items (`turn_id: None`) keyed by ascending ordinal.
    pub(super) turnless_items: BTreeMap<u32, Id>,
    /// Parent subagent item id → child item ids.
    pub(super) children_by_parent: HashMap<Id, Vec<Id>>,
    /// Item ids currently in an open (`status.is_open()`) state.
    pub(super) open_item_ids: HashSet<Id>,
    /// Cached `(full_lines, compact_lines)` per item id, updated on upsert.
    pub(super) item_lines: HashMap<Id, (usize, usize)>,
    /// Incremental `(byte_len, newline_count)` for streaming assistant/reasoning
    /// text items so delta appends update `item_lines` in O(delta).
    pub(super) streaming_text_stats: HashMap<Id, (usize, usize)>,
    /// O(1) index of item IDs currently in `is_streaming()` state for fast
    /// holder checkpoints without scanning all `M` historical items.
    pub(super) streaming_ids: HashSet<Id>,
    pub(super) requests: HashMap<Id, RuntimeRequest>,
    /// request id → its `approval_request` item id.
    pub(super) request_items: HashMap<Id, Id>,
    pub(super) plans: HashMap<String, PlanArtifact>,
    /// Messages waiting for the running turn to end, oldest first.
    pub(super) queue: Vec<QueuedRecord>,
    /// The agent's own slash commands.
    pub(super) commands: Vec<ProviderCommand>,
    /// The MCP servers its agent has (`provider_lists`).
    pub(super) mcp_servers: Vec<McpServerStatus>,
    pub(super) next_item_ordinal: u32,
    pub(super) next_turn_ordinal: u32,
    /// The latest boundary or regular request determines whether a recovery
    /// handoff is still waiting. Rows can hydrate in any order on restart.
    context_ordinal: u32,
    pub(super) context_has_prompt: bool,
    pub(super) pending_recovery: Option<Id>,
}

impl Projection {
    fn recompute_prefix_max_from(&mut self, start: usize) {
        let mut running = if start == 0 {
            0
        } else {
            self.turn_entries[start - 1].prefix_max_item_ord
        };
        for e in &mut self.turn_entries[start..] {
            running = running.max(e.max_item_ord);
            e.prefix_max_item_ord = running;
        }
    }

    fn propagate_prefix_max_from(&mut self, start: usize, new_max: u32) {
        for e in &mut self.turn_entries[start..] {
            if e.prefix_max_item_ord >= new_max {
                break;
            }
            e.prefix_max_item_ord = new_max;
        }
    }

    fn turn_entry_index_by_ordinal(&self, ordinal: u32) -> Option<usize> {
        if let Some(last) = self.turn_entries.last() {
            if last.ordinal == ordinal {
                return Some(self.turn_entries.len() - 1);
            }
        }
        self.turn_entries
            .binary_search_by_key(&ordinal, |e| e.ordinal)
            .ok()
    }

    fn update_turn_max_item_ord(&mut self, tid: &Id, new_max: u32) {
        let Some(ord) = self.turns.get(tid).map(|t| t.ordinal) else {
            return;
        };
        let Some(idx) = self.turn_entry_index_by_ordinal(ord) else {
            return;
        };
        if self.turn_entries[idx].max_item_ord < new_max {
            self.turn_entries[idx].max_item_ord = new_max;
            self.propagate_prefix_max_from(idx, new_max);
        }
    }

    fn rebuild_turn_entries(&mut self) {
        self.turn_entries.clear();
        self.turn_entries.reserve(self.turns.len());
        for t in self.turns.values() {
            let max_item_ord = self.turn_max_item_ord.get(&t.id).copied().unwrap_or(0);
            self.turn_entries.push(TurnIndexEntry {
                ordinal: t.ordinal,
                id: t.id.clone(),
                max_item_ord,
                prefix_max_item_ord: 0,
            });
        }
        self.turn_entries.sort_by_key(|e| e.ordinal);
        self.recompute_prefix_max_from(0);
    }

    pub(super) fn upsert_turn_entry(&mut self, turn: ProviderTurn) {
        if let Some(old) = self.turns.get(&turn.id) {
            if old.ordinal != turn.ordinal {
                self.open_turn_ordinals.remove(&old.ordinal);
                if let Some(old_idx) = self.turn_entry_index_by_ordinal(old.ordinal) {
                    self.turn_entries.remove(old_idx);
                    self.recompute_prefix_max_from(old_idx);
                }
            }
        }
        if turn.status.is_terminal() {
            self.open_turn_ordinals.remove(&turn.ordinal);
        } else {
            self.open_turn_ordinals.insert(turn.ordinal);
        }

        let max_item_ord = self.turn_max_item_ord.get(&turn.id).copied().unwrap_or(0);
        if self
            .turn_entries
            .last()
            .is_some_and(|e| e.ordinal == turn.ordinal)
        {
            let last_idx = self.turn_entries.len() - 1;
            let prev = if last_idx == 0 {
                0
            } else {
                self.turn_entries[last_idx - 1].prefix_max_item_ord
            };
            let entry = &mut self.turn_entries[last_idx];
            entry.id = turn.id.clone();
            entry.max_item_ord = max_item_ord;
            entry.prefix_max_item_ord = prev.max(max_item_ord);
        } else if self
            .turn_entries
            .last()
            .is_none_or(|e| e.ordinal < turn.ordinal)
        {
            let prev = self
                .turn_entries
                .last()
                .map_or(0, |e| e.prefix_max_item_ord);
            self.turn_entries.push(TurnIndexEntry {
                ordinal: turn.ordinal,
                id: turn.id.clone(),
                max_item_ord,
                prefix_max_item_ord: prev.max(max_item_ord),
            });
        } else {
            match self
                .turn_entries
                .binary_search_by_key(&turn.ordinal, |e| e.ordinal)
            {
                Ok(idx) => {
                    self.turn_entries[idx].id = turn.id.clone();
                    self.turn_entries[idx].max_item_ord = max_item_ord;
                    self.recompute_prefix_max_from(idx);
                }
                Err(idx) => {
                    self.turn_entries.insert(
                        idx,
                        TurnIndexEntry {
                            ordinal: turn.ordinal,
                            id: turn.id.clone(),
                            max_item_ord,
                            prefix_max_item_ord: 0,
                        },
                    );
                    self.recompute_prefix_max_from(idx);
                }
            }
        }
        self.turns.insert(turn.id.clone(), turn);
    }

    /// Append a streaming text delta in place onto an existing
    /// `AssistantMessage` or `Reasoning` item, updating byte/newline counts and
    /// cached line estimates in O(delta) with zero full-string clones or scans.
    /// Returns `true` if the item existed with a text-streaming kind.
    pub(super) fn append_streaming_text(
        &mut self,
        item_id: &str,
        delta: &str,
        now_utc: DateTime<Utc>,
    ) -> bool {
        let Some(item) = self.items.get_mut(item_id) else {
            return false;
        };
        let text = match &mut item.kind {
            TurnItemKind::AssistantMessage {
                text, streaming, ..
            }
            | TurnItemKind::Reasoning { text, streaming } => {
                *streaming = true;
                text
            }
            _ => return false,
        };
        let delta_bytes = delta.len();
        let delta_newlines = delta.bytes().filter(|&b| b == b'\n').count();
        let (prev_bytes, prev_newlines) = match self.streaming_text_stats.get(item_id).copied() {
            Some((b, nl)) if b == text.len() => (b, nl),
            _ => (text.len(), text.bytes().filter(|&b| b == b'\n').count()),
        };
        text.push_str(delta);
        item.status = TurnItemStatus::Running;
        item.completed_at = None;
        item.updated_at = now_utc;

        let new_bytes = prev_bytes + delta_bytes;
        let new_newlines = prev_newlines + delta_newlines;
        let est = paging::text_lines_from_counts(new_bytes, new_newlines).max(1);
        if let Some(slot) = self.streaming_text_stats.get_mut(item_id) {
            *slot = (new_bytes, new_newlines);
        } else {
            self.streaming_text_stats
                .insert(item_id.to_owned(), (new_bytes, new_newlines));
        }
        if let Some(slot) = self.item_lines.get_mut(item_id) {
            *slot = (est, est);
        } else {
            self.item_lines.insert(item_id.to_owned(), (est, est));
        }
        if !self.streaming_ids.contains(item_id) {
            self.streaming_ids.insert(item_id.to_owned());
        }
        if !self.open_item_ids.contains(item_id) {
            self.open_item_ids.insert(item_id.to_owned());
        }
        true
    }

    pub(super) fn upsert_item_entry(&mut self, item: TurnItem) {
        let id = item.id.clone();
        if item.ordinal >= self.context_ordinal {
            match &item.kind {
                TurnItemKind::SessionBoundary { handoff } => {
                    self.context_ordinal = item.ordinal;
                    self.context_has_prompt = false;
                    self.pending_recovery = (handoff.is_some()
                        && id.starts_with(super::reopen::RECOVERY_PREFIX))
                    .then(|| id.clone());
                }
                TurnItemKind::UserMessage { text, .. }
                    if item.status == TurnItemStatus::Completed
                        && id.ends_with(":user")
                        && !crate::driver::is_slash_command(text) =>
                {
                    self.context_ordinal = item.ordinal;
                    self.context_has_prompt = true;
                    self.pending_recovery = None;
                }
                _ => {}
            }
        }
        let is_streaming = item.is_streaming();
        if is_streaming {
            self.streaming_ids.insert(id.clone());
        } else {
            self.streaming_ids.remove(&id);
        }
        if item.status.is_open() {
            self.open_item_ids.insert(id.clone());
        } else {
            self.open_item_ids.remove(&id);
        }
        match &item.kind {
            TurnItemKind::AssistantMessage { text, .. } | TurnItemKind::Reasoning { text, .. } => {
                let newlines = text.bytes().filter(|&b| b == b'\n').count();
                let est = paging::text_lines_from_counts(text.len(), newlines).max(1);
                self.item_lines.insert(id.clone(), (est, est));
                if is_streaming {
                    self.streaming_text_stats
                        .insert(id.clone(), (text.len(), newlines));
                } else {
                    self.streaming_text_stats.remove(&id);
                }
            }
            _ => {
                self.streaming_text_stats.remove(&id);
                let lines = paging::estimate_item_lines_pair(&item);
                self.item_lines.insert(id.clone(), lines);
            }
        }

        let mut need_turn_insert = true;
        let mut need_parent_insert = true;
        let mut moved_from_turn: Option<(Id, u32)> = None;
        if let Some(old) = self.items.get(&id) {
            if old.turn_id == item.turn_id && old.ordinal == item.ordinal {
                need_turn_insert = false;
            } else {
                match &old.turn_id {
                    Some(old_tid) => {
                        if let Some(v) = self.items_by_turn.get_mut(old_tid) {
                            v.retain(|x| x != &id);
                        }
                        moved_from_turn = Some((old_tid.clone(), old.ordinal));
                    }
                    None => {
                        if self.turnless_items.get(&old.ordinal) == Some(&id) {
                            self.turnless_items.remove(&old.ordinal);
                        }
                    }
                }
            }
            if old.parent_item_id == item.parent_item_id {
                need_parent_insert = false;
            } else if let Some(old_pid) = &old.parent_item_id {
                if let Some(v) = self.children_by_parent.get_mut(old_pid) {
                    v.retain(|x| x != &id);
                }
            }
        }
        if need_turn_insert {
            match &item.turn_id {
                Some(tid) => {
                    self.items_by_turn
                        .entry(tid.clone())
                        .or_default()
                        .push(id.clone());
                }
                None => {
                    self.turnless_items.insert(item.ordinal, id.clone());
                }
            }
        }
        if let Some((old_tid, old_ord)) = moved_from_turn {
            if self.turn_max_item_ord.get(&old_tid).copied() == Some(old_ord) {
                let recomputed = self
                    .items_by_turn
                    .get(&old_tid)
                    .map(|ids| {
                        ids.iter()
                            .filter_map(|iid| self.items.get(iid).map(|it| it.ordinal))
                            .max()
                            .unwrap_or(0)
                    })
                    .unwrap_or(0);
                self.turn_max_item_ord.insert(old_tid.clone(), recomputed);
                if let Some(ord) = self.turns.get(&old_tid).map(|t| t.ordinal) {
                    if let Some(idx) = self.turn_entry_index_by_ordinal(ord) {
                        self.turn_entries[idx].max_item_ord = recomputed;
                        self.recompute_prefix_max_from(idx);
                    }
                }
            }
        }
        if let Some(tid) = &item.turn_id {
            let max_ord = self.turn_max_item_ord.entry(tid.clone()).or_insert(0);
            if item.ordinal > *max_ord {
                *max_ord = item.ordinal;
                self.update_turn_max_item_ord(tid, item.ordinal);
            }
        }
        if need_parent_insert {
            if let Some(pid) = &item.parent_item_id {
                self.children_by_parent
                    .entry(pid.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
        self.items.insert(id, item);
    }

    pub(super) fn load_raw(rows: Vec<RawRuntimeEntityRow>) -> Self {
        let mut p = Projection::default();
        for r in rows {
            let s = r.payload_json.as_str();
            match r.kind.as_str() {
                K_SESSION => p.session = serde_json::from_str(s).ok(),
                K_THREAD => p.thread = serde_json::from_str(s).ok(),
                K_TURN => {
                    if let Ok(t) = serde_json::from_str::<ProviderTurn>(s) {
                        p.next_turn_ordinal = p.next_turn_ordinal.max(t.ordinal);
                        if let Some(old) = p.turns.get(&t.id) {
                            if old.ordinal != t.ordinal {
                                p.open_turn_ordinals.remove(&old.ordinal);
                            }
                        }
                        if t.status.is_terminal() {
                            p.open_turn_ordinals.remove(&t.ordinal);
                        } else {
                            p.open_turn_ordinals.insert(t.ordinal);
                        }
                        p.turns.insert(t.id.clone(), t);
                    }
                }
                K_ITEM => {
                    if let Ok(mut i) = serde_json::from_str::<TurnItem>(s) {
                        crate::diff_compact::bound_item_in_place(&mut i);
                        p.next_item_ordinal = p.next_item_ordinal.max(i.ordinal);
                        if let TurnItemKind::ApprovalRequest { request_id, .. } = &i.kind {
                            p.request_items.insert(request_id.clone(), i.id.clone());
                        }
                        p.upsert_item_entry(i);
                    }
                }
                K_REQUEST => {
                    if let Ok(q) = serde_json::from_str::<RuntimeRequest>(s) {
                        p.requests.insert(q.id.clone(), q);
                    }
                }
                K_PLAN => {
                    if let Ok(pl) = serde_json::from_str::<PlanArtifact>(s) {
                        p.plans.insert(pl.id.clone(), pl);
                    }
                }
                K_QUEUE => {
                    p.queue = serde_json::from_str(s).unwrap_or_default();
                }
                K_COMMANDS => {
                    p.commands = serde_json::from_str(s).unwrap_or_default();
                }
                K_MCP => p.mcp_servers = serde_json::from_str(s).unwrap_or_default(),
                _ => {}
            }
        }
        p.rebuild_turn_entries();
        p
    }

    pub(super) fn snapshot(&self) -> RuntimeSnapshot {
        self.snapshot_compact(false)
    }

    pub(super) fn snapshot_compact(&self, compact: bool) -> RuntimeSnapshot {
        self.capture_full(compact).into_snapshot()
    }

    /// Fold one event in; returns the `(kind, entity_id)` to persist off-lock,
    /// avoiding `serde_json::to_value` serialization while holding `live.lock()`.
    pub(super) fn apply(
        &mut self,
        body: &RuntimeEventBody,
        _seq: u64,
    ) -> Option<(&'static str, String)> {
        match body {
            RuntimeEventBody::ProviderSessionUpdated { provider_session } => {
                self.session = Some(provider_session.clone());
                Some((K_SESSION, "session".into()))
            }
            RuntimeEventBody::ProviderThreadUpdated { provider_thread } => {
                self.thread = Some(provider_thread.clone());
                Some((K_THREAD, "thread".into()))
            }
            RuntimeEventBody::ProviderTurnUpdated { provider_turn } => {
                let id = provider_turn.id.clone();
                self.upsert_turn_entry(provider_turn.clone());
                Some((K_TURN, id))
            }
            RuntimeEventBody::TurnItemUpdated { turn_item } => {
                if let TurnItemKind::ApprovalRequest { request_id, .. } = &turn_item.kind {
                    self.request_items
                        .insert(request_id.clone(), turn_item.id.clone());
                }
                let existed = self.items.contains_key(&turn_item.id);
                let id = turn_item.id.clone();
                self.upsert_item_entry(turn_item.clone());
                // Streaming text is written once it settles (T3 Code persists
                // every update; the settled item carries the whole text).
                // Open subagent cards likewise persist on initial creation and
                // settlement, skipping intermediate `sub_calls` churn.
                let skip_db = turn_item.is_streaming()
                    || (existed
                        && matches!(turn_item.kind, TurnItemKind::Subagent { .. })
                        && turn_item.status.is_open());
                (!skip_db).then_some((K_ITEM, id))
            }
            RuntimeEventBody::RuntimeRequestUpdated { runtime_request } => {
                let id = runtime_request.id.clone();
                self.requests.insert(id.clone(), runtime_request.clone());
                Some((K_REQUEST, id))
            }
            RuntimeEventBody::PlanUpdated { plan } => {
                let id = plan.id.clone();
                self.plans.insert(id.clone(), plan.clone());
                Some((K_PLAN, id))
            }
            RuntimeEventBody::CommandsUpdated { commands } => {
                self.commands = commands.clone();
                Some((K_COMMANDS, "commands".into()))
            }
            RuntimeEventBody::McpServersUpdated { mcp_servers } => {
                self.mcp_servers = mcp_servers.clone();
                Some((K_MCP, K_MCP.into()))
            }
            // The queue's row (the whole prompts) is written by `emit_queue`.
            RuntimeEventBody::CommandOutputDelta { .. }
            | RuntimeEventBody::TurnTerminal { .. }
            | RuntimeEventBody::QueueUpdated { .. }
            | RuntimeEventBody::SessionClosed
            | RuntimeEventBody::SessionDeleted => None,
        }
    }
}

/// Serialize one surviving deduplicated event into a `RuntimeEntityRow` off
/// the session mutex (called inside the per-session `persister` task).
pub(super) fn entity_row_from_event(
    kind: &'static str,
    entity_id: String,
    ev: &RuntimeEvent,
) -> Option<RuntimeEntityRow> {
    let payload = match &ev.body {
        RuntimeEventBody::ProviderSessionUpdated { provider_session } => {
            serde_json::to_value(provider_session).ok()?
        }
        RuntimeEventBody::ProviderThreadUpdated { provider_thread } => {
            serde_json::to_value(provider_thread).ok()?
        }
        RuntimeEventBody::ProviderTurnUpdated { provider_turn } => {
            serde_json::to_value(provider_turn).ok()?
        }
        RuntimeEventBody::TurnItemUpdated { turn_item } => serde_json::to_value(turn_item).ok()?,
        RuntimeEventBody::RuntimeRequestUpdated { runtime_request } => {
            serde_json::to_value(runtime_request).ok()?
        }
        RuntimeEventBody::PlanUpdated { plan } => serde_json::to_value(plan).ok()?,
        RuntimeEventBody::CommandsUpdated { commands } => serde_json::to_value(commands).ok()?,
        RuntimeEventBody::McpServersUpdated { mcp_servers } => {
            serde_json::to_value(mcp_servers).ok()?
        }
        _ => return None,
    };
    Some(RuntimeEntityRow {
        kind: kind.into(),
        entity_id,
        sequence: ev.sequence,
        payload,
    })
}
