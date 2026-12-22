//! The provider-neutral half of folding: turn/block bookkeeping, tool-result
//! attachment, artifact dedup, usage accumulation and paging. `claude.rs` and
//! `codex.rs` drive a [`Fold`] and only know their own record shapes.

use std::collections::HashMap;

use serde_json::Value;

use crate::images::ImageStore;
use crate::model::*;
use crate::util::{basename, cap_owned, cap_text, clip_input, mime_for_path, pr_label};

/// Prices a deduped usage sample (`model, input, output, cache_read,
/// cache_write, 1-hour part of cache_write → USD`). The server passes
/// `otto_usage::estimate_cost_with_1h` so the chat header and the Usage module
/// never disagree.
pub type PriceFn<'a> = &'a (dyn Fn(&str, u64, u64, u64, u64, u64) -> f64 + Sync);

/// Knobs for one fold.
#[derive(Default, Clone)]
pub struct FoldOpts<'a> {
    /// Where extracted images are written. `None` → ids are still computed but
    /// nothing is written (unit tests, the history index). Owned (cheap: one
    /// path) so a live fold can hold its options across polls.
    pub images: Option<ImageStore>,
    pub price: Option<PriceFn<'a>>,
    /// The subagent tree, when the caller has read it (Claude only). Used to
    /// attach `subagent` blocks to the `Agent` tool calls that spawned them.
    /// Owned so a live fold can refresh it between snapshots.
    pub subagents: Vec<SubagentMeta>,
}

/// Total serialized bytes of turns one page may carry (design §6 "size");
/// `Folded::page` stops adding older turns past this (always ≥ 1 turn).
pub const PAGE_BYTES_BUDGET: usize = 2 * 1024 * 1024;
/// Maximum estimated conversation lines one page carries (~10k lines) so
/// initial open and upward lazy-load pages stay fast on desktop and mobile.
pub const PAGE_LINES_BUDGET: usize = 10_000;

#[cfg(test)]
struct ByteCounter(usize);

#[cfg(test)]
impl std::io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
fn serialized_json_len<T: serde::Serialize>(value: &T) -> Option<usize> {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value)
        .ok()
        .map(|()| counter.0)
}

fn count_str_lines(s: &str) -> usize {
    if s.is_empty() {
        0
    } else {
        1 + memchr::memchr_iter(b'\n', s.as_bytes()).count() + s.len() / 120
    }
}

fn estimate_turn_lines(turn: &Turn) -> usize {
    let mut lines = 1usize;
    for b in &turn.blocks {
        lines = lines.saturating_add(match b {
            Block::Text { md } => count_str_lines(md).max(1),
            Block::Thinking { text, .. } => text.as_deref().map_or(1, count_str_lines).max(1),
            Block::Image { .. } | Block::Subagent { .. } | Block::Artifact { .. } => 2,
            Block::Tasks { tasks } => 1 + tasks.len(),
            Block::Queued { text, .. } => count_str_lines(text).max(1),
            Block::Notice { note } => 1 + note.body.as_deref().map_or(0, count_str_lines),
            Block::ToolCall { result, .. } => {
                let res_lines = result.as_ref().map_or(0, |r| {
                    r.text.as_deref().map_or(0, count_str_lines)
                        + r.patch.as_deref().map_or(0, count_str_lines)
                });
                1 + res_lines
            }
        });
    }
    for note in &turn.system {
        lines = lines.saturating_add(1 + note.body.as_deref().map_or(0, count_str_lines));
    }
    lines
}

/// A folded turn plus the record span it came from — the span drives paging
/// (`first` is the cursor) and the live tail (`last` decides what changed).
#[derive(Debug, Clone)]
pub struct FoldedTurn {
    pub turn: Turn,
    pub first: usize,
    pub last: usize,
}

/// The whole folded file. Page it with [`Folded::page`].
#[derive(Debug, Clone)]
pub struct Folded {
    pub provider: Provider,
    pub session_id: Option<String>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub turns: Vec<FoldedTurn>,
    pub stats: Stats,
    pub artifacts: Vec<Artifact>,
    pub subagents: Vec<SubagentMeta>,
    /// Number of records folded (= the index the next appended record gets).
    pub record_count: usize,
    /// First user prompt (plain text), for the history index.
    pub first_prompt: Option<String>,
    /// Timestamp of the first / last dated record, for the history index.
    pub first_ts: Option<String>,
    pub last_ts: Option<String>,
    /// A window's first whole turn (`window::Window::base`): pages start
    /// here and `has_earlier` holds. 0 for a whole-file fold.
    pub base: usize,
    /// When `Some(b)`, this fold was produced by O(1) byte-offset windowing
    /// (`window::fold_window_cursor`), `b` is the byte offset of the first
    /// whole turn (0 when the window reaches byte 0), and `byte_offsets` maps
    /// `record_idx - byte_offset_base` to each record's exact byte offset so
    /// `page()` emits `b:<offset>` cursors with zero full-file line scan.
    pub base_byte: Option<u64>,
    pub byte_offset_base: usize,
    pub byte_offsets: Vec<u64>,
}

impl Folded {
    /// Format the paging cursor for a byte-windowed fold (`b:<offset>` when
    /// `byte_off > 0`, `"0"` at byte 0).
    fn format_byte_cursor(&self, record_idx: Option<usize>, base_byte: u64) -> String {
        let byte_off = record_idx
            .and_then(|idx| idx.checked_sub(self.byte_offset_base))
            .and_then(|rel| self.byte_offsets.get(rel).copied())
            .unwrap_or(base_byte);
        if byte_off == 0 {
            "0".into()
        } else {
            format!("b:{byte_off}")
        }
    }

    /// The API page: the last `limit` turns whose first record index is
    /// `< before` (all turns when `before` is `None`). `has_earlier` says
    /// whether another page exists.
    pub fn page(
        &self,
        before: Option<usize>,
        limit: usize,
        subagents: Vec<SubagentMeta>,
    ) -> Transcript {
        let limit = limit.max(1);
        let eligible: Vec<&FoldedTurn> = self
            .turns
            .iter()
            .filter(|t| t.first >= self.base && before.is_none_or(|b| t.first < b))
            .collect();
        let start = eligible.len().saturating_sub(limit);
        // Newest first within the window; stop once the byte or ~10k-line budget is spent.
        let mut start = start;
        let mut bytes = 0usize;
        let mut lines = 0usize;
        let mut kept = 0usize;
        for t in eligible[start..].iter().rev() {
            bytes = bytes.saturating_add(t.turn.estimated_json_bytes());
            lines = lines.saturating_add(estimate_turn_lines(&t.turn));
            if kept > 0 && (bytes > PAGE_BYTES_BUDGET || lines > PAGE_LINES_BUDGET) {
                break;
            }
            kept += 1;
        }
        start = eligible.len() - kept;
        let page = &eligible[start..];
        let (has_earlier, cursor) = if let Some(base_byte) = self.base_byte {
            let first_rec = page.first().map(|t| t.first);
            let cursor = self.format_byte_cursor(first_rec, base_byte);
            let has_earlier = start > 0 || base_byte > 0;
            (has_earlier, cursor)
        } else {
            let has_earlier = start > 0 || self.base > 0;
            let cursor = page
                .first()
                .map(|t| t.first)
                .or((self.base > 0).then_some(self.base))
                .map(|c| c.to_string())
                .unwrap_or_else(|| before.map(|b| b.to_string()).unwrap_or_else(|| "0".into()));
            (has_earlier, cursor)
        };
        Transcript {
            session_id: self.session_id.clone(),
            provider: self.provider,
            title: self.title.clone(),
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            cursor,
            has_earlier,
            turns: page.iter().map(|t| t.turn.clone()).collect(),
            stats: self.stats.clone(),
            subagents,
            unavailable_reason: None,
        }
    }

