//! Tail snapshot slicing and cursor-based older-turn pagination for
//! `GET /runtime-sessions/{id}/events`.

use std::collections::HashSet;
use std::ops::Bound;

use otto_core::agent_runtime::{
    McpServerStatus, PlanArtifact, ProviderCommand, ProviderSession, ProviderThread, ProviderTurn,
    RuntimeReplay, RuntimeRequest, RuntimeRequestStatus, RuntimeSnapshot, TurnItem, TurnItemKind,
};
use otto_core::{Id, Result};

use super::{
    flush_held, poll_driver_sideband, AgentRuntime, Projection, QueuedRecord, MAX_REPLAY_BYTES,
    MAX_REPLAY_EVENTS,
};

const MAX_TAIL_TURNS: usize = 200;
const MAX_PAGE_TURNS: usize = 100;
const COMPACT_TAIL_MAX_ITEMS: usize = 320;
const COMPACT_MAX_ITEMS_WITH_LINES: usize = 600;
const MIN_MAX_LINES: usize = 100;
const MAX_MAX_LINES: usize = 50_000;

#[inline]
pub(super) fn text_lines_from_counts(byte_len: usize, newlines: usize) -> usize {
    if byte_len == 0 {
        0
    } else {
        1 + newlines + byte_len / 100
    }
}

fn text_lines(s: &str) -> usize {
    text_lines_from_counts(s.len(), s.bytes().filter(|&b| b == b'\n').count())
}

/// Compute `(full_lines, compact_lines)` for `item` in a single pass so
/// projection inserts don't scan large `TurnItem` text/diff/output fields twice.
pub(super) fn estimate_item_lines_pair(item: &TurnItem) -> (usize, usize) {
    let settled = !item.status.is_open() && !item.is_streaming();
    let err_lines = item.error.as_deref().map_or(0, text_lines);
    match &item.kind {
        TurnItemKind::UserMessage { text, attachments } => {
            let n = text_lines(text).max(1) + attachments.len();
            (n, n)
        }
        TurnItemKind::AssistantMessage { text, .. } | TurnItemKind::Reasoning { text, .. } => {
            let n = text_lines(text).max(1);
            (n, n)
        }
        TurnItemKind::TodoList {
            steps, explanation, ..
        } => {
            let n = 1 + steps.len() + explanation.as_deref().map_or(0, text_lines);
            (n, n)
        }
        TurnItemKind::FileChange {
            diff_str,
            old_str,
            new_str,
            ..
        } => {
            let full = 1
                + diff_str.as_deref().map_or(0, text_lines)
                + old_str.as_deref().map_or(0, text_lines)
                + new_str.as_deref().map_or(0, text_lines)
                + err_lines;
            let compact = if settled { 2 + err_lines } else { full };
            (full, compact)
        }
        TurnItemKind::CommandExecution { input, output, .. } => {
            let full =
                text_lines(input).max(1) + output.as_deref().map_or(0, text_lines) + err_lines;
            let compact = if settled { 2 + err_lines } else { full };
            (full, compact)
        }
        TurnItemKind::DynamicTool {
            input,
            output,
            images,
            ..
        } => {
            let full = 2
                + input.as_str().map_or(1, text_lines)
                + output.as_deref().map_or(0, text_lines)
                + images.len()
                + err_lines;
            let compact = if settled {
                2 + images.len() + err_lines
            } else {
                full
            };
            (full, compact)
        }
        TurnItemKind::WebSearch { patterns } => {
            let n = 1 + patterns.len().min(8);
            (n, n)
        }
        TurnItemKind::ApprovalRequest {
            prompt,
            reason,
            options,
            ..
        } => {
            let n = 1
                + options.len()
                + prompt.as_deref().map_or(0, text_lines)
                + reason.as_deref().map_or(0, text_lines);
            (n, n)
        }
        TurnItemKind::SessionBoundary { .. } => (1, 1),
        TurnItemKind::SystemNotice { message, .. } => {
            let n = text_lines(message).max(1);
            (n, n)
        }
        TurnItemKind::Subagent { prompt, output, .. } => {
            let out_lines = output.as_deref().map_or(0, text_lines);
            let full = 2 + prompt.as_deref().map_or(0, text_lines) + out_lines + err_lines;
            let compact = if settled {
                2 + out_lines.min(12) + err_lines
            } else {
                full
            };
            (full, compact)
        }
        TurnItemKind::Error { failure } => {
            let n = text_lines(&failure.message).max(1);
            (n, n)
        }
    }
}

#[cfg(test)]
pub(super) fn estimate_item_lines(item: &TurnItem, compact: bool) -> usize {
    let (full, comp) = estimate_item_lines_pair(item);
    if compact {
        comp
    } else {
        full
    }
}

/// Only response fields captured under the session lock, then sorted and
/// shaped into a [`RuntimeSnapshot`] AFTER the lock is released (Codex #50).
pub(super) struct RawSnapshotCapture {
    provider_session: Option<ProviderSession>,
    provider_thread: Option<ProviderThread>,
    turns: Vec<ProviderTurn>,
    items: Vec<TurnItem>,
    runtime_requests: Vec<RuntimeRequest>,
    plans: Vec<PlanArtifact>,
    queue: Vec<QueuedRecord>,
    commands: Vec<ProviderCommand>,
    mcp_servers: Vec<McpServerStatus>,
    has_older: bool,
    oldest_turn_ordinal: Option<u32>,
    older_turns: u32,
}

impl RawSnapshotCapture {
    fn empty() -> Self {
        Self {
            provider_session: None,
            provider_thread: None,
            turns: Vec::new(),
            items: Vec::new(),
            runtime_requests: Vec::new(),
            plans: Vec::new(),
            queue: Vec::new(),
            commands: Vec::new(),
            mcp_servers: Vec::new(),
            has_older: false,
            oldest_turn_ordinal: None,
            older_turns: 0,
        }
    }

