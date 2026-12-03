//! Tail snapshot slicing and cursor-based older-turn pagination for
//! `GET /runtime-sessions/{id}/events`.

use std::collections::HashSet;
use std::ops::Bound;

use otto_core::agent_runtime::{
    PlanArtifact, ProviderTurn, RuntimeReplay, RuntimeRequest, RuntimeRequestStatus,
    RuntimeSnapshot, TurnItem, TurnItemKind,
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

fn text_lines(s: &str) -> usize {
    if s.is_empty() {
        0
    } else {
        1 + s.bytes().filter(|&b| b == b'\n').count() + s.len() / 100
    }
}

pub(super) fn estimate_item_lines(item: &TurnItem, compact: bool) -> usize {
    let omit_settled = compact && !item.status.is_open() && !item.is_streaming();
    let err_lines = item.error.as_deref().map_or(0, text_lines);
    match &item.kind {
        TurnItemKind::UserMessage { text, attachments } => {
            text_lines(text).max(1) + attachments.len()
        }
        TurnItemKind::AssistantMessage { text, .. } | TurnItemKind::Reasoning { text, .. } => {
            text_lines(text).max(1)
        }
        TurnItemKind::TodoList {
            steps, explanation, ..
        } => 1 + steps.len() + explanation.as_deref().map_or(0, text_lines),
        TurnItemKind::FileChange {
            diff_str,
            old_str,
            new_str,
            ..
        } => {
            if omit_settled {
                2 + err_lines
            } else {
                1 + diff_str.as_deref().map_or(0, text_lines)
                    + old_str.as_deref().map_or(0, text_lines)
                    + new_str.as_deref().map_or(0, text_lines)
                    + err_lines
            }
        }
        TurnItemKind::CommandExecution { input, output, .. } => {
            if omit_settled {
                2 + err_lines
            } else {
                text_lines(input).max(1) + output.as_deref().map_or(0, text_lines) + err_lines
            }
        }
        TurnItemKind::DynamicTool {
            input,
            output,
            images,
            ..
        } => {
            if omit_settled {
                2 + images.len() + err_lines
            } else {
                2 + input.as_str().map_or(1, text_lines)
                    + output.as_deref().map_or(0, text_lines)
                    + images.len()
                    + err_lines
            }
        }
        TurnItemKind::WebSearch { patterns } => 1 + patterns.len().min(8),
        TurnItemKind::ApprovalRequest {
            prompt,
            reason,
            options,
            ..
        } => {
            1 + options.len()
                + prompt.as_deref().map_or(0, text_lines)
                + reason.as_deref().map_or(0, text_lines)
        }
        TurnItemKind::SessionBoundary { .. } => 1,
        TurnItemKind::SystemNotice { message, .. } => text_lines(message).max(1),
        TurnItemKind::Subagent { prompt, output, .. } => {
            if omit_settled {
                2 + output.as_deref().map_or(0, |s| text_lines(s).min(12)) + err_lines
            } else {
                2 + prompt.as_deref().map_or(0, text_lines)
                    + output.as_deref().map_or(0, text_lines)
                    + err_lines
            }
        }
        TurnItemKind::Error { failure } => text_lines(&failure.message).max(1),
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

    pub(super) fn snapshot_tail_with_lines(
        &self,
        max_turns: usize,
        compact: bool,
        max_lines: Option<usize>,
    ) -> RuntimeSnapshot {
        let cap = max_turns.clamp(1, MAX_TAIL_TURNS);
        let all_turns: Vec<&ProviderTurn> = self
            .turn_order
            .values()
            .filter_map(|id| self.turns.get(id))
            .collect();
        if all_turns.is_empty() || (!compact && max_lines.is_none() && all_turns.len() <= cap) {
            return self.snapshot_compact(compact);
        }

        let pending_turn_ids: HashSet<&str> = self
            .requests
            .values()
            .filter(|r| r.status == RuntimeRequestStatus::Pending)
            .filter_map(|r| r.turn_id.as_deref())
            .collect();

        let mut split = all_turns.len().saturating_sub(cap);
        let mut earliest_pinned: Option<usize> = None;
        for (idx, t) in all_turns.iter().enumerate() {
            if !t.status.is_terminal() || pending_turn_ids.contains(t.id.as_str()) {
                earliest_pinned = Some(idx);
                break;
            }
        }
        if let Some(pin_idx) = earliest_pinned {
            split = split.min(pin_idx);
        }

        if let Some(raw_lines) = max_lines {
            let line_budget = raw_lines.clamp(MIN_MAX_LINES, MAX_MAX_LINES);
            let mut acc_lines = 0usize;
            let mut acc_items = 0usize;
            let mut line_split = all_turns.len().saturating_sub(1);
            for idx in (split..all_turns.len()).rev() {
                let (t_lines, t_items) =
                    self.turn_line_and_item_counts(&all_turns[idx].id, compact);
                let next_lines = acc_lines.saturating_add(t_lines);
                let next_items = acc_items.saturating_add(t_items);
                if idx < all_turns.len() - 1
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
        } else if compact && all_turns.len().saturating_sub(split) > 2 {
            let mut kept_count: usize = all_turns[split..]
                .iter()
                .map(|t| self.items_by_turn.get(&t.id).map_or(0, Vec::len))
                .sum();
            while all_turns.len() - split > 2 && kept_count > COMPACT_TAIL_MAX_ITEMS {
                let cand = all_turns[split];
                if !cand.status.is_terminal() || pending_turn_ids.contains(cand.id.as_str()) {
                    break;
                }
                kept_count =
                    kept_count.saturating_sub(self.items_by_turn.get(&cand.id).map_or(0, Vec::len));
                split += 1;
            }
        }

        if split == 0 {
            return self.snapshot_compact(compact);
        }

        let kept_turns: Vec<ProviderTurn> =
            all_turns[split..].iter().map(|t| (*t).clone()).collect();
        let kept_turn_ids: HashSet<&str> = kept_turns.iter().map(|t| t.id.as_str()).collect();

        let max_older_item_ord = all_turns[..split]
            .iter()
            .filter_map(|t| self.turn_max_item_ord.get(&t.id).copied())
            .max()
            .unwrap_or(0);

        let mut kept_item_ids: HashSet<&str> = HashSet::new();
        for t in &all_turns[split..] {
            if let Some(ids) = self.items_by_turn.get(&t.id) {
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

        let mut turn_items: Vec<TurnItem> = kept_item_ids
            .iter()
            .filter_map(|id| self.items.get(*id))
            .map(|i| {
                if compact {
                    i.compact_for_snapshot()
                } else {
                    i.clone()
                }
            })
            .collect();
        turn_items.sort_by_key(|i| i.ordinal);

        let mut runtime_requests: Vec<RuntimeRequest> = self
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
        runtime_requests.sort_by_key(|r| r.created_at);

        let mut plans: Vec<PlanArtifact> = self
            .plans
            .values()
            .filter(|p| {
                p.turn_id
                    .as_deref()
                    .is_none_or(|tid| kept_turn_ids.contains(tid))
            })
            .cloned()
            .collect();
        plans.sort_by(|a, b| a.id.cmp(&b.id));

        let oldest_turn_ordinal = kept_turns.first().map(|t| t.ordinal);
        RuntimeSnapshot {
            provider_session: self.session.clone(),
            provider_thread: self.thread.clone(),
            turns: kept_turns,
            turn_items,
            runtime_requests,
            plans,
            queued_prompts: self.queue.iter().map(QueuedRecord::public).collect(),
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
        let cap = limit_turns.clamp(1, MAX_PAGE_TURNS);
        let older_all: Vec<&ProviderTurn> = self
            .turn_order
            .range(..before_turn_ordinal)
            .filter_map(|(_, id)| self.turns.get(id))
            .collect();
        if older_all.is_empty() {
            return RuntimeSnapshot::default();
        }

        let mut split = older_all.len().saturating_sub(cap);
        if let Some(raw_lines) = max_lines {
            let line_budget = raw_lines.clamp(MIN_MAX_LINES, MAX_MAX_LINES);
            let mut acc_lines = 0usize;
            let mut acc_items = 0usize;
            let mut line_split = older_all.len().saturating_sub(1);
            for idx in (split..older_all.len()).rev() {
                let (t_lines, t_items) =
                    self.turn_line_and_item_counts(&older_all[idx].id, compact);
                let next_lines = acc_lines.saturating_add(t_lines);
                let next_items = acc_items.saturating_add(t_items);
                if idx < older_all.len() - 1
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
        let page_turns: Vec<ProviderTurn> =
            older_all[split..].iter().map(|t| (*t).clone()).collect();
        let page_turn_ids: HashSet<&str> = page_turns.iter().map(|t| t.id.as_str()).collect();

        let lower_excl = if split == 0 {
            0
        } else {
            older_all[..split]
                .iter()
                .filter_map(|t| self.turn_max_item_ord.get(&t.id).copied())
                .max()
                .unwrap_or(0)
        };

        let prev_max_ord = older_all
            .iter()
            .filter_map(|t| self.turn_max_item_ord.get(&t.id).copied())
            .max()
            .unwrap_or(0);

        let mut kept_item_ids: HashSet<&str> = HashSet::new();
        for t in &older_all[split..] {
            if let Some(ids) = self.items_by_turn.get(&t.id) {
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

        let mut turn_items: Vec<TurnItem> = kept_item_ids
            .iter()
            .filter_map(|id| self.items.get(*id))
            .map(|i| {
                if compact {
                    i.compact_for_snapshot()
                } else {
                    i.clone()
                }
            })
            .collect();
        turn_items.sort_by_key(|i| i.ordinal);

        let mut runtime_requests: Vec<RuntimeRequest> = self
            .requests
            .values()
            .filter(|r| {
                r.turn_id
                    .as_deref()
                    .is_some_and(|tid| page_turn_ids.contains(tid))
            })
            .cloned()
            .collect();
        runtime_requests.sort_by_key(|r| r.created_at);

        let mut plans: Vec<PlanArtifact> = self
            .plans
            .values()
            .filter(|p| {
                p.turn_id
                    .as_deref()
                    .is_some_and(|tid| page_turn_ids.contains(tid))
            })
            .cloned()
            .collect();
        plans.sort_by(|a, b| a.id.cmp(&b.id));

        let oldest_turn_ordinal = page_turns.first().map(|t| t.ordinal);
        RuntimeSnapshot {
            provider_session: None,
            provider_thread: None,
            turns: page_turns,
            turn_items,
            runtime_requests,
            plans,
            queued_prompts: Vec::new(),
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
        // Closed historical threads not currently in `self.inner.live` can be
        // sliced straight from SQLite without retaining a permanent `Live`
        // entry or spawning a background `persister` task.
        if !self.inner.live.contains_key(id) {
            let rec = self.inner.repo.get(id).await?;
            if rec.closed && !self.inner.live.contains_key(id) {
                let last_sequence = rec.seq_reserved.max(rec.session.last_sequence);
                if before_turn_ordinal.is_none() && after_sequence >= last_sequence {
                    return Ok(RuntimeReplay::Events {
                        events: Vec::new(),
                        last_sequence,
                    });
                }
                return otto_telemetry::context::measure_result("threads.snapshot_cold", async {
                    let raw_rows = self.inner.repo.raw_entities(id).await?;
                    let snap = tokio::task::spawn_blocking(move || {
                        let proj = Projection::load_raw(raw_rows);
                        if let Some(before) = before_turn_ordinal {
                            proj.snapshot_before_with_lines(
                                before,
                                limit_turns.unwrap_or(20),
                                compact,
                                max_lines,
                            )
                        } else {
                            match (tail_turns, max_lines) {
                                (Some(n), _) if n > 0 => {
                                    proj.snapshot_tail_with_lines(n, compact, max_lines)
                                }
                                (None, Some(_)) => proj.snapshot_tail_with_lines(
                                    MAX_TAIL_TURNS,
                                    compact,
                                    max_lines,
                                ),
                                _ => proj.snapshot_compact(compact),
                            }
                        }
                    })
                    .await
                    .map_err(|e| otto_core::Error::Internal(format!("cold snapshot join: {e}")))?;
                    Ok(RuntimeReplay::Snapshot {
                        snapshot_sequence: last_sequence,
                        snapshot: Box::new(snap),
                    })
                })
                .await;
            }
        }
        let live = self.live(id).await?;
        if let Some(before) = before_turn_ordinal {
            let res = otto_telemetry::context::measure_result("threads.snapshot_slice", async {
                let mut st = live.lock();
                flush_held(&self.inner, &live, &mut st);
                let last_sequence = st.next_seq - 1;
                let page = st.proj.snapshot_before_with_lines(
                    before,
                    limit_turns.unwrap_or(20),
                    compact,
                    max_lines,
                );
                Ok(RuntimeReplay::Snapshot {
                    snapshot_sequence: last_sequence,
                    snapshot: Box::new(page),
                })
            })
            .await;
            drop(live);
            return res;
        }
        let _ = poll_driver_sideband(&self.inner, &live, None).await;
        let fast = {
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
        };
        if let Some(replay) = fast {
            drop(live);
            return Ok(replay);
        }
        let res = otto_telemetry::context::measure_result("threads.snapshot_slice", async {
            let mut st = live.lock();
            flush_held(&self.inner, &live, &mut st);
            let last_sequence = st.next_seq - 1;
            let snap = match (tail_turns, max_lines) {
                (Some(n), _) if n > 0 => st.proj.snapshot_tail_with_lines(n, compact, max_lines),
                (None, Some(_)) => {
                    st.proj
                        .snapshot_tail_with_lines(MAX_TAIL_TURNS, compact, max_lines)
                }
                _ => st.proj.snapshot_compact(compact),
            };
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
                origin: TurnOrigin::User,
                model: None,
                effort: None,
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
                origin: TurnOrigin::User,
                model: None,
                effort: None,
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
                origin: TurnOrigin::User,
                model: None,
                effort: None,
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
                origin: TurnOrigin::User,
                model: None,
                effort: None,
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
}