    /// Turns touched by records at index `>= since` — the live-tail delta
    /// (a turn re-sent whole; the client replaces it by id).
    pub fn turns_since(&self, since: usize) -> Vec<Turn> {
        self.turns
            .iter()
            .filter(|t| t.last >= since)
            .map(|t| t.turn.clone())
            .collect()
    }
}

/// Where a tool call lives, for result attachment.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BlockRef {
    pub turn: usize,
    pub block: usize,
}

/// Size discipline (design §6): prose, queued text, tool input and results
/// are all capped so one record cannot dominate a page.
fn cap_block(block: Block) -> Block {
    match block {
        Block::Text { md } => Block::Text {
            md: cap_owned(md).0,
        },
        Block::Thinking { count, text } => Block::Thinking {
            count,
            text: text.map(|t| cap_owned(t).0),
        },
        Block::Queued { op, text, injected } => Block::Queued {
            op,
            text: cap_owned(text).0,
            injected,
        },
        Block::ToolCall {
            id,
            name,
            tool,
            title,
            input,
            mut result,
        } => {
            if let Some(r) = result.as_mut() {
                r.cap();
            }
            Block::ToolCall {
                id,
                name,
                tool,
                title,
                input: clip_input(input),
                result,
            }
        }
        other => other,
    }
}

/// Shared fold state. Provider adapters push turns/blocks through this so the
/// invariants (stable ids, result attachment, note placement, artifact dedup,
/// stats) live in one place.
#[derive(Clone)]
pub(crate) struct Fold<'a> {
    pub provider: Provider,
    pub opts: FoldOpts<'a>,
    pub turns: Vec<FoldedTurn>,
    pub stats: Stats,
    pub session_id: Option<String>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub first_prompt: Option<String>,
    pub first_ts: Option<String>,
    pub last_ts: Option<String>,
    /// tool call id → location, for `tool_result` attachment.
    pub tool_calls: HashMap<String, BlockRef>,
    /// Pages start at this record (a window's first whole turn).
    pub base: usize,
    /// Byte-window cursor state (set only by O(1) byte-offset windows).
    pub base_byte: Option<u64>,
    pub byte_offset_base: usize,
    pub byte_offsets: Vec<u64>,
    /// `Agent` tool call id → the `agentId` its result reported (Claude), so a
    /// spawned agent with no `.meta.json` sidecar still gets a `subagent` block.
    pub agent_ids: HashMap<String, String>,
    /// Notes that arrived before any turn existed, or from records that
    /// produced no turn of their own; attached to the next turn created.
    pub pending_notes: Vec<SystemNote>,
    pub pending_blocks: Vec<Block>,
    artifacts: Vec<Artifact>,
    artifact_index: HashMap<String, usize>,
    /// Deduped token totals (Claude: per `(message.id, requestId)`).
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub usage_seen: bool,
    pub cost_usd: f64,
    pub cost_fallback: Option<f64>,
    /// Usage reported before its assistant turn existed (a Codex call whose
    /// `token_count` lands ahead of any visible item); the next assistant
    /// turn takes it.
    pub pending_usage: Option<TurnUsage>,
    /// Highest `idx` ever passed to `touch(t, idx)` for a non-final turn
    /// (`t + 1 < turns.len()`). When `since > out_of_order_max_last`, `last`
    /// is monotonic in the tail and `turns_since` can stop early in reverse.
    out_of_order_max_last: usize,
    /// Non-final turns updated out-of-order (`turn_idx -> latest record idx`),
    /// so `turns_since` avoids a full-history walk when a late tool result
    /// mutates an earlier turn.
    out_of_order_turns: HashMap<usize, usize>,
}

impl<'a> Fold<'a> {
    pub fn new(provider: Provider, opts: FoldOpts<'a>) -> Self {
        Self {
            provider,
            opts,
            turns: Vec::new(),
            stats: Stats::default(),
            session_id: None,
            title: None,
            cwd: None,
            model: None,
            first_prompt: None,
            first_ts: None,
            last_ts: None,
            tool_calls: HashMap::new(),
            agent_ids: HashMap::new(),
            pending_notes: Vec::new(),
            pending_blocks: Vec::new(),
            artifacts: Vec::new(),
            artifact_index: HashMap::new(),
            input_tokens: 0,
            output_tokens: 0,
            cache_read: 0,
            cache_write: 0,
            usage_seen: false,
            cost_usd: 0.0,
            cost_fallback: None,
            pending_usage: None,
            base: 0,
            base_byte: None,
            byte_offset_base: 0,
            byte_offsets: Vec::new(),
            out_of_order_max_last: 0,
            out_of_order_turns: HashMap::new(),
        }
    }

    /// Note a record's timestamp for the first/last bounds.
    pub fn saw_ts(&mut self, ts: Option<&str>) {
        if let Some(ts) = ts {
            if self.first_ts.is_none() {
                self.first_ts = Some(ts.to_string());
            }
            self.last_ts = Some(ts.to_string());
        }
    }

    /// Start a turn; drains pending notes/blocks into it. Returns its index.
    pub fn new_turn(
        &mut self,
        id: String,
        role: Role,
        ts: Option<String>,
        model: Option<String>,
        idx: usize,
    ) -> usize {
        let blocks = std::mem::take(&mut self.pending_blocks);
        let turn = Turn {
            id,
            role,
            ts,
            blocks,
            duration_ms: None,
            model,
            system: std::mem::take(&mut self.pending_notes),
            reasoning_steps: 0,
            usage: (role == Role::Assistant)
                .then(|| self.pending_usage.take())
                .flatten(),
        };
        self.turns.push(FoldedTurn {
            turn,
            first: idx,
            last: idx,
        });
        self.stats.turns += 1;
        self.turns.len() - 1
    }

    /// Record index `idx` touched turn `t`.
    pub fn touch(&mut self, t: usize, idx: usize) {
        let len = self.turns.len();
        if let Some(ft) = self.turns.get_mut(t) {
            if idx > ft.last {
                ft.last = idx;
                if t + 1 < len {
                    self.out_of_order_max_last = self.out_of_order_max_last.max(idx);
                    self.out_of_order_turns
                        .entry(t)
                        .and_modify(|prev| *prev = (*prev).max(idx))
                        .or_insert(idx);
                }
            }
        }
    }

