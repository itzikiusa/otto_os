//! Jenkins log engine (design `otto-ci-redesign` §4, §11): a build's console
//! is streamed from Jenkins into a cache file (`cache`), parsed incrementally
//! into an outline of stages and typed blocks (`parse`), and served in three
//! lazy levels — stages, a stage's blocks, a block's lines — plus search,
//! filter, download and a compact outline for agents (`routes`). A block's
//! formatted body (HTTP calls, test rows, Docker steps, JSON, …) is produced on
//! demand by the detectors in `detect`. Contract: `docs/contracts/api.md`
//! "Jenkins log engine"; UI types: `ui/src/lib/api/types/jenkinsLog.ts`.

pub mod cache;
pub mod detect;
pub mod parse;
pub mod read;
pub mod routes;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A line range `[first, end)` of 0-based line indexes.
pub type Range = [u32; 2];

/// What a block, or one part of a block's body, is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Setup,
    Marker,
    Step,
    Echo,
    Shell,
    Command,
    Sleep,
    Loop,
    Http,
    Json,
    Yaml,
    File,
    Table,
    DockerBuild,
    DockerPush,
    Tests,
    Frontend,
    Stack,
    Fields,
    AppLog,
    Git,
    Input,
    K8s,
    Group,
    Plain,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        serde_json::from_value(Value::String(s.into())).ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageKind {
    Root,
    Stage,
    Branch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageStatus {
    Success,
    Failed,
    Unstable,
    Aborted,
    Skipped,
    Running,
    Waiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockStatus {
    Ok,
    Failed,
    Warning,
    Running,
    Waiting,
}

/// A stage or parallel branch; stage 0 is the whole log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    pub depth: u32,
    pub name: String,
    pub kind: StageKind,
    pub status: StageStatus,
    pub lines: Range,
    /// Byte range in the cached text.
    pub bytes: [u64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<i64>,
    /// Its own top-level blocks.
    pub blocks: u32,
    pub errors: u32,
    pub warnings: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_error: Option<u32>,
}

/// One step's output (or a run of light steps), with its summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub id: u32,
    pub stage: u32,
    pub kind: Kind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub status: BlockStatus,
    pub lines: Range,
    pub bytes: [u64; 2],
    pub errors: u32,
    pub warnings: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, Value>,
    /// The loop block this one was folded into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oversize: bool,
}

/// Where a line sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pos {
    pub line: u32,
    pub stage: u32,
    pub block: u32,
}

/// The parser's result: what `GET …/log/outline` serves (plus the blocks,
/// served by stage) and what the disk cache keeps for a finished build.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Outline {
    /// Complete lines parsed (plus the last line once finished).
    pub lines: u32,
    /// Bytes of the cached text those lines span.
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    pub errors: u32,
    pub warnings: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_error: Option<Pos>,
    pub stages: Vec<Stage>,
    pub blocks: Vec<Block>,
    /// Byte offset of line `k * CHECKPOINT` (a sparse line index).
    pub checkpoints: Vec<u64>,
    /// `finish` ran: the text ended and every stage is closed.
    pub finished: bool,
}

/// Lines between two entries of [`Outline::checkpoints`].
pub const CHECKPOINT: u32 = 1024;

impl Outline {
    /// The leaf block (never a loop) that holds `line`. Leaf blocks are in
    /// line order and cover every line; loop blocks (appended when their
    /// stage closes) are skipped by the search.
    pub fn leaf_at(&self, line: u32) -> Option<&Block> {
        let (mut lo, mut hi) = (0, self.blocks.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let mut m = mid;
            while m > lo && self.blocks[m].kind == Kind::Loop {
                m -= 1;
            }
            let b = &self.blocks[m];
            if b.kind == Kind::Loop || line >= b.lines[1] {
                lo = mid + 1;
            } else if line < b.lines[0] {
                hi = m;
            } else {
                return Some(b);
            }
        }
        None
    }

    /// The top-level block (a loop for a folded member) holding `line`.
    pub fn pos(&self, line: u32) -> Option<Pos> {
        let leaf = self.leaf_at(line)?;
        let block = leaf.parent.unwrap_or(leaf.id);
        Some(Pos {
            line,
            stage: leaf.stage,
            block,
        })
    }

    /// The top-level blocks of `stage` in line order.
    pub fn stage_blocks(&self, stage: u32) -> Vec<&Block> {
        let mut v: Vec<&Block> = self
            .blocks
            .iter()
            .filter(|b| b.stage == stage && b.parent.is_none())
            .collect();
        v.sort_by_key(|b| b.lines[0]);
        v
    }
}
