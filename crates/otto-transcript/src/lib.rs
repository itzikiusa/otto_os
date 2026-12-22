//! otto-transcript — the ONE parser for the agent CLIs' on-disk transcripts.
//!
//! Two consumers share it so they can never disagree:
//!   * the usage store (`otto-usage`, `otto-usage/src/tailer/driver.rs`) — the
//!     per-line token parsers + cursor/seen stores in [`usage`], extracted from
//!     `otto-usage` verbatim (frozen on-disk formats);
//!   * the conversation view — `fold` turns a whole file into the normalized
//!     [`model::Transcript`] (turns, blocks, tool calls with results, system
//!     notes, tasks, artifacts, stats), paged by record index.
//!
//! Providers: Claude Code (`~/.claude/projects/<cwd-slug>/<sid>.jsonl` +
//! `<sid>/subagents/`) and Codex (`~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`,
//! two eras). agy keeps its history in SQLite and is `unsupported` here.
//!
//! Everything is tolerant: transcript JSON is accessed through
//! `serde_json::Value`, a record the parser does not know becomes a
//! `notice{kind:"other"}` block plus `stats.unknown_records` (never a panic, never
//! a silent drop), and the whole local corpus is replayed by the `#[ignore]`d
//! test in `tests/corpus.rs`.

pub mod agy;
pub mod agy_fold;
pub mod children;
pub mod claude;
pub mod claude_config;
pub mod codex;
pub mod fold;
pub mod grok_usage;
pub mod handover;
pub mod images;
pub mod limits;
pub mod model;
pub mod muse_usage;
pub mod peek;
pub mod records;
pub mod roots;
pub mod subagents;
pub mod tailer;
pub mod turn;
pub mod usage;
pub mod util;
pub mod window;

pub use fold::PAGE_BYTES_BUDGET;
pub use fold::{FoldOpts, Folded, FoldedTurn, PriceFn};
pub use images::ImageStore;
pub use model::*;
pub use peek::{peek, Peek};
pub use records::{for_each_record, parse_records, read_head_tail, read_records};
pub use subagents::{
    read_sidecars_stamp, read_subagents, read_subagents_limited, subagent_charge, subagent_path,
    subagent_path_for, subagents_dir, SidecarsStamp, SubagentMetaCache, SubagentScanner,
};
pub use tailer::{TailDelta, Tailer};
pub use util::{TOOL_INPUT_CAP, TOOL_TEXT_CAP};

/// Fold parsed records for `provider`.
pub fn fold(provider: Provider, records: &[serde_json::Value], opts: FoldOpts<'_>) -> Folded {
    match provider {
        Provider::Claude => claude::fold_claude(records, opts),
        Provider::Codex => codex::fold_codex(records, opts),
        Provider::Agy => agy_fold::fold_agy(records, opts),
    }
}