    pub fn last_turn(&self) -> Option<usize> {
        self.turns.len().checked_sub(1)
    }

    /// Index of the most recent turn with `role`.
    pub fn last_turn_with_role(&self, role: Role) -> Option<usize> {
        self.turns.iter().rposition(|t| t.turn.role == role)
    }

    /// Append a block to turn `t` and return its block index.
    pub fn push_block(&mut self, t: usize, block: Block, idx: usize) -> usize {
        let block = cap_block(block);
        let is_call = matches!(block, Block::ToolCall { .. });
        self.touch(t, idx);
        let ft = &mut self.turns[t];
        ft.turn.blocks.push(block);
        if is_call {
            self.stats.tool_calls += 1;
        }
        ft.turn.blocks.len() - 1
    }

    /// Append a tool call and register it for result attachment.
    #[allow(clippy::too_many_arguments)]
    pub fn push_tool_call(
        &mut self,
        t: usize,
        id: String,
        name: String,
        tool: ToolKind,
        title: String,
        input: Value,
        result: Option<ToolResult>,
        idx: usize,
    ) -> BlockRef {
        let block = Block::ToolCall {
            id: id.clone(),
            name,
            tool,
            title,
            input,
            result,
        };
        let b = self.push_block(t, block, idx);
        let r = BlockRef { turn: t, block: b };
        if !id.is_empty() {
            self.tool_calls.insert(id, r);
        }
        r
    }

    /// Attach `result` to the tool call with `id`. Returns the call's location
    /// (so the caller can add sibling blocks) or `None` for an orphan.
    pub fn attach_result(&mut self, id: &str, result: ToolResult, idx: usize) -> Option<BlockRef> {
        let r = *self.tool_calls.get(id)?;
        if let Some(Block::ToolCall { result: slot, .. }) =
            self.turns[r.turn].turn.blocks.get_mut(r.block)
        {
            // A structured enrichment (Codex `patch_apply_end`) may land before
            // the plain output for the same call: keep what only it knew.
            let mut result = result;
            result.cap();
            if let Some(prev) = slot.take() {
                if self.provider == Provider::Codex {
                    result.ok &= prev.ok;
                }
                if result.patch.is_none() {
                    result.patch = prev.patch;
                }
                if result.file_path.is_none() {
                    result.file_path = prev.file_path;
                }
                if result.text.is_none() {
                    result.text = prev.text;
                    result.bytes = prev.bytes;
                    result.truncated = prev.truncated;
                }
            }
            *slot = Some(result);
        }
        self.touch(r.turn, idx);
        Some(r)
    }

    /// Mutable access to a tool call's current result (to enrich it later).
    pub fn result_mut(&mut self, r: BlockRef) -> Option<&mut ToolResult> {
        match self.turns.get_mut(r.turn)?.turn.blocks.get_mut(r.block)? {
            Block::ToolCall { result, .. } => result.as_mut(),
            _ => None,
        }
    }

    /// The tool call's `input`, if `r` points at one.
    pub fn call_input(&self, r: BlockRef) -> Option<&Value> {
        match self.turns.get(r.turn)?.turn.blocks.get(r.block)? {
            Block::ToolCall { input, .. } => Some(input),
            _ => None,
        }
    }

    /// Attach a system note to turn `t` (or buffer it when there is none yet).
    pub fn note(&mut self, t: Option<usize>, note: SystemNote, idx: usize) {
        match t {
            Some(t) if t < self.turns.len() => {
                self.turns[t].turn.system.push(note);
                self.touch(t, idx);
            }
            _ => self.pending_notes.push(note),
        }
    }

    /// Append a non-call block to turn `t`, or buffer it for the next turn.
    pub fn block_or_pending(&mut self, t: Option<usize>, block: Block, idx: usize) {
        match t {
            Some(t) if t < self.turns.len() => {
                self.push_block(t, block, idx);
            }
            _ => self.pending_blocks.push(block),
        }
    }

    /// An unrecognized record: a `notice{kind:other}` on the last turn plus a
    /// stat, so nothing is dropped silently (design §3 "lossless, quiet").
    pub fn unknown(&mut self, label: &str, idx: usize) {
        self.stats.unknown_records += 1;
        let note = SystemNote {
            kind: SystemNoteKind::Other,
            title: format!("Unknown record: {label}"),
            body: None,
        };
        let t = self.last_turn();
        self.block_or_pending(t, Block::Notice { note }, idx);
    }

    /// Add / bump a marker-only `thinking` block on turn `t`.
    pub fn thinking(&mut self, t: usize, idx: usize) {
        self.stats.thinking_steps += 1;
        self.touch(t, idx);
        let ft = &mut self.turns[t];
        for b in ft.turn.blocks.iter_mut().rev() {
            if let Block::Thinking { count, text: None } = b {
                *count += 1;
                return;
            }
        }
        ft.turn.blocks.push(Block::Thinking {
            count: 1,
            text: None,
        });
    }

    /// Add a `thinking` block carrying persisted reasoning prose on turn `t`.
    pub fn thinking_prose(&mut self, t: usize, text: String, idx: usize) {
        self.stats.thinking_steps += 1;
        self.push_block(
            t,
            Block::Thinking {
                count: 1,
                text: Some(text),
            },
            idx,
        );
    }

    /// Extract one base64 image: returns the image id (written when a store is
    /// configured).
    pub fn image(&mut self, media_type: &str, data_b64: &str) -> String {
        match self.opts.images.as_ref() {
            Some(store) => store.put(media_type, data_b64),
            None => ImageStore::id_for(data_b64),
        }
    }

    /// Build a [`ToolResult`] from free text (+ optional image ids), capped.
    pub fn result_from_text(ok: bool, text: &str, image_ids: Vec<String>) -> ToolResult {
        let bytes = text.len() as u64;
        let (capped, truncated) = cap_text(text);
        ToolResult {
            ok,
            text: (!capped.is_empty()).then_some(capped),
            truncated,
            bytes,
            image_ids,
            patch: None,
            file_path: None,
            elided: false,
        }
    }

    /// Register an artifact (dedup PER PATH; the last producing turn wins).
    pub fn artifact(
        &mut self,
        kind: ArtifactKind,
        path: Option<String>,
        url: Option<String>,
        turn_id: &str,
        produced_at: Option<String>,
    ) -> Option<Artifact> {
        let key = path.clone().or_else(|| url.clone())?;
        let id = Artifact::id_for(kind, &key);
        let label = match (&path, &url) {
            (Some(p), _) => basename(p).to_string(),
            (None, Some(u)) if kind == ArtifactKind::Pr => pr_label(u),
            (None, Some(u)) => u.clone(),
            _ => key.clone(),
        };
        let mime = path.as_deref().and_then(mime_for_path).map(str::to_string);
        let art = Artifact {
            id: id.clone(),
            kind,
            label,
            path,
            url,
            mime,
            produced_at,
            turn_id: turn_id.to_string(),
        };
        match self.artifact_index.get(&id) {
            Some(&i) => {
                self.artifacts[i].turn_id = art.turn_id.clone();
                if art.produced_at.is_some() {
                    self.artifacts[i].produced_at = art.produced_at.clone();
                }
            }
            None => {
                self.artifact_index.insert(id, self.artifacts.len());
                self.artifacts.push(art.clone());
            }
        }
        Some(art)
    }

