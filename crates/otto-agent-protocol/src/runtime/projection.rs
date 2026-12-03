//! Per-session entity projection with secondary indexes for O(page) paging
//! and O(1) streaming-item lookup.

use std::collections::{BTreeMap, HashMap, HashSet};

use otto_core::agent_runtime::{
    McpServerStatus, PlanArtifact, ProviderCommand, ProviderSession, ProviderThread, ProviderTurn,
    RuntimeEvent, RuntimeEventBody, RuntimeRequest, RuntimeSnapshot, TurnItem, TurnItemKind,
};
use otto_core::Id;
use otto_state::{RawRuntimeEntityRow, RuntimeEntityRow};

use super::{
    paging, QueuedRecord, K_COMMANDS, K_ITEM, K_MCP, K_PLAN, K_QUEUE, K_REQUEST, K_SESSION,
    K_THREAD, K_TURN,
};

/// Every entity's latest state (+ the sequence that set it).
#[derive(Default)]
pub(crate) struct Projection {
    pub(super) session: Option<ProviderSession>,
    pub(super) thread: Option<ProviderThread>,
    pub(super) turns: HashMap<Id, ProviderTurn>,
    /// Ascending turn ordinal → turn id (avoids cloning/sorting all turns on paging).
    pub(super) turn_order: BTreeMap<u32, Id>,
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
}

impl Projection {
    pub(super) fn upsert_turn_entry(&mut self, turn: ProviderTurn) {
        if let Some(old) = self.turns.get(&turn.id) {
            if old.ordinal != turn.ordinal {
                self.turn_order.remove(&old.ordinal);
            }
        }
        self.turn_order.insert(turn.ordinal, turn.id.clone());
        self.turns.insert(turn.id.clone(), turn);
    }

    pub(super) fn upsert_item_entry(&mut self, item: TurnItem) {
        let id = item.id.clone();
        if item.is_streaming() {
            self.streaming_ids.insert(id.clone());
        } else {
            self.streaming_ids.remove(&id);
        }
        if item.status.is_open() {
            self.open_item_ids.insert(id.clone());
        } else {
            self.open_item_ids.remove(&id);
        }
        let lines = (
            paging::estimate_item_lines(&item, false),
            paging::estimate_item_lines(&item, true),
        );
        self.item_lines.insert(id.clone(), lines);

        let mut need_turn_insert = true;
        let mut need_parent_insert = true;
        if let Some(old) = self.items.get(&id) {
            if old.turn_id == item.turn_id && old.ordinal == item.ordinal {
                need_turn_insert = false;
            } else {
                match &old.turn_id {
                    Some(old_tid) => {
                        if let Some(v) = self.items_by_turn.get_mut(old_tid) {
                            v.retain(|x| x != &id);
                        }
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
        if let Some(tid) = &item.turn_id {
            let max_ord = self.turn_max_item_ord.entry(tid.clone()).or_insert(0);
            if item.ordinal > *max_ord {
                *max_ord = item.ordinal;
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
                        p.upsert_turn_entry(t);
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
        p
    }

    pub(super) fn snapshot(&self) -> RuntimeSnapshot {
        self.snapshot_compact(false)
    }

    pub(super) fn snapshot_compact(&self, compact: bool) -> RuntimeSnapshot {
        let mut turns: Vec<ProviderTurn> = self.turns.values().cloned().collect();
        turns.sort_by_key(|t| t.ordinal);
        let mut turn_items: Vec<TurnItem> = if compact {
            self.items
                .values()
                .map(TurnItem::compact_for_snapshot)
                .collect()
        } else {
            self.items.values().cloned().collect()
        };
        turn_items.sort_by_key(|i| i.ordinal);
        let mut runtime_requests: Vec<RuntimeRequest> = self.requests.values().cloned().collect();
        runtime_requests.sort_by_key(|r| r.created_at);
        let mut plans: Vec<PlanArtifact> = self.plans.values().cloned().collect();
        plans.sort_by(|a, b| a.id.cmp(&b.id));
        RuntimeSnapshot {
            provider_session: self.session.clone(),
            provider_thread: self.thread.clone(),
            turns,
            turn_items,
            runtime_requests,
            plans,
            queued_prompts: self.queue.iter().map(QueuedRecord::public).collect(),
            commands: self.commands.clone(),
            mcp_servers: self.mcp_servers.clone(),
            has_older: false,
            oldest_turn_ordinal: None,
            older_turns: 0,
        }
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