/// Provider-neutral incremental folder for live tails (design §4.4): push the
/// records a [`Tailer`] delivers, `snapshot()` after each delta. `push`
/// returns `true` when the file must be refolded from record 0 (Codex per-file
/// decisions flipped); a `TailDelta::restarted` is the other refold signal.
#[derive(Clone)]
pub enum Folder<'a> {
    Claude(claude::ClaudeFolder<'a>),
    Codex(codex::CodexFolder<'a>),
    Agy(agy_fold::AgyFolder<'a>),
}

impl<'a> Folder<'a> {
    pub fn new(provider: Provider, opts: FoldOpts<'a>) -> Self {
        match provider {
            Provider::Claude => Folder::Claude(claude::ClaudeFolder::new(opts)),
            Provider::Codex => Folder::Codex(codex::CodexFolder::new(opts)),
            Provider::Agy => Folder::Agy(agy_fold::AgyFolder::new(opts)),
        }
    }

    /// [`seed`](Self::seed) from raw file bytes. Every provider streams one
    /// record at a time without materializing a whole-file `Vec<Value>` (Codex
    /// runs a single SIMD byte prescan for its era flags first).
    pub fn seed_bytes(&mut self, bytes: &[u8]) {
        match self {
            Folder::Claude(c) => {
                records::for_each_line_bytes(bytes, |l| c.push_raw_line(l));
            }
            Folder::Agy(a) => {
                records::for_each_line_bytes(bytes, |l| a.push_raw_line(l));
            }
            Folder::Codex(c) => {
                c.prescan_bytes(bytes);
                records::for_each_line_bytes(bytes, |l| {
                    c.push_raw_line(l);
                });
            }
        }
    }

    /// Whole-file start: prescan (Codex) then push every record.
    pub fn seed(&mut self, records: &[serde_json::Value]) {
        if let Folder::Codex(c) = self {
            for r in records {
                c.prescan(r);
            }
        }
        for r in records {
            self.push(r);
        }
    }

    pub fn push(&mut self, v: &serde_json::Value) -> bool {
        match self {
            Folder::Claude(c) => {
                c.push(v);
                false
            }
            Folder::Agy(a) => {
                a.push(v);
                false
            }
            Folder::Codex(c) => c.push(v),
        }
    }

    pub(crate) fn push_raw_line(&mut self, line: &[u8]) -> bool {
        match self {
            Folder::Claude(c) => {
                c.push_raw_line(line);
                false
            }
            Folder::Agy(a) => {
                a.push_raw_line(line);
                false
            }
            Folder::Codex(c) => c.push_raw_line(line),
        }
    }

    pub fn record_count(&self) -> usize {
        match self {
            Folder::Claude(c) => c.record_count(),
            Folder::Codex(c) => c.record_count(),
            Folder::Agy(a) => a.record_count(),
        }
    }

    pub fn set_subagents(&mut self, subagents: Vec<SubagentMeta>) {
        match self {
            Folder::Claude(c) => c.set_subagents(subagents),
            Folder::Codex(c) => c.set_subagents(subagents),
            Folder::Agy(a) => a.set_subagents(subagents),
        }
    }

    pub fn subagents(&self) -> &[SubagentMeta] {
        match self {
            Folder::Claude(c) => c.subagents(),
            Folder::Codex(c) => c.subagents(),
            Folder::Agy(a) => a.subagents(),
        }
    }

    /// Finalized newest turns without cloning older turns, provider indexes or
    /// the artifact registry. Cumulative stats/metadata are preserved. As for
    /// `page`, the newest eligible turn is kept even if it exceeds byte_limit.
    /// `artifacts` is empty: use `artifacts()` when that registry is needed.
    pub fn bounded_snapshot(&self, limit: usize, byte_limit: usize) -> Folded {
        match self {
            Folder::Claude(c) => c.bounded_snapshot(limit, byte_limit),
            Folder::Codex(c) => c.bounded_snapshot(limit, byte_limit),
            Folder::Agy(a) => a.bounded_snapshot(limit, byte_limit),
        }
    }

    /// Equivalent to snapshot().page(), copying only the requested window.
    pub fn page(
        &self,
        before: Option<usize>,
        limit: usize,
        subagents: Vec<SubagentMeta>,
    ) -> Transcript {
        match self {
            Folder::Claude(c) => c.page(before, limit, subagents),
            Folder::Codex(c) => c.page(before, limit, subagents),
            Folder::Agy(a) => a.page(before, limit, subagents),
        }
    }

    pub fn snapshot(&self) -> Folded {
        match self {
            Folder::Claude(c) => c.snapshot(),
            Folder::Codex(c) => c.snapshot(),
            Folder::Agy(a) => a.snapshot(),
        }
    }

    /// The live-tail delta: exactly `snapshot().turns_since(since)`, but only
    /// the touched turns are cloned (see `Fold::turns_since`).
    pub fn turns_since(&self, since: usize) -> Vec<Turn> {
        match self {
            Folder::Claude(c) => c.turns_since(since),
            Folder::Codex(c) => c.turns_since(since),
            Folder::Agy(a) => a.turns_since(since),
        }
    }

    /// Copy one tool block without snapshotting unrelated history.
    pub fn tool_block(&self, tool_id: &str) -> Option<Block> {
        match self {
            Folder::Claude(c) => c.tool_block(tool_id),
            Folder::Codex(c) => c.tool_block(tool_id),
            Folder::Agy(a) => a.tool_block(tool_id),
        }
    }

    /// Artifacts registered so far, in first-seen order.
    pub fn artifacts(&self) -> &[Artifact] {
        match self {
            Folder::Claude(c) => c.artifacts(),
            Folder::Codex(c) => c.artifacts(),
            Folder::Agy(a) => a.artifacts(),
        }
    }

    pub fn into_folded(self) -> Folded {
        match self {
            Folder::Claude(c) => c.into_folded(),
            Folder::Codex(c) => c.into_folded(),
            Folder::Agy(a) => a.into_folded(),
        }
    }

    /// Number the next pushed record `record` (a window's first record).
    pub fn start_at(&mut self, record: usize) {
        *self.parts().1 = record;
    }

    /// Pages never reach before record `base` (see [`window::Window::base`]).
    pub fn set_base(&mut self, base: usize) {
        self.parts().0.base = base;
    }

    /// Attach O(1) byte-offset window metadata so `page()` emits `b:<offset>`
    /// cursors without a full-file line scan.
    pub fn set_byte_window(
        &mut self,
        base_byte: u64,
        byte_offset_base: usize,
        byte_offsets: Vec<u64>,
    ) {
        let f = self.parts().0;
        f.base_byte = Some(base_byte);
        f.byte_offset_base = byte_offset_base;
        f.byte_offsets = byte_offsets;
    }

    /// First record of turn `i` of this fold.
    pub fn turn_first(&mut self, i: usize) -> Option<usize> {
        self.parts().0.turns.get(i).map(|t| t.first)
    }

    fn parts(&mut self) -> (&mut fold::Fold<'a>, &mut usize) {
        match self {
            Folder::Claude(c) => c.parts(),
            Folder::Codex(c) => c.parts(),
            Folder::Agy(a) => a.parts(),
        }
    }
}

/// Fold a transcript from its raw bytes, streaming every provider one record at
/// a time without allocating a whole-file `Vec<Value>`.
pub fn fold_bytes(provider: Provider, bytes: &[u8], opts: FoldOpts<'_>) -> Folded {
    let mut folder = Folder::new(provider, opts);
    folder.seed_bytes(bytes);
    folder.into_folded()
}

/// Read + fold a transcript file in one go.
pub fn fold_file(
    provider: Provider,
    path: &std::path::Path,
    opts: FoldOpts<'_>,
) -> std::io::Result<Folded> {
    let bytes = std::fs::read(path)?;
    Ok(fold_bytes(provider, &bytes, opts))
}

/// Explicit interactive-read limits. The charge is conservative accounting,
/// not an RSS measurement; parsing holds at most one bounded record at a time.
#[derive(Clone, Copy)]
pub struct FoldReadLimits {
    pub input_bytes: usize,
    pub record_bytes: usize,
    pub charge_bytes: usize,
}
impl Default for FoldReadLimits {
    fn default() -> Self {
        Self {
            input_bytes: 128 * 1024 * 1024,
            record_bytes: 16 * 1024 * 1024,
            charge_bytes: 256 * 1024 * 1024,
        }
    }
}

/// Stream a fixed file prefix; Codex first scans that SAME prefix for its
/// era flags. Refuse excessive input before allocation and excessive retained
/// charge before parsing/pushing another record. Never silently truncate.
pub fn fold_file_limited(
    provider: Provider,
    path: &std::path::Path,
    opts: FoldOpts<'_>,
    limits: FoldReadLimits,
) -> std::io::Result<Folded> {
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
    let exceeded = limit_exceeded;
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len > limits.input_bytes as u64 {
        return Err(exceeded());
    }
    let mut folder = Folder::new(provider, opts);
    let mut line = Vec::new();
    if let Folder::Codex(c) = &mut folder {
        file.seek(SeekFrom::Start(0))?;
        let mut reader = BufReader::new((&mut file).take(len));
        loop {
            line.clear();
            let size = (&mut reader)
                .take(limits.record_bytes.saturating_add(1) as u64)
                .read_until(b'\n', &mut line)?;
            if size > limits.record_bytes {
                return Err(exceeded());
            }
            if size == 0 || !line.ends_with(b"\n") {
                break;
            }
            let trimmed = records::trim_ascii_whitespace(&line);
            if trimmed.is_empty() {
                continue;
            }
            if c.prescan_line_bytes(trimmed) {
                break;
            }
        }
    }
    file.seek(SeekFrom::Start(0))?;
    let mut reader = BufReader::new((&mut file).take(len));
    let mut charge = 0usize;
    loop {
        line.clear();
        let size = (&mut reader)
            .take(limits.record_bytes.saturating_add(1) as u64)
            .read_until(b'\n', &mut line)?;
        if size > limits.record_bytes {
            return Err(exceeded());
        }
        if size == 0 || !line.ends_with(b"\n") {
            break;
        }
        let trimmed = records::trim_ascii_whitespace(&line);
        if trimmed.is_empty()
            || (!trimmed[0].is_ascii()
                && std::str::from_utf8(trimmed).is_ok_and(|s| s.trim().is_empty()))
        {
            continue;
        }
        charge = charge
            .saturating_add(size.saturating_mul(4))
            .saturating_add(2048);
        if charge > limits.charge_bytes {
            return Err(exceeded());
        }
        folder.push_raw_line(trimmed);
    }
    Ok(folder.into_folded())
}

/// The read refused on a resource limit (`OutOfMemory`; the server answers
/// 413 with this sentence).
pub(crate) fn limit_exceeded() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::OutOfMemory,
        "This conversation is too large to show here (transcript resource limit). Open the transcript file directly, or pick a smaller sub-agent conversation.",
    )
}

/// Guess the provider from a transcript path: Codex rollouts are named
/// `rollout-…`, Antigravity brain logs live under `brain/` / `.system_generated/logs/`
/// or `agy/` (or are named `agy-*.jsonl`), and everything else is Claude.
pub fn provider_for_path(path: &std::path::Path) -> Option<Provider> {
    let name = path.file_name()?.to_str()?;
    if !name.ends_with(".jsonl") {
        return None;
    }
    if name.starts_with("rollout-") {
        return Some(Provider::Codex);
    }
    if name.starts_with("agy-") || matches!(name, "transcript.jsonl" | "transcript_full.jsonl") {
        return Some(Provider::Agy);
    }
    let has_agy_dir = path.components().any(|c| {
        matches!(
            c.as_os_str().to_str(),
            Some("brain" | ".system_generated" | "agy")
        )
    });
    if has_agy_dir {
        return Some(Provider::Agy);
    }
    Some(Provider::Claude)
}