    /// Accumulate one deduped usage sample.
    pub fn usage(
        &mut self,
        model: &str,
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write: u64,
        cache_write_1h: u64,
    ) {
        self.usage_seen = true;
        self.input_tokens = self.input_tokens.saturating_add(input);
        self.output_tokens = self.output_tokens.saturating_add(output);
        self.cache_read = self.cache_read.saturating_add(cache_read);
        self.cache_write = self.cache_write.saturating_add(cache_write);
        if let Some(price) = self.opts.price {
            self.cost_usd += price(
                model,
                input,
                output,
                cache_read,
                cache_write,
                cache_write_1h,
            );
        }
    }

    /// Add one API call's tokens to assistant turn `t` (touching it, so the
    /// live delta re-sends the turn), or hold them for the next assistant
    /// turn when `t` is `None`.
    pub fn turn_usage(&mut self, t: Option<usize>, u: TurnUsage, idx: usize) {
        match t.filter(|&t| t < self.turns.len()) {
            Some(t) => {
                self.turns[t]
                    .turn
                    .usage
                    .get_or_insert_with(TurnUsage::default)
                    .add(&u);
                self.touch(t, idx);
            }
            None => self
                .pending_usage
                .get_or_insert_with(TurnUsage::default)
                .add(&u),
        }
    }

    /// Add a turn's duration to the transcript total (saturating).
    pub fn add_duration(&mut self, ms: u64) {
        self.stats.duration_ms = Some(self.stats.duration_ms.unwrap_or(0).saturating_add(ms));
    }

    /// Clone only the selected finalized turns. Indexes and the all-history
    /// artifact registry stay in the mutable folder. One oversized newest turn
    /// is retained, matching the existing page contract.
    pub fn window(
        &self,
        record_count: usize,
        before: Option<usize>,
        limit: usize,
        byte_limit: usize,
    ) -> Folded {
        if self.turns.is_empty() {
            return self.clone().finish(record_count);
        }
        let end = self
            .turns
            .partition_point(|t| before.is_none_or(|b| t.first < b));
        let lo = self.turns.partition_point(|t| t.first < self.base);
        let start = end.saturating_sub(limit.max(1)).max(lo);
        let mut placements_by_turn: HashMap<usize, Vec<(usize, Block)>> = HashMap::new();
        if !self.opts.subagents.is_empty() || !self.agent_ids.is_empty() {
            for (r, block) in self.subagent_placements(|turn| turn >= start && turn < end) {
                placements_by_turn
                    .entry(r.turn)
                    .or_default()
                    .push((r.block, block));
            }
        }
        let mut turns = Vec::new();
        let mut bytes = 0usize;
        let mut lines = 0usize;
        let enforce_lines = byte_limit <= PAGE_BYTES_BUDGET;
        let last_turn = self.last_turn();
        for index in (start..end).rev() {
            // Check the byte/line budget against the uncloned turn BEFORE
            // cloning: appending pending notes/blocks or subagent blocks only
            // increases both metrics, so exceeding the budget here guarantees
            // the cloned turn would be dropped anyway.
            let raw = &self.turns[index];
            let base_bytes = raw.turn.estimated_json_bytes();
            let base_lines = estimate_turn_lines(&raw.turn);
            if !turns.is_empty()
                && (bytes.saturating_add(base_bytes) > byte_limit
                    || (enforce_lines && lines.saturating_add(base_lines) > PAGE_LINES_BUDGET))
            {
                break;
            }
            let is_last = Some(index) == last_turn
                && (!self.pending_notes.is_empty() || !self.pending_blocks.is_empty());
            let placed = placements_by_turn.remove(&index);
            let mut item = raw.clone();
            if is_last {
                item.turn.system.extend(self.pending_notes.iter().cloned());
                item.turn
                    .blocks
                    .extend(self.pending_blocks.iter().cloned().map(cap_block));
            }
            if let Some(ref placed_blocks) = placed {
                for (block_idx, block) in placed_blocks {
                    let at = (block_idx + 1).min(item.turn.blocks.len());
                    item.turn.blocks.insert(at, block.clone());
                }
            }
            let (turn_bytes, turn_lines) = if is_last || placed.is_some() {
                (
                    item.turn.estimated_json_bytes(),
                    estimate_turn_lines(&item.turn),
                )
            } else {
                (base_bytes, base_lines)
            };
            bytes = bytes.saturating_add(turn_bytes);
            lines = lines.saturating_add(turn_lines);
            if !turns.is_empty()
                && (bytes > byte_limit || (enforce_lines && lines > PAGE_LINES_BUDGET))
            {
                break;
            }
            turns.push(item);
        }
        turns.reverse();
        // Finalize cumulative statistics using a tiny metadata-only fold.
        let mut meta = Fold::new(
            self.provider,
            FoldOpts {
                price: self.opts.price,
                ..FoldOpts::default()
            },
        );
        meta.stats = self.stats.clone();
        meta.input_tokens = self.input_tokens;
        meta.output_tokens = self.output_tokens;
        meta.cache_read = self.cache_read;
        meta.cache_write = self.cache_write;
        meta.usage_seen = self.usage_seen;
        meta.cost_usd = self.cost_usd;
        meta.cost_fallback = self.cost_fallback;
        meta.session_id = self.session_id.clone();
        meta.title = self.title.clone();
        meta.cwd = self.cwd.clone();
        meta.model = self.model.clone();
        meta.first_prompt = self.first_prompt.clone();
        meta.first_ts = self.first_ts.clone();
        meta.last_ts = self.last_ts.clone();
        meta.base = self.base;
        meta.base_byte = self.base_byte;
        meta.byte_offset_base = self.byte_offset_base;
        meta.byte_offsets = self.byte_offsets.clone();
        let mut out = meta.finish(record_count);
        out.turns = turns;
        out
    }