    pub(super) fn into_snapshot(self) -> RuntimeSnapshot {
        let mut turn_items = self.items;
        turn_items.sort_by_key(|i| i.ordinal);

        let mut runtime_requests = self.runtime_requests;
        runtime_requests.sort_by_key(|r| r.created_at);

        let mut plans = self.plans;
        plans.sort_by(|a, b| a.id.cmp(&b.id));

        RuntimeSnapshot {
            provider_session: self.provider_session,
            provider_thread: self.provider_thread,
            turns: self.turns,
            turn_items,
            runtime_requests,
            plans,
            queued_prompts: self.queue.iter().map(QueuedRecord::public).collect(),
            commands: self.commands,
            mcp_servers: self.mcp_servers,
            has_older: self.has_older,
            oldest_turn_ordinal: self.oldest_turn_ordinal,
            older_turns: self.older_turns,
        }
    }
}

fn capture_item(item: &TurnItem, compact: bool) -> TurnItem {
    if compact {
        item.compact_for_snapshot()
    } else {
        item.clone()
    }
}

impl Projection {
    /// Return a tail snapshot bounded to the newest `max_turns` turns (always
    /// keeping any non-terminal turn, open item, or pending request visible).
    #[cfg(test)]
    pub(super) fn snapshot_tail(&self, max_turns: usize) -> RuntimeSnapshot {
        self.snapshot_tail_opts(max_turns, false)
    }

    #[cfg(test)]
    pub(super) fn snapshot_tail_opts(&self, max_turns: usize, compact: bool) -> RuntimeSnapshot {
        self.snapshot_tail_with_lines(max_turns, compact, None)
    }

    fn turn_line_and_item_counts(&self, tid: &Id, compact: bool) -> (usize, usize) {
        let Some(ids) = self.items_by_turn.get(tid) else {
            return (1, 0);
        };
        let mut lines = 0usize;
        for id in ids {
            let n = self
                .item_lines
                .get(id)
                .map(|&(full, comp)| if compact { comp } else { full })
                .unwrap_or(1);
            lines = lines.saturating_add(n);
        }
        (lines.max(1), ids.len())
    }