    pub fn page(
        &self,
        record_count: usize,
        before: Option<usize>,
        limit: usize,
        subagents: Vec<SubagentMeta>,
    ) -> Transcript {
        if self.turns.is_empty() {
            return self
                .clone()
                .finish(record_count)
                .page(before, limit, subagents);
        }
        let window = self.window(record_count, before, limit, PAGE_BYTES_BUDGET);
        let first_idx = window.turns.first().map(|t| t.first);
        let (has_earlier, cursor) = if let Some(base_byte) = self.base_byte {
            let has_earlier = base_byte > 0
                || first_idx.is_some_and(|first| {
                    self.turns
                        .first()
                        .is_some_and(|oldest| oldest.first < first)
                });
            let cursor = window.format_byte_cursor(first_idx, base_byte);
            (has_earlier, cursor)
        } else {
            let has_earlier = self.base > 0
                || first_idx.is_some_and(|first| {
                    self.turns
                        .first()
                        .is_some_and(|oldest| oldest.first < first)
                });
            let cursor = first_idx
                .or((self.base > 0).then_some(self.base))
                .map(|f| f.to_string())
                .unwrap_or_else(|| before.map(|b| b.to_string()).unwrap_or_else(|| "0".into()));
            (has_earlier, cursor)
        };
        Transcript {
            session_id: window.session_id,
            provider: window.provider,
            title: window.title,
            cwd: window.cwd,
            model: window.model,
            cursor,
            has_earlier,
            turns: window.turns.into_iter().map(|t| t.turn).collect(),
            stats: window.stats,
            subagents,
            unavailable_reason: None,
        }
    }

    /// A [`Folded`] view of the fold so far without consuming it (live tails
    /// snapshot after every delta). Clones the turns; still far cheaper than
    /// re-parsing the file.
    pub fn snapshot(&self, record_count: usize) -> Folded {
        self.clone().finish(record_count)
    }

    /// Exactly `self.snapshot(n).turns_since(since)` — the live-tail delta —
    /// but cloning only the turns touched since `since` (plus what `finish`
    /// would add to them: the pending notes/blocks on the last turn and the
    /// `subagent` blocks). A 4k-turn fold no longer clones every turn, tool-call
    /// index and artifact per poll to send the one or two turns that moved.
    /// `finish` never moves a turn's `last`, so the touched set is the same.
    pub fn turns_since(&self, since: usize) -> Vec<Turn> {
        let Some(last) = self.last_turn() else {
            // No turn yet: `finish` may synthesize one from pending notes —
            // that path is tiny (no turns to clone), so just run it.
            return self.clone().finish(0).turns_since(since);
        };
        let mut out: std::collections::BTreeMap<usize, Turn> = std::collections::BTreeMap::new();
        // Fast reverse tail scan from the end, stopping at the first turn
        // below `since`.
        for (i, t) in self.turns.iter().enumerate().rev() {
            if t.last < since {
                break;
            }
            out.insert(i, t.turn.clone());
        }
        // Any non-final turn updated out-of-order at or after `since` is
        // tracked explicitly in `out_of_order_turns` — avoids walking the full
        // turn history when one late tool result arrives.
        if since <= self.out_of_order_max_last {
            for (&i, &last_idx) in &self.out_of_order_turns {
                if last_idx >= since && !out.contains_key(&i) {
                    if let Some(t) = self.turns.get(i) {
                        out.insert(i, t.turn.clone());
                    }
                }
            }
        }
        if out.is_empty() {
            return Vec::new();
        }
        // `finish` flushes leftovers onto the last turn before placing
        // subagents; appending at the end never shifts a placement's index.
        if let Some(t) = out.get_mut(&last) {
            t.system.extend(self.pending_notes.iter().cloned());
            t.blocks
                .extend(self.pending_blocks.iter().cloned().map(cap_block));
        }
        for (r, block) in self.subagent_placements(|turn| out.contains_key(&turn)) {
            if let Some(t) = out.get_mut(&r.turn) {
                let at = (r.block + 1).min(t.blocks.len());
                t.blocks.insert(at, block);
            }
        }
        out.into_values().collect()
    }

    /// Like [`Self::turns_since`], but pre-computes tool-result elision caps on
    /// borrowed turns BEFORE cloning so oversized tool results (up to 64 KiB
    /// `text` + `patch` × dozens of blocks) are truncated *during* clone instead
    /// of allocating and immediately discarding multi-MB strings. Returns
    /// `(turns, estimated_json_bytes)`.
    pub fn turns_since_trimmed(
        &self,
        since: usize,
        event_cap: usize,
        trim_text: usize,
    ) -> (Vec<Turn>, usize) {
        let Some(last) = self.last_turn() else {
            let mut turns = self.clone().finish(0).turns_since(since);
            let size = trim_turns_in_place(&mut turns, event_cap, trim_text);
            return (turns, size);
        };
        let mut touched: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        for (i, t) in self.turns.iter().enumerate().rev() {
            if t.last < since {
                break;
            }
            touched.insert(i);
        }
        if since <= self.out_of_order_max_last {
            for (&i, &last_idx) in &self.out_of_order_turns {
                if last_idx >= since && i < self.turns.len() {
                    touched.insert(i);
                }
            }
        }
        if touched.is_empty() {
            return (Vec::new(), 0);
        }
        let borrowed: Vec<&Turn> = touched.iter().map(|&i| &self.turns[i].turn).collect();
        let initial_size: usize = borrowed.iter().map(|t| t.estimated_json_bytes()).sum();
        let (text_cap, patch_cap, _) = plan_trim(&borrowed, initial_size, event_cap, trim_text);

        let mut out: std::collections::BTreeMap<usize, Turn> = std::collections::BTreeMap::new();
        for &i in &touched {
            out.insert(
                i,
                clone_turn_trimmed(&self.turns[i].turn, text_cap, patch_cap),
            );
        }
        let mut had_extra = false;
        if let Some(t) = out.get_mut(&last) {
            if !self.pending_notes.is_empty() || !self.pending_blocks.is_empty() {
                had_extra = true;
                t.system.extend(self.pending_notes.iter().cloned());
                t.blocks
                    .extend(self.pending_blocks.iter().cloned().map(cap_block));
            }
        }
        for (r, block) in self.subagent_placements(|turn| out.contains_key(&turn)) {
            if let Some(t) = out.get_mut(&r.turn) {
                had_extra = true;
                let at = (r.block + 1).min(t.blocks.len());
                t.blocks.insert(at, block);
            }
        }
        let mut turns: Vec<Turn> = out.into_values().collect();
        let size = if had_extra {
            trim_turns_in_place(&mut turns, event_cap, trim_text)
        } else {
            turns.iter().map(Turn::estimated_json_bytes).sum()
        };
        (turns, size)
    }

    pub fn tool_block(&self, tool_id: &str) -> Option<Block> {
        let r = self.tool_calls.get(tool_id)?;
        self.turns.get(r.turn)?.turn.blocks.get(r.block).cloned()
    }

    /// Every artifact registered so far (the live tail diffs these by id).
    pub fn artifacts(&self) -> &[Artifact] {
        &self.artifacts
    }

    /// Subagent metadata attached/discovered so far.
    pub fn subagents(&self) -> &[SubagentMeta] {
        &self.opts.subagents
    }

    /// Finish: flush pending notes/blocks onto the last turn, attach subagent
    /// blocks, finalize stats.
    pub fn finish(mut self, record_count: usize) -> Folded {
        if let Some(t) = self.last_turn() {
            let notes = std::mem::take(&mut self.pending_notes);
            let blocks = std::mem::take(&mut self.pending_blocks);
            let last_idx = self.turns[t].last;
            for n in notes {
                self.note(Some(t), n, last_idx);
            }
            for b in blocks {
                self.push_block(t, b, last_idx);
            }
        } else if !self.pending_notes.is_empty() || !self.pending_blocks.is_empty() {
            // A file with system-only content (e.g. a fresh session that only
            // has sidecars): keep it visible as one system-only user turn.
            let t = self.new_turn("r0".into(), Role::User, self.first_ts.clone(), None, 0);
            let _ = t;
        }
        self.attach_subagents();
        self.stats.input_tokens = self.usage_seen.then_some(
            self.input_tokens
                .saturating_add(self.cache_read)
                .saturating_add(self.cache_write),
        );
        self.stats.output_tokens = self.usage_seen.then_some(self.output_tokens);
        self.stats.cost_usd = if self.usage_seen && self.opts.price.is_some() {
            Some(self.cost_usd)
        } else {
            self.cost_fallback
        };
        if self.base > 0 || self.base_byte.is_some_and(|b| b > 0) {
            // A window's totals would read as the conversation's: say none.
            let s = &mut self.stats;
            (s.cost_usd, s.input_tokens, s.output_tokens, s.duration_ms) = (None, None, None, None);
        }
        let subagents = self.opts.subagents;
        Folded {
            provider: self.provider,
            session_id: self.session_id,
            title: self.title,
            cwd: self.cwd,
            model: self.model,
            turns: self.turns,
            stats: self.stats,
            artifacts: self.artifacts,
            subagents,
            record_count,
            first_prompt: self.first_prompt,
            first_ts: self.first_ts,
            last_ts: self.last_ts,
            base: self.base,
            base_byte: self.base_byte,
            byte_offset_base: self.byte_offset_base,
            byte_offsets: self.byte_offsets,
        }
    }

    /// Insert a `subagent` block after every `Agent` tool call that a sidecar
    /// names via `toolUseId`; agents whose result carried an `agentId` but have
    /// no sidecar still get one from the call's input.
    fn attach_subagents(&mut self) {
        let placements = self.subagent_placements(|_| true);
        for (r, block) in placements {
            if let Some(ft) = self.turns.get_mut(r.turn) {
                let at = (r.block + 1).min(ft.turn.blocks.len());
                ft.turn.blocks.insert(at, block);
            }
        }
    }

    /// The `subagent` blocks `attach_subagents` inserts, sorted back-to-front
    /// (so inserting in order keeps earlier indices valid). `keep` filters by
    /// turn index BEFORE a block is built (the live delta only needs the
    /// touched turns').
    fn subagent_placements(&self, keep: impl Fn(usize) -> bool) -> Vec<(BlockRef, Block)> {
        let mut placements: Vec<(BlockRef, Block)> = Vec::new();
        let mut covered: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for meta in &self.opts.subagents {
            let Some(tid) = meta.tool_use_id.as_deref() else {
                continue;
            };
            let Some(&r) = self.tool_calls.get(tid) else {
                continue;
            };
            covered.insert(tid);
            if !keep(r.turn) {
                continue;
            }
            let status = self.subagent_status(r);
            placements.push((
                r,
                Block::Subagent {
                    agent_id: meta.agent_id.clone(),
                    description: meta.description.clone(),
                    agent_type: meta.agent_type.clone(),
                    status,
                },
            ));
        }
        // Agent calls whose result reported an `agentId` but have no sidecar.
        let orphans: Vec<(String, BlockRef)> = self
            .agent_ids
            .iter()
            .filter(|(tid, _)| !covered.contains(tid.as_str()))
            .filter_map(|(tid, agent_id)| self.tool_calls.get(tid).map(|r| (agent_id.clone(), *r)))
            .filter(|(_, r)| keep(r.turn))
            .collect();
        for (agent_id, r) in orphans {
            let Some(input) = self.call_input(r).cloned() else {
                continue;
            };
            let description = input
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let agent_type = input
                .get("subagent_type")
                .and_then(Value::as_str)
                .unwrap_or("agent")
                .to_string();
            let status = self.subagent_status(r);
            placements.push((
                r,
                Block::Subagent {
                    agent_id,
                    description,
                    agent_type,
                    status,
                },
            ));
        }
        // Insert from the back so earlier block indices stay valid.
        placements.sort_by_key(|(r, _)| std::cmp::Reverse((r.turn, r.block)));
        placements
    }

    fn subagent_status(&self, r: BlockRef) -> Option<SubagentStatus> {
        match self.turns.get(r.turn)?.turn.blocks.get(r.block)? {
            Block::ToolCall { result: None, .. } => Some(SubagentStatus::Running),
            Block::ToolCall {
                result: Some(res), ..
            } => Some(if res.ok {
                SubagentStatus::Done
            } else {
                SubagentStatus::Error
            }),
            _ => None,
        }
    }
}

/// Default per-result byte retention during the first live-delta elision pass
/// (matching `transcript_tail::TRIM_TEXT`).
pub const DEFAULT_TRIM_TEXT: usize = 4 * 1024;