    fn close_subagent_family<'a>(&'a self, kept: &mut HashSet<&'a str>) {
        let mut parents_to_add: Vec<&'a str> = Vec::new();
        for &id in kept.iter() {
            if let Some(pid) = self.items.get(id).and_then(|i| i.parent_item_id.as_deref()) {
                if let Some(parent) = self.items.get(pid) {
                    parents_to_add.push(parent.id.as_str());
                }
            }
        }
        for p in parents_to_add {
            kept.insert(p);
        }
        let mut children_to_add: Vec<&'a str> = Vec::new();
        for &id in kept.iter() {
            if let Some(children) = self.children_by_parent.get(id) {
                for cid in children {
                    children_to_add.push(cid.as_str());
                }
            }
        }
        for c in children_to_add {
            kept.insert(c);
        }
    }

    pub(super) fn capture_full(&self, compact: bool) -> RawSnapshotCapture {
        let turns: Vec<ProviderTurn> = self
            .turn_entries
            .iter()
            .filter_map(|e| self.turns.get(&e.id).cloned())
            .collect();
        let items: Vec<TurnItem> = self
            .items
            .values()
            .map(|i| capture_item(i, compact))
            .collect();
        let runtime_requests: Vec<RuntimeRequest> = self.requests.values().cloned().collect();
        let plans: Vec<PlanArtifact> = self.plans.values().cloned().collect();
        RawSnapshotCapture {
            provider_session: self.session.clone(),
            provider_thread: self.thread.clone(),
            turns,
            items,
            runtime_requests,
            plans,
            queue: self.queue.clone(),
            commands: self.commands.clone(),
            mcp_servers: self.mcp_servers.clone(),
            has_older: false,
            oldest_turn_ordinal: None,
            older_turns: 0,
        }
    }

    pub(super) fn snapshot_tail_with_lines(
        &self,
        max_turns: usize,
        compact: bool,
        max_lines: Option<usize>,
    ) -> RuntimeSnapshot {
        self.capture_tail_with_lines(max_turns, compact, max_lines)
            .into_snapshot()
    }

    pub(super) fn capture_tail_with_lines(
        &self,
        max_turns: usize,
        compact: bool,
        max_lines: Option<usize>,
    ) -> RawSnapshotCapture {
        let cap = max_turns.clamp(1, MAX_TAIL_TURNS);
        let total = self.turn_entries.len();
        if total == 0 || (!compact && max_lines.is_none() && total <= cap) {
            return self.capture_full(compact);
        }

        let mut earliest_pinned_ord: Option<u32> = self.open_turn_ordinals.first().copied();
        let mut pending_turn_ids: HashSet<&str> = HashSet::new();
        for r in self.requests.values() {
            if r.status == RuntimeRequestStatus::Pending {
                if let Some(tid) = r.turn_id.as_deref() {
                    pending_turn_ids.insert(tid);
                    if let Some(t) = self.turns.get(tid) {
                        earliest_pinned_ord =
                            Some(earliest_pinned_ord.map_or(t.ordinal, |cur| cur.min(t.ordinal)));
                    }
                }
            }
        }
        let earliest_pinned = earliest_pinned_ord.and_then(|ord| {
            self.turn_entries
                .binary_search_by_key(&ord, |e| e.ordinal)
                .ok()
        });

        let mut split = total.saturating_sub(cap);
        if let Some(pin_idx) = earliest_pinned {
            split = split.min(pin_idx);
        }

        if let Some(raw_lines) = max_lines {
            let line_budget = raw_lines.clamp(MIN_MAX_LINES, MAX_MAX_LINES);
            let mut acc_lines = 0usize;
            let mut acc_items = 0usize;
            let mut line_split = total.saturating_sub(1);
            for idx in (split..total).rev() {
                let (t_lines, t_items) =
                    self.turn_line_and_item_counts(&self.turn_entries[idx].id, compact);
                let next_lines = acc_lines.saturating_add(t_lines);
                let next_items = acc_items.saturating_add(t_items);
                if idx < total - 1
                    && (next_lines > line_budget
                        || (compact && next_items > COMPACT_MAX_ITEMS_WITH_LINES))
                {
                    line_split = idx + 1;
                    break;
                }
                acc_lines = next_lines;
                acc_items = next_items;
                line_split = idx;
            }
            split = match earliest_pinned {
                Some(pin_idx) => line_split.min(pin_idx),
                None => line_split,
            };
        } else if compact && total.saturating_sub(split) > 2 {
            let mut kept_count: usize = self.turn_entries[split..]
                .iter()
                .map(|e| self.items_by_turn.get(&e.id).map_or(0, Vec::len))
                .sum();
            while total - split > 2 && kept_count > COMPACT_TAIL_MAX_ITEMS {
                let entry = &self.turn_entries[split];
                let pinned = self.open_turn_ordinals.contains(&entry.ordinal)
                    || pending_turn_ids.contains(entry.id.as_str());
                if pinned {
                    break;
                }
                kept_count = kept_count
                    .saturating_sub(self.items_by_turn.get(&entry.id).map_or(0, Vec::len));
                split += 1;
            }
        }

        if split == 0 {
            return self.capture_full(compact);
        }

        let page_entries = &self.turn_entries[split..];
        let kept_turns: Vec<ProviderTurn> = page_entries
            .iter()
            .filter_map(|e| self.turns.get(&e.id).cloned())
            .collect();
        let kept_turn_ids: HashSet<&str> = kept_turns.iter().map(|t| t.id.as_str()).collect();

        // O(1) prefix maximum from the precomputed index (no scan over older turns).
        let max_older_item_ord = self.turn_entries[split - 1].prefix_max_item_ord;

        let mut kept_item_ids: HashSet<&str> = HashSet::new();
        for e in page_entries {
            if let Some(ids) = self.items_by_turn.get(&e.id) {
                for id in ids {
                    kept_item_ids.insert(id.as_str());
                }
            }
        }
        for id in &self.open_item_ids {
            kept_item_ids.insert(id.as_str());
        }
        for (_, id) in self
            .turnless_items
            .range((Bound::Excluded(max_older_item_ord), Bound::Unbounded))
        {
            kept_item_ids.insert(id.as_str());
        }

        self.close_subagent_family(&mut kept_item_ids);

        let items: Vec<TurnItem> = kept_item_ids
            .iter()
            .filter_map(|id| self.items.get(*id))
            .map(|i| capture_item(i, compact))
            .collect();

        let runtime_requests: Vec<RuntimeRequest> = self
            .requests
            .values()
            .filter(|r| {
                r.status == RuntimeRequestStatus::Pending
                    || r.turn_id
                        .as_deref()
                        .is_none_or(|tid| kept_turn_ids.contains(tid))
            })
            .cloned()
            .collect();

        let plans: Vec<PlanArtifact> = self
            .plans
            .values()
            .filter(|p| {
                p.turn_id
                    .as_deref()
                    .is_none_or(|tid| kept_turn_ids.contains(tid))
            })
            .cloned()
            .collect();

        let oldest_turn_ordinal = kept_turns.first().map(|t| t.ordinal);
        RawSnapshotCapture {
            provider_session: self.session.clone(),
            provider_thread: self.thread.clone(),
            turns: kept_turns,
            items,
            runtime_requests,
            plans,
            queue: self.queue.clone(),
            commands: self.commands.clone(),
            mcp_servers: self.mcp_servers.clone(),
            has_older: true,
            oldest_turn_ordinal,
            older_turns: split as u32,
        }
    }

    /// Return up to `limit_turns` turns strictly older than `before_turn_ordinal`
    /// along with their items, requests, plans, and any turnless divider items
    /// falling in the ordinal gap immediately preceding `before_turn_ordinal`.
    #[cfg(test)]
    pub(super) fn snapshot_before(
        &self,
        before_turn_ordinal: u32,
        limit_turns: usize,
    ) -> RuntimeSnapshot {
        self.snapshot_before_opts(before_turn_ordinal, limit_turns, false)
    }

    #[cfg(test)]
    pub(super) fn snapshot_before_opts(
        &self,
        before_turn_ordinal: u32,
        limit_turns: usize,
        compact: bool,
    ) -> RuntimeSnapshot {
        self.snapshot_before_with_lines(before_turn_ordinal, limit_turns, compact, None)
    }

    pub(super) fn snapshot_before_with_lines(
        &self,
        before_turn_ordinal: u32,
        limit_turns: usize,
        compact: bool,
        max_lines: Option<usize>,
    ) -> RuntimeSnapshot {
        self.capture_before_with_lines(before_turn_ordinal, limit_turns, compact, max_lines)
            .into_snapshot()
    }

    pub(super) fn capture_before_with_lines(
        &self,
        before_turn_ordinal: u32,
        limit_turns: usize,
        compact: bool,
        max_lines: Option<usize>,
    ) -> RawSnapshotCapture {
        let cap = limit_turns.clamp(1, MAX_PAGE_TURNS);
        // Seek directly to the cursor in O(log T) without copying older turns.
        let cursor = self
            .turn_entries
            .partition_point(|e| e.ordinal < before_turn_ordinal);
        if cursor == 0 {
            return RawSnapshotCapture::empty();
        }

        let mut split = cursor.saturating_sub(cap);
        if let Some(raw_lines) = max_lines {
            let line_budget = raw_lines.clamp(MIN_MAX_LINES, MAX_MAX_LINES);
            let mut acc_lines = 0usize;
            let mut acc_items = 0usize;
            let mut line_split = cursor - 1;
            for idx in (split..cursor).rev() {
                let (t_lines, t_items) =
                    self.turn_line_and_item_counts(&self.turn_entries[idx].id, compact);
                let next_lines = acc_lines.saturating_add(t_lines);
                let next_items = acc_items.saturating_add(t_items);
                if idx < cursor - 1
                    && (next_lines > line_budget
                        || (compact && next_items > COMPACT_MAX_ITEMS_WITH_LINES))
                {
                    line_split = idx + 1;
                    break;
                }
                acc_lines = next_lines;
                acc_items = next_items;
                line_split = idx;
            }
            split = line_split;
        }

        let page_entries = &self.turn_entries[split..cursor];
        let page_turns: Vec<ProviderTurn> = page_entries
            .iter()
            .filter_map(|e| self.turns.get(&e.id).cloned())
            .collect();
        let page_turn_ids: HashSet<&str> = page_turns.iter().map(|t| t.id.as_str()).collect();

        // O(1) prefix maxima from the precomputed index (no scans over older turns).
        let lower_excl = if split == 0 {
            0
        } else {
            self.turn_entries[split - 1].prefix_max_item_ord
        };
        let prev_max_ord = self.turn_entries[cursor - 1].prefix_max_item_ord;

        let mut kept_item_ids: HashSet<&str> = HashSet::new();
        for e in page_entries {
            if let Some(ids) = self.items_by_turn.get(&e.id) {
                for id in ids {
                    kept_item_ids.insert(id.as_str());
                }
            }
        }
        let lower_bound = if split == 0 {
            Bound::Unbounded
        } else {
            Bound::Excluded(lower_excl)
        };
        if split == 0 || lower_excl < prev_max_ord {
            for (_, id) in self
                .turnless_items
                .range((lower_bound, Bound::Included(prev_max_ord)))
            {
                kept_item_ids.insert(id.as_str());
            }
        }

        self.close_subagent_family(&mut kept_item_ids);

        let items: Vec<TurnItem> = kept_item_ids
            .iter()
            .filter_map(|id| self.items.get(*id))
            .map(|i| capture_item(i, compact))
            .collect();

        let runtime_requests: Vec<RuntimeRequest> = self
            .requests
            .values()
            .filter(|r| {
                r.turn_id
                    .as_deref()
                    .is_some_and(|tid| page_turn_ids.contains(tid))
            })
            .cloned()
            .collect();

        let plans: Vec<PlanArtifact> = self
            .plans
            .values()
            .filter(|p| {
                p.turn_id
                    .as_deref()
                    .is_some_and(|tid| page_turn_ids.contains(tid))
            })
            .cloned()
            .collect();

        let oldest_turn_ordinal = page_turns.first().map(|t| t.ordinal);
        RawSnapshotCapture {
            provider_session: None,
            provider_thread: None,
            turns: page_turns,
            items,
            runtime_requests,
            plans,
            queue: Vec::new(),
            commands: Vec::new(),
            mcp_servers: Vec::new(),
            has_older: split > 0,
            oldest_turn_ordinal,
            older_turns: split as u32,
        }
    }
}

impl AgentRuntime {
    /// Paginated variant of [`Self::replay`]: supports `tail_turns` on initial
    /// or ring-miss snapshots, and `before_turn_ordinal` + `limit_turns` to
    /// fetch older history pages without blocking on the full session payload.
    pub async fn replay_paged(
        &self,
        id: &Id,
        after_sequence: u64,
        tail_turns: Option<usize>,
        before_turn_ordinal: Option<u32>,
        limit_turns: Option<usize>,
    ) -> Result<RuntimeReplay> {
        self.replay_paged_with_compact(
            id,
            after_sequence,
            tail_turns,
            before_turn_ordinal,
            limit_turns,
            false,
        )
        .await
    }

    pub async fn replay_paged_with_compact(
        &self,
        id: &Id,
        after_sequence: u64,
        tail_turns: Option<usize>,
        before_turn_ordinal: Option<u32>,
        limit_turns: Option<usize>,
        compact: bool,
    ) -> Result<RuntimeReplay> {
        self.replay_paged_opts(
            id,
            after_sequence,
            tail_turns,
            before_turn_ordinal,
            limit_turns,
            compact,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn replay_paged_opts(
        &self,
        id: &Id,
        after_sequence: u64,
        tail_turns: Option<usize>,
        before_turn_ordinal: Option<u32>,
        limit_turns: Option<usize>,
        compact: bool,
        max_lines: Option<usize>,
    ) -> Result<RuntimeReplay> {
        if before_turn_ordinal.is_none() && tail_turns.is_none() && max_lines.is_none() && !compact
        {
            return self.replay(id, after_sequence).await;
        }
        // Cold reads and the first prompt must agree on the sequence floor.
        // Do not hold a DashMap guard over I/O. The loading lock is per ID.
        if !self.inner.live.contains_key(id) {
            let _guard = self.inner.loading.lock(id).await;
            if !self.inner.live.contains_key(id) {
                let rec = self.inner.repo.get(id).await?;
                let last_sequence = rec.seq_reserved.max(rec.session.last_sequence);
                if before_turn_ordinal.is_none() && after_sequence >= last_sequence {
                    return Ok(RuntimeReplay::Events {
                        events: Vec::new(),
                        last_sequence,
                    });
                }
                let cap = match (before_turn_ordinal, tail_turns, max_lines) {
                    (Some(_), _, _) => Some(limit_turns.unwrap_or(20).clamp(1, MAX_PAGE_TURNS)),
                    (None, Some(n), _) if n > 0 => Some(n.min(MAX_TAIL_TURNS)),
                    (None, None, Some(_)) => Some(MAX_TAIL_TURNS),
                    _ => None,
                };
                if rec.closed || (cap.is_some() && self.inner.repo.long_history(id).await?) {
                    return otto_telemetry::context::measure_result(
                        "threads.snapshot_cold",
                        async {
                            let page = if let Some(limit) = cap {
                                // One extra predecessor keeps capture_tail on its paged
                                // path (filter out older requests/plans, retain cursors).
                                self.inner
                                    .repo
                                    .history_window(id, before_turn_ordinal, limit + 1)
                                    .await?
                            } else {
                                None
                            };
                            let (raw_rows, skipped) = match page {
                                Some(rows) => rows,
                                None => (self.inner.repo.raw_entities(id).await?, 0),
                            };
                            let snap = tokio::task::spawn_blocking(move || {
                                let proj = Projection::load_raw(raw_rows);
                                let mut snap = if let Some(before) = before_turn_ordinal {
                                    proj.snapshot_before_with_lines(
                                        before,
                                        limit_turns.unwrap_or(20),
                                        compact,
                                        max_lines,
                                    )
                                } else if let Some(n) = cap {
                                    proj.snapshot_tail_with_lines(n, compact, max_lines)
                                } else {
                                    proj.snapshot_compact(compact)
                                };
                                snap.older_turns += skipped;
                                snap.has_older |= skipped > 0;
                                snap
                            })
                            .await
                            .map_err(|e| {
                                otto_core::Error::Internal(format!("cold snapshot join: {e}"))
                            })?;
                            Ok(RuntimeReplay::Snapshot {
                                snapshot_sequence: last_sequence,
                                snapshot: Box::new(snap),
                            })
                        },
                    )
                    .await;
                }
            }
        }
        let live = self.live(id).await?;
        if let Some(before) = before_turn_ordinal {
            let res = otto_telemetry::context::measure_result("threads.snapshot_slice", async {
                let (last_sequence, raw) = {
                    let mut st = live.lock();
                    flush_held(&self.inner, &live, &mut st);
                    let last_sequence = st.next_seq - 1;
                    let raw = st.proj.capture_before_with_lines(
                        before,
                        limit_turns.unwrap_or(20),
                        compact,
                        max_lines,
                    );
                    (last_sequence, raw)
                };
                let page = raw.into_snapshot();
                Ok(RuntimeReplay::Snapshot {
                    snapshot_sequence: last_sequence,
                    snapshot: Box::new(page),
                })
            })
            .await;
            drop(live);
            return res;
        }
        enum Step {
            PollSideband,
            Reply(Option<RuntimeReplay>),
        }
        let step = {
            let mut st = live.lock();
            if st
                .proc
                .as_ref()
                .is_some_and(|p| p.driver.sideband_poll().is_some())
            {
                Step::PollSideband
            } else {
                flush_held(&self.inner, &live, &mut st);
                let last_sequence = st.next_seq - 1;
                let replay = if after_sequence >= last_sequence {
                    Some(RuntimeReplay::Events {
                        events: Vec::new(),
                        last_sequence,
                    })
                } else if after_sequence > 0 {
                    st.ring
                        .replayable(after_sequence, MAX_REPLAY_EVENTS, MAX_REPLAY_BYTES)
                        .map(|events| RuntimeReplay::Events {
                            events,
                            last_sequence,
                        })
                } else {
                    None
                };
                Step::Reply(replay)
            }
        };
        let fast = match step {
            Step::Reply(r) => r,
            Step::PollSideband => {
                let _ = poll_driver_sideband(&self.inner, &live, None).await;
                let mut st = live.lock();
                flush_held(&self.inner, &live, &mut st);
                let last_sequence = st.next_seq - 1;
                if after_sequence >= last_sequence {
                    Some(RuntimeReplay::Events {
                        events: Vec::new(),
                        last_sequence,
                    })
                } else if after_sequence > 0 {
                    st.ring
                        .replayable(after_sequence, MAX_REPLAY_EVENTS, MAX_REPLAY_BYTES)
                        .map(|events| RuntimeReplay::Events {
                            events,
                            last_sequence,
                        })
                } else {
                    None
                }
            }
        };
        if let Some(replay) = fast {
            drop(live);
            return Ok(replay);
        }
        let res = otto_telemetry::context::measure_result("threads.snapshot_slice", async {
            let (last_sequence, raw) = {
                let mut st = live.lock();
                flush_held(&self.inner, &live, &mut st);
                let last_sequence = st.next_seq - 1;
                let raw = match (tail_turns, max_lines) {
                    (Some(n), _) if n > 0 => st.proj.capture_tail_with_lines(n, compact, max_lines),
                    (None, Some(_)) => {
                        st.proj
                            .capture_tail_with_lines(MAX_TAIL_TURNS, compact, max_lines)
                    }
                    _ => st.proj.capture_full(compact),
                };
                (last_sequence, raw)
            };
            let snap = raw.into_snapshot();
            Ok(RuntimeReplay::Snapshot {
                snapshot_sequence: last_sequence,
                snapshot: Box::new(snap),
            })
        })
        .await;
        drop(live);
        res
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use otto_core::agent_runtime::{
        ProviderTurn, ProviderTurnStatus, RequestKind, ResponseCapability, RuntimeRequest,
        RuntimeRequestStatus, TurnItem, TurnItemKind, TurnItemStatus, TurnOrigin,
    };

    use super::Projection;

    fn seed_projection(turn_count: u32) -> Projection {
        let mut p = Projection::default();
        let mut item_ord = 1u32;
        for ord in 1..=turn_count {
            if ord == 1 || ord == 26 {
                let bid = format!("b-{ord}");
                p.upsert_item_entry(TurnItem {
                    id: bid,
                    turn_id: None,
                    ordinal: item_ord,
                    status: TurnItemStatus::Completed,
                    title: None,
                    error: None,
                    started_at: None,
                    completed_at: None,
                    updated_at: Utc::now(),
                    parent_item_id: None,
                    detail_omitted: false,
                    kind: TurnItemKind::SessionBoundary { handoff: None },
                });
                item_ord += 1;
            }
            let tid = format!("t-{ord}");
            p.upsert_turn_entry(ProviderTurn {
                id: tid.clone(),
                ordinal: ord,
                status: ProviderTurnStatus::Completed,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                turn_token_usage: None,
                context_used_tokens: None,
                origin: TurnOrigin::User,
                model: None,
                effort: None,
                input: None,
            });
            let uid = format!("u-{ord}");
            p.upsert_item_entry(TurnItem {
                id: uid,
                turn_id: Some(tid.clone()),
                ordinal: item_ord,
                status: TurnItemStatus::Completed,
                title: None,
                error: None,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                updated_at: Utc::now(),
                parent_item_id: None,
                detail_omitted: false,
                kind: TurnItemKind::UserMessage {
                    text: format!("q {ord}"),
                    attachments: Vec::new(),
                },
            });
            item_ord += 1;
            let aid = format!("a-{ord}");
            p.upsert_item_entry(TurnItem {
                id: aid,
                turn_id: Some(tid),
                ordinal: item_ord,
                status: TurnItemStatus::Completed,
                title: None,
                error: None,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                updated_at: Utc::now(),
                parent_item_id: None,
                detail_omitted: false,
                kind: TurnItemKind::AssistantMessage {
                    message_id: format!("m-{ord}"),
                    text: format!("ans {ord}"),
                    streaming: false,
                },
            });
            item_ord += 1;
        }
        p
    }

    #[test]
    fn tail_and_before_pages_reconstruct_exact_timeline_without_gaps_or_dupes() {
        let p = seed_projection(55);
        let full = p.snapshot();

        let tail = p.snapshot_tail(20);
        assert!(tail.has_older);
        assert_eq!(tail.older_turns, 35);
        assert_eq!(tail.oldest_turn_ordinal, Some(36));
        assert_eq!(tail.turns.len(), 20);

        let page2 = p.snapshot_before(36, 20);
        assert!(page2.has_older);
        assert_eq!(page2.older_turns, 15);
        assert_eq!(page2.oldest_turn_ordinal, Some(16));
        assert_eq!(page2.turns.len(), 20);

        let page1 = p.snapshot_before(16, 20);
        assert!(!page1.has_older);
        assert_eq!(page1.older_turns, 0);
        assert_eq!(page1.oldest_turn_ordinal, Some(1));
        assert_eq!(page1.turns.len(), 15);

        let mut merged_turns = Vec::new();
        merged_turns.extend(page1.turns);
        merged_turns.extend(page2.turns);
        merged_turns.extend(tail.turns);
        assert_eq!(merged_turns, full.turns);

        let mut merged_items = Vec::new();
        merged_items.extend(page1.turn_items);
        merged_items.extend(page2.turn_items);
        merged_items.extend(tail.turn_items);
        assert_eq!(merged_items, full.turn_items);
    }

    /// Measure the capture critical section separately from sorting and
    /// serialization. Each streaming append races one read on the same mutex.
    #[test]
    fn compact_capture_never_copies_discarded_images_under_the_lock() {
        use otto_core::agent_runtime::ToolOutputImage;
        use std::sync::{Barrier, Mutex};
        use std::time::Instant;
        for size in [0, 1_048_576] {
            let mut p = seed_projection(21);
            for n in 1..=20 {
                let mut tool = p.items[&format!("a-{n}")].clone();
                tool.kind = TurnItemKind::DynamicTool {
                    tool_name: "read_image".into(),
                    input: serde_json::json!({"path":"preview.png"}),
                    output: Some("rendered".into()),
                    images: vec![ToolOutputImage {
                        mime: "image/png".into(),
                        data_base64: "A".repeat(size),
                    }],
                    image_files: vec!["preview.png".into()],
                };
                p.upsert_item_entry(tool);
            }
            let mut streaming = p.items["a-21"].clone();
            streaming.kind = TurnItemKind::AssistantMessage {
                message_id: "live".into(),
                text: String::new(),
                streaming: true,
            };
            streaming.status = TurnItemStatus::Running;
            p.upsert_item_entry(streaming);
            let lock = Mutex::new(p);
            let gate = Barrier::new(2);
            let mut holds = Vec::new();
            let mut delays = Vec::new();
            for _ in 0..40 {
                let raw = std::thread::scope(|threads| {
                    let p = lock.lock().unwrap();
                    threads.spawn(|| {
                        gate.wait();
                        let start = Instant::now();
                        assert!(lock.lock().unwrap().append_streaming_text(
                            "a-21",
                            "x",
                            Utc::now()
                        ));
                        delays.push(start.elapsed());
                    });
                    gate.wait();
                    let start = Instant::now();
                    let raw = p.capture_tail_with_lines(21, true, None);
                    drop(p);
                    holds.push(start.elapsed());
                    raw
                });
                let tools: Vec<_> = raw
                    .items
                    .iter()
                    .filter(|i| matches!(i.kind, TurnItemKind::DynamicTool { .. }))
                    .collect();
                assert_eq!(tools.len(), 20);
                for item in tools {
                    assert!(item.detail_omitted);
                    assert!(
                        matches!(&item.kind, TurnItemKind::DynamicTool { input, output: None, images, image_files, .. }
                            if input.is_null() && images.is_empty() && image_files == &["preview.png"])
                    );
                }
            }
            holds.sort();
            delays.sort();
            eprintln!("20 tools, image bytes {}, captured image bytes 0, capture p95 {:?}, append p95 {:?}", size * 20, holds[37], delays[37]);
            let p = lock.into_inner().unwrap();
            let full = p.capture_full(false).into_snapshot();
            assert!(
                matches!(&full.turn_items.iter().find(|i| i.id == "a-1").unwrap().kind,
                TurnItemKind::DynamicTool { images, output: Some(out), .. } if images[0].data_base64.len() == size && out == "rendered")
            );
            let older = p
                .capture_before_with_lines(21, 20, true, None)
                .into_snapshot();
            assert_eq!(
                older.turn_items.iter().filter(|i| i.detail_omitted).count(),
                20
            );
            assert_eq!(
                p.capture_full(true).into_snapshot().turn_items,
                full.turn_items
                    .iter()
                    .map(TurnItem::compact_for_snapshot)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn compact_mobile_tail_snapshot_stays_under_100kb_and_50ms_on_4000_heavy_items() {
        let mut p = Projection::default();
        let mut item_ord = 1u32;
        let big_before: String = (0..12_000)
            .map(|i| format!("line {i}: original content in module.rs\n"))
            .collect();
        let mut big_after = big_before.clone();
        big_after.push_str("line 12000: newly added line\n");
        let big_cmd_out = "cargo test output line with diagnostics and timing\n".repeat(1_200);

        for ord in 1..=58u32 {
            let tid = format!("t-{ord}");
            p.upsert_turn_entry(ProviderTurn {
                id: tid.clone(),
                ordinal: ord,
                status: ProviderTurnStatus::Completed,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                turn_token_usage: None,
                context_used_tokens: None,
                origin: TurnOrigin::User,
                model: None,
                effort: None,
                input: None,
            });
            let uid = format!("u-{ord}");
            p.upsert_item_entry(TurnItem {
                id: uid,
                turn_id: Some(tid.clone()),
                ordinal: item_ord,
                status: TurnItemStatus::Completed,
                title: None,
                error: None,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                updated_at: Utc::now(),
                parent_item_id: None,
                detail_omitted: false,
                kind: TurnItemKind::UserMessage {
                    text: format!("user prompt {ord}"),
                    attachments: Vec::new(),
                },
            });
            item_ord += 1;

            for step in 0..68u32 {
                let cid = format!("w-{ord}-{step}");
                let mut item = TurnItem {
                    id: cid,
                    turn_id: Some(tid.clone()),
                    ordinal: item_ord,
                    status: TurnItemStatus::Completed,
                    title: Some(format!("work {ord}/{step}")),
                    error: None,
                    started_at: Some(Utc::now()),
                    completed_at: Some(Utc::now()),
                    updated_at: Utc::now(),
                    parent_item_id: None,
                    detail_omitted: false,
                    kind: if step == 0 {
                        TurnItemKind::FileChange {
                            file_name: format!("src/mod_{ord}.rs"),
                            diff_str: None,
                            old_str: Some(big_before.clone()),
                            new_str: Some(big_after.clone()),
                        }
                    } else {
                        TurnItemKind::CommandExecution {
                            input: format!("rg pattern_{step} crates/"),
                            output: Some(big_cmd_out.clone()),
                            exit_code: Some(0),
                        }
                    },
                };
                crate::diff_compact::bound_item_in_place(&mut item);
                if let TurnItemKind::FileChange {
                    diff_str,
                    old_str,
                    new_str,
                    ..
                } = &item.kind
                {
                    assert!(old_str.is_none());
                    assert!(new_str.is_none());
                    assert!(diff_str.as_ref().is_some_and(|d| d.len() <= 48 * 1024));
                }
                p.upsert_item_entry(item);
                item_ord += 1;
            }

            let aid = format!("a-{ord}");
            p.upsert_item_entry(TurnItem {
                id: aid,
                turn_id: Some(tid),
                ordinal: item_ord,
                status: TurnItemStatus::Completed,
                title: None,
                error: None,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                updated_at: Utc::now(),
                parent_item_id: None,
                detail_omitted: false,
                kind: TurnItemKind::AssistantMessage {
                    message_id: format!("m-{ord}"),
                    text: format!("Concise answer for turn {ord}."),
                    streaming: false,
                },
            });
            item_ord += 1;
        }

        assert!(p.items.len() > 4_000);
        let t0 = std::time::Instant::now();
        let snap = p.snapshot_tail_opts(8, true);
        let json = serde_json::to_vec(&snap).expect("serialize compact snapshot");
        let elapsed = t0.elapsed();

        assert!(
            elapsed < std::time::Duration::from_millis(50),
            "compact tail snapshot took {elapsed:?}"
        );
        assert!(
            json.len() < 100_000,
            "compact tail snapshot was {} bytes (expected < 100 KB)",
            json.len()
        );
        assert!(snap.has_older);
        assert!(snap.turns.len() >= 2 && snap.turns.len() <= 8);
        assert!(snap
            .turn_items
            .iter()
            .any(|i| i.detail_omitted && matches!(i.kind, TurnItemKind::CommandExecution { .. })));
    }

    #[test]
    fn max_lines_bounds_tail_and_older_pages_to_10k_lines_without_gaps_or_dupes() {
        let mut p = Projection::default();
        let mut item_ord = 1u32;
        let prose_950_lines: String = (0..950).map(|i| format!("line {i} reply\n")).collect();

        for ord in 1..=25u32 {
            let tid = format!("t-{ord}");
            p.upsert_turn_entry(ProviderTurn {
                id: tid.clone(),
                ordinal: ord,
                status: ProviderTurnStatus::Completed,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                turn_token_usage: None,
                context_used_tokens: None,
                origin: TurnOrigin::User,
                model: None,
                effort: None,
                input: None,
            });
            let uid = format!("u-{ord}");
            p.upsert_item_entry(TurnItem {
                id: uid,
                turn_id: Some(tid.clone()),
                ordinal: item_ord,
                status: TurnItemStatus::Completed,
                title: None,
                error: None,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                updated_at: Utc::now(),
                parent_item_id: None,
                detail_omitted: false,
                kind: TurnItemKind::UserMessage {
                    text: format!("q {ord}"),
                    attachments: Vec::new(),
                },
            });
            item_ord += 1;
            let aid = format!("a-{ord}");
            p.upsert_item_entry(TurnItem {
                id: aid,
                turn_id: Some(tid),
                ordinal: item_ord,
                status: TurnItemStatus::Completed,
                title: None,
                error: None,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                updated_at: Utc::now(),
                parent_item_id: None,
                detail_omitted: false,
                kind: TurnItemKind::AssistantMessage {
                    message_id: format!("m-{ord}"),
                    text: prose_950_lines.clone(),
                    streaming: false,
                },
            });
            item_ord += 1;
        }

        // Even with max_turns=40, max_lines=10_000 caps the initial window to <= 10k lines (< 10 turns).
        let tail = p.snapshot_tail_with_lines(40, true, Some(10_000));
        assert!(tail.has_older);
        assert!(tail.turns.len() >= 8 && tail.turns.len() <= 10);

        let mut pages = vec![tail];
        while pages.last().unwrap().has_older {
            let before = pages.last().unwrap().oldest_turn_ordinal.unwrap();
            let older = p.snapshot_before_with_lines(before, 40, true, Some(10_000));
            assert!(!older.turns.is_empty());
            assert!(older.turns.len() <= 10);
            pages.push(older);
        }

        pages.reverse();
        let merged_ords: Vec<u32> = pages
            .iter()
            .flat_map(|pg| pg.turns.iter().map(|t| t.ordinal))
            .collect();
        assert_eq!(merged_ords, (1..=25).collect::<Vec<u32>>());
    }

    #[test]
    fn max_lines_never_drops_pinned_pending_approval_turn() {
        let mut p = Projection::default();
        let big = "line of output\n".repeat(1_200);
        for ord in 1..=6u32 {
            let tid = format!("t-{ord}");
            p.upsert_turn_entry(ProviderTurn {
                id: tid.clone(),
                ordinal: ord,
                status: ProviderTurnStatus::Completed,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                turn_token_usage: None,
                context_used_tokens: None,
                origin: TurnOrigin::User,
                model: None,
                effort: None,
                input: None,
            });
            p.upsert_item_entry(TurnItem {
                id: format!("i-{ord}"),
                turn_id: Some(tid),
                ordinal: ord,
                status: TurnItemStatus::Completed,
                title: None,
                error: None,
                started_at: Some(Utc::now()),
                completed_at: Some(Utc::now()),
                updated_at: Utc::now(),
                parent_item_id: None,
                detail_omitted: false,
                kind: TurnItemKind::AssistantMessage {
                    message_id: format!("m-{ord}"),
                    text: big.clone(),
                    streaming: false,
                },
            });
        }
        // Pin turn 2 with a pending approval request; even with the tightest
        // `max_lines` clamp (200), turn 2..=6 must stay in the tail snapshot.
        p.requests.insert(
            "req-pin".into(),
            RuntimeRequest {
                id: "req-pin".into(),
                turn_id: Some("t-2".into()),
                kind: RequestKind::Command,
                status: RuntimeRequestStatus::Pending,
                response_capability: ResponseCapability::Live,
                created_at: Utc::now(),
                resolved_at: None,
                decision: None,
                cancel_reason: None,
                questions: Vec::new(),
                question_title: None,
                answers: None,
                for_person: false,
                resolved_by: None,
            },
        );

        let tail = p.snapshot_tail_with_lines(40, true, Some(200));
        let ords: Vec<u32> = tail.turns.iter().map(|t| t.ordinal).collect();
        assert_eq!(ords, vec![2, 3, 4, 5, 6]);
        assert!(tail.has_older);
        assert_eq!(tail.older_turns, 1);
    }

    #[test]
    fn incremental_streaming_text_counts_match_full_line_estimate() {
        let mut p = Projection::default();
        let now = Utc::now();
        for (id, kind) in [
            (
                "asst-1",
                TurnItemKind::AssistantMessage {
                    message_id: "m-1".into(),
                    text: "hello".into(),
                    streaming: true,
                },
            ),
            (
                "reas-1",
                TurnItemKind::Reasoning {
                    text: String::new(),
                    streaming: true,
                },
            ),
        ] {
            p.upsert_item_entry(TurnItem {
                id: id.into(),
                turn_id: Some("t-1".into()),
                ordinal: 1,
                status: TurnItemStatus::Running,
                title: None,
                error: None,
                started_at: Some(now),
                completed_at: None,
                updated_at: now,
                parent_item_id: None,
                detail_omitted: false,
                kind,
            });
            for delta in [
                "",
                " world\n",
                "second line with café 🚀\nthird line",
                &"x".repeat(250),
                "\n\nfinal\n",
            ] {
                assert!(p.append_streaming_text(id, delta, Utc::now()));
                let item = p.items.get(id).unwrap();
                let expected = (
                    super::estimate_item_lines(item, false),
                    super::estimate_item_lines(item, true),
                );
                assert_eq!(
                    p.item_lines.get(id).copied(),
                    Some(expected),
                    "incremental line count drifted for {id} after delta {delta:?}"
                );
                let text = match &item.kind {
                    TurnItemKind::AssistantMessage { text, .. }
                    | TurnItemKind::Reasoning { text, .. } => text,
                    _ => unreachable!(),
                };
                assert_eq!(
                    p.streaming_text_stats.get(id).copied(),
                    Some((text.len(), text.bytes().filter(|&b| b == b'\n').count()))
                );
            }
            // Settling clears the streaming stats entry while preserving exact line counts.
            let mut settled = p.items.get(id).unwrap().clone();
            settled.status = TurnItemStatus::Completed;
            match &mut settled.kind {
                TurnItemKind::AssistantMessage { streaming, .. }
                | TurnItemKind::Reasoning { streaming, .. } => *streaming = false,
                _ => unreachable!(),
            }
            let expected = (
                super::estimate_item_lines(&settled, false),
                super::estimate_item_lines(&settled, true),
            );
            p.upsert_item_entry(settled);
            assert!(!p.streaming_text_stats.contains_key(id));
            assert_eq!(p.item_lines.get(id).copied(), Some(expected));
        }
    }
}