#[inline]
fn floor_char_boundary(s: &str, max: usize) -> usize {
    if s.len() <= max {
        return s.len();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn plan_trim(
    turns: &[&Turn],
    initial_size: usize,
    event_cap: usize,
    trim_text: usize,
) -> (Option<usize>, Option<usize>, usize) {
    let mut size = initial_size;
    let mut text_cap: Option<usize> = None;
    let mut patch_cap: Option<usize> = None;
    if size <= event_cap {
        return (None, None, size);
    }
    for keep in [trim_text, 1024, 256, 0] {
        for is_patch in [false, true] {
            if size <= event_cap {
                return (text_cap, patch_cap, size);
            }
            let prev_cap = if is_patch { patch_cap } else { text_cap };
            let mut saved = 0usize;
            for turn in turns {
                for block in &turn.blocks {
                    let Block::ToolCall {
                        result: Some(r), ..
                    } = block
                    else {
                        continue;
                    };
                    let field = if is_patch { &r.patch } else { &r.text };
                    if let Some(s) = field.as_deref() {
                        let cur_len = prev_cap.map_or(s.len(), |c| floor_char_boundary(s, c));
                        let new_len = floor_char_boundary(s, keep);
                        saved = saved.saturating_add(cur_len.saturating_sub(new_len));
                    }
                }
            }
            size = size.saturating_sub(saved);
            if is_patch {
                patch_cap = Some(keep);
            } else {
                text_cap = Some(keep);
            }
        }
    }
    (text_cap, patch_cap, size)
}

fn clone_str_capped(s: &str, cap: Option<usize>) -> (String, bool) {
    match cap {
        Some(max) if s.len() > max => {
            let end = floor_char_boundary(s, max);
            (s[..end].to_string(), true)
        }
        _ => (s.to_string(), false),
    }
}

fn clone_turn_trimmed(turn: &Turn, text_cap: Option<usize>, patch_cap: Option<usize>) -> Turn {
    if text_cap.is_none() && patch_cap.is_none() {
        return turn.clone();
    }
    let mut blocks = Vec::with_capacity(turn.blocks.len());
    for block in &turn.blocks {
        match block {
            Block::ToolCall {
                id,
                name,
                tool,
                title,
                input,
                result: Some(r),
            } => {
                let (text, cut_text) = match r.text.as_deref() {
                    Some(s) => {
                        let (out, cut) = clone_str_capped(s, text_cap);
                        (Some(out), cut)
                    }
                    None => (None, false),
                };
                let (patch, cut_patch) = match r.patch.as_deref() {
                    Some(s) => {
                        let (out, cut) = clone_str_capped(s, patch_cap);
                        (Some(out), cut)
                    }
                    None => (None, false),
                };
                blocks.push(Block::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    tool: *tool,
                    title: title.clone(),
                    input: input.clone(),
                    result: Some(ToolResult {
                        ok: r.ok,
                        text,
                        truncated: r.truncated,
                        bytes: r.bytes,
                        image_ids: r.image_ids.clone(),
                        patch,
                        file_path: r.file_path.clone(),
                        elided: r.elided || cut_text || cut_patch,
                    }),
                });
            }
            other => blocks.push(other.clone()),
        }
    }
    Turn {
        id: turn.id.clone(),
        role: turn.role,
        ts: turn.ts.clone(),
        blocks,
        duration_ms: turn.duration_ms,
        model: turn.model.clone(),
        system: turn.system.clone(),
        reasoning_steps: turn.reasoning_steps,
        usage: turn.usage,
    }
}

fn trim_turns_in_place(turns: &mut [Turn], event_cap: usize, trim_text: usize) -> usize {
    let mut size: usize = turns.iter().map(Turn::estimated_json_bytes).sum();
    for keep in [trim_text, 1024, 256, 0] {
        for is_patch in [false, true] {
            if size <= event_cap {
                return size;
            }
            let mut saved = 0usize;
            for turn in turns.iter_mut() {
                for block in &mut turn.blocks {
                    let Block::ToolCall {
                        result: Some(r), ..
                    } = block
                    else {
                        continue;
                    };
                    let field = if is_patch { &mut r.patch } else { &mut r.text };
                    if let Some(s) = field.as_mut() {
                        if s.len() > keep {
                            let before = s.len();
                            let end = floor_char_boundary(s, keep);
                            s.truncate(end);
                            saved = saved.saturating_add(before - s.len());
                            r.elided = true;
                        }
                    }
                }
            }
            size = size.saturating_sub(saved);
        }
    }
    size
}

fn folder_parts<'a, 'b>(folder: &'b mut crate::Folder<'a>) -> (&'b mut Fold<'a>, &'b mut usize) {
    match folder {
        crate::Folder::Claude(c) => c.parts(),
        crate::Folder::Codex(c) => c.parts(),
        crate::Folder::Agy(a) => a.parts(),
    }
}

impl<'a> crate::Folder<'a> {
    /// Push one trimmed raw JSONL line at its exact `byte_offset` in the file.
    /// Uses each provider's fast-header pre-skip (zero `Value` DOM allocation on
    /// skipped sidecars/checkpoints/Codex `response_item`) and records
    /// `byte_offset` in `byte_offsets` when byte-windowed so `page()` continues
    /// emitting exact `b:<offset>` cursors for newly appended turns.
    pub fn push_raw_line_at(&mut self, byte_offset: u64, line: &[u8]) -> bool {
        {
            let (fold, count) = folder_parts(self);
            if fold.base_byte.is_some()
                && *count >= fold.byte_offset_base
                && fold.byte_offsets.len() == *count - fold.byte_offset_base
            {
                fold.byte_offsets.push(byte_offset);
            }
        }
        self.push_raw_line(line)
    }

    /// Live-tail delta that elides oversized tool results *during* clone when
    /// the touched turns exceed `event_cap`. Returns `(turns, estimated_bytes)`.
    pub fn turns_since_trimmed(&mut self, since: usize, event_cap: usize) -> (Vec<Turn>, usize) {
        let (fold, _) = folder_parts(self);
        fold.turns_since_trimmed(since, event_cap, DEFAULT_TRIM_TEXT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TOOL_TEXT_CAP;

    fn folded(n: usize) -> Folded {
        let mut f = Fold::new(Provider::Claude, FoldOpts::default());
        for i in 0..n {
            let t = f.new_turn(format!("t{i}"), Role::User, None, None, i * 2);
            f.push_block(
                t,
                Block::Text {
                    md: format!("m{i}"),
                },
                i * 2 + 1,
            );
        }
        f.finish(n * 2)
    }

    #[test]
    fn paging_walks_backwards_by_cursor() {
        let f = folded(5);
        let p = f.page(None, 2, vec![]);
        assert_eq!(
            p.turns.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["t3", "t4"]
        );
        assert!(p.has_earlier);
        assert_eq!(p.cursor, "6"); // first record of t3
        let p2 = f.page(Some(6), 2, vec![]);
        assert_eq!(
            p2.turns.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["t1", "t2"]
        );
        assert!(p2.has_earlier);
        let p3 = f.page(Some(2), 2, vec![]);
        assert_eq!(p3.turns.len(), 1);
        assert_eq!(p3.turns[0].id, "t0");
        assert!(!p3.has_earlier);
        assert_eq!(p3.cursor, "0");
        // Delta since record 7 → only t3 (last=7) and t4.
        let d = f.turns_since(7);
        assert_eq!(d.len(), 2);
    }

    #[test]
    fn page_stops_at_the_byte_budget_but_keeps_one_turn() {
        let mut f = Fold::new(Provider::Claude, FoldOpts::default());
        for i in 0..4 {
            let t = f.new_turn(format!("t{i}"), Role::User, None, None, i);
            f.push_block(
                t,
                Block::Text {
                    md: "x".repeat(60 * 1024),
                },
                i,
            );
        }
        let out = f.finish(4);
        // 4 × 60 KB fits in 2 MB → all four.
        assert_eq!(out.page(None, 10, vec![]).turns.len(), 4);
        // A huge single turn is still returned alone.
        let mut g = Fold::new(Provider::Claude, FoldOpts::default());
        for i in 0..3 {
            let t = g.new_turn(format!("t{i}"), Role::User, None, None, i);
            for _ in 0..20 {
                g.push_block(
                    t,
                    Block::Text {
                        md: "y".repeat(TOOL_TEXT_CAP),
                    },
                    i,
                );
            }
        }
        let out = g.finish(3);
        let p = out.page(None, 10, vec![]);
        assert_eq!(
            p.turns.len(),
            1,
            "each turn is ~1.3 MB; only the newest fits"
        );
        assert!(p.has_earlier);
        assert_eq!(p.turns[0].id, "t2");
    }

    #[test]
    fn artifacts_dedup_per_path_last_turn_wins() {
        let mut f = Fold::new(Provider::Claude, FoldOpts::default());
        let a = f
            .artifact(
                ArtifactKind::File,
                Some("/repo/a.md".into()),
                None,
                "t1",
                None,
            )
            .unwrap();
        let b = f
            .artifact(
                ArtifactKind::File,
                Some("/repo/a.md".into()),
                None,
                "t2",
                Some("2026".into()),
            )
            .unwrap();
        assert_eq!(a.id, b.id);
        let out = f.finish(0);
        assert_eq!(out.artifacts.len(), 1);
        assert_eq!(out.artifacts[0].turn_id, "t2");
        assert_eq!(out.artifacts[0].mime.as_deref(), Some("text/markdown"));
        assert_eq!(out.artifacts[0].label, "a.md");
    }

    #[test]
    fn pending_notes_land_on_the_next_turn_and_leftovers_on_the_last() {
        let mut f = Fold::new(Provider::Claude, FoldOpts::default());
        f.note(
            None,
            SystemNote {
                kind: SystemNoteKind::Other,
                title: "early".into(),
                body: None,
            },
            0,
        );
        let t = f.new_turn("u".into(), Role::User, None, None, 1);
        assert_eq!(f.turns[t].turn.system.len(), 1);
        f.note(
            Some(99),
            SystemNote {
                kind: SystemNoteKind::Other,
                title: "late".into(),
                body: None,
            },
            2,
        );
        let out = f.finish(3);
        assert_eq!(out.turns[0].turn.system.len(), 2);
    }

    #[test]
    fn page_enforces_ten_k_line_budget_and_walks_cursor_cleanly() {
        let mut f = Fold::new(Provider::Claude, FoldOpts::default());
        // 5 turns × ~3,000 newlines each (~15k lines total, well below the 2 MiB byte cap).
        for i in 0..5 {
            let t = f.new_turn(format!("t{i}"), Role::Assistant, None, None, i * 10);
            f.push_block(
                t,
                Block::Text {
                    md: "line\n".repeat(3_000),
                },
                i * 10 + 1,
            );
        }
        let out = f.finish(50);

        // Initial page caps at PAGE_LINES_BUDGET (10_000): 3 turns (~9,378 lines) fit; 4th (~12,504) breaks.
        let tail = out.page(None, 50, vec![]);
        assert_eq!(tail.turns.len(), 3);
        assert_eq!(
            tail.turns.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["t2", "t3", "t4"]
        );
        assert!(tail.has_earlier);
        assert_eq!(tail.cursor, "20");

        // Next page before cursor=20 returns the remaining 2 older turns without gaps or duplicates.
        let older = out.page(Some(tail.cursor.parse().unwrap()), 50, vec![]);
        assert_eq!(
            older
                .turns
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            vec!["t0", "t1"]
        );
        assert!(!older.has_earlier);
    }

    #[test]
    fn single_pass_fold_page_matches_serialized_vec_and_finished_page() {
        let mut f = Fold::new(Provider::Claude, FoldOpts::default());
        for i in 0..6 {
            let t = f.new_turn(format!("t{i}"), Role::Assistant, None, None, i * 3);
            f.push_block(
                t,
                Block::Text {
                    md: format!("hello-{i}-{}", "z".repeat(512)),
                },
                i * 3 + 1,
            );
        }
        for ft in &f.turns {
            assert_eq!(
                serialized_json_len(&ft.turn),
                Some(serde_json::to_vec(&ft.turn).unwrap().len())
            );
        }
        let finished = f.clone().finish(18);
        for (before, limit) in [(None, 3), (Some(9), 2), (Some(0), 5), (None, 20)] {
            let direct = f.page(18, before, limit, vec![]);
            let expected = finished.page(before, limit, vec![]);
            assert_eq!(direct.cursor, expected.cursor);
            assert_eq!(direct.has_earlier, expected.has_earlier);
            assert_eq!(
                direct.turns.iter().map(|t| &t.id).collect::<Vec<_>>(),
                expected.turns.iter().map(|t| &t.id).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn turns_since_tracks_out_of_order_dirty_turns_without_missing_tail() {
        let mut f = Fold::new(Provider::Claude, FoldOpts::default());
        for i in 0..50 {
            let t = f.new_turn(format!("t{i}"), Role::Assistant, None, None, i * 2);
            f.push_block(
                t,
                Block::Text {
                    md: format!("m{i}"),
                },
                i * 2 + 1,
            );
        }
        // Late tool result touches historical turn 3 at record 120, then turn 49 updates at 121.
        f.touch(3, 120);
        f.touch(49, 121);
        let delta = f.turns_since(120);
        assert_eq!(
            delta.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["t3", "t49"]
        );
        let latest = f.turns_since(121);
        assert_eq!(
            latest.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["t49"]
        );
    }

    #[test]
    fn turns_since_trimmed_elides_tool_results_during_clone() {
        let mut f = Fold::new(Provider::Claude, FoldOpts::default());
        let t = f.new_turn("t0".into(), Role::Assistant, None, None, 0);
        for i in 0..8 {
            f.push_tool_call(
                t,
                format!("call_{i}"),
                "Bash".into(),
                ToolKind::Shell,
                "cmd".into(),
                serde_json::json!({}),
                Some(ToolResult {
                    ok: true,
                    text: Some("é".repeat(12 * 1024)),
                    truncated: false,
                    bytes: 24 * 1024,
                    image_ids: vec![],
                    patch: Some("p".repeat(12 * 1024)),
                    file_path: None,
                    elided: false,
                }),
                i + 1,
            );
        }
        let (trimmed, size) = f.turns_since_trimmed(0, 64 * 1024, DEFAULT_TRIM_TEXT);
        assert!(size <= 64 * 1024, "trimmed size {size} must fit cap");
        assert_eq!(trimmed.len(), 1);
        for b in &trimmed[0].blocks {
            if let Block::ToolCall {
                result: Some(r), ..
            } = b
            {
                assert!(r.elided);
                assert!(r.text.as_deref().unwrap().len() <= DEFAULT_TRIM_TEXT);
            }
        }
        // Stored full result inside Fold must remain untouched for lazy tool fetches.
        let full = f.tool_block("call_0").unwrap();
        if let Block::ToolCall {
            result: Some(r), ..
        } = full
        {
            assert!(!r.elided);
            assert_eq!(r.text.as_deref().unwrap().len(), 24 * 1024);
        } else {
            panic!("expected tool call");
        }
    }

    #[test]
    fn perf_guard_count_str_lines_simd_parity() {
        assert_eq!(count_str_lines(""), 0);
        assert_eq!(count_str_lines("hello"), 1);
        assert_eq!(count_str_lines("a\nb\nc"), 3);
        let big = "line of tool output with some text\n".repeat(4_000);
        let expected = 1 + big.bytes().filter(|&b| b == b'\n').count() + big.len() / 120;
        assert_eq!(count_str_lines(&big), expected);
    }
}
