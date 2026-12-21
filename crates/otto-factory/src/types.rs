//! The Factory wire types (docs/contracts/api.md § Factory; the UI mirrors
//! them in `ui/src/lib/api/types/factory.ts`). Every enum is snake_case.

use chrono::{DateTime, Utc};
use otto_core::Id;
use serde::{Deserialize, Serialize};

macro_rules! words {
    ($name:ident { $($variant:ident = $wire:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $wire)] $variant),+ }

        impl $name {
            /// The wire spelling (also the stored one).
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $wire),+ }
            }
            pub fn parse(s: &str) -> Option<Self> {
                [$(Self::$variant),+].into_iter().find(|v| v.as_str() == s)
            }
        }
    };
}

words!(FactoryStage {
    Spec = "spec",
    Plan = "plan",
    Build = "build",
    Verify = "verify",
    Review = "review",
    Ship = "ship",
    Deploy = "deploy",
});
words!(FactoryState {
    Queued = "queued",
    Running = "running",
    NeedsYou = "needs_you",
    Waiting = "waiting",
    Failing = "failing",
    Paused = "paused",
    Done = "done",
    Stopped = "stopped",
    Failed = "failed",
});
words!(FactoryKind {
    Feature = "feature",
    Bug = "bug",
    Performance = "performance",
    Chore = "chore",
});
words!(FactoryDepth {
    Quick = "quick",
    Standard = "standard",
    Deep = "deep",
});
words!(FactoryAutonomy {
    AskEveryGate = "ask_every_gate",
    AskBeforeShip = "ask_before_ship",
    HandsOff = "hands_off",
});
words!(StageStatus {
    Pending = "pending",
    Running = "running",
    NeedsYou = "needs_you",
    Failing = "failing",
    Done = "done",
    Skipped = "skipped",
});
words!(GateKind {
    Question = "question",
    ApprovePlan = "approve_plan",
    Finding = "finding",
    CheckDecision = "check_decision",
    OpenPr = "open_pr",
    Resume = "resume",
    Conflict = "conflict",
    Limit = "limit",
});
words!(GateStatus {
    Open = "open",
    Resolved = "resolved",
    Expired = "expired",
});

impl FactoryStage {
    /// The track every item shows in slice 1 (no `deploy`).
    pub const TRACK: [Self; 6] = [
        Self::Spec,
        Self::Plan,
        Self::Build,
        Self::Verify,
        Self::Review,
        Self::Ship,
    ];
}

impl FactoryState {
    /// Finished: the item takes no more work and may be archived.
    pub fn finished(self) -> bool {
        matches!(self, Self::Done | Self::Stopped | Self::Failed)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FactoryCost {
    pub usd: Option<f64>,
    pub estimated: bool,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub as_of: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactorySource {
    pub kind: String,
    #[serde(default, rename = "ref")]
    pub reference: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

impl Default for FactorySource {
    fn default() -> Self {
        Self {
            kind: "manual".into(),
            reference: None,
            url: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryPrRef {
    pub number: u64,
    pub url: String,
    pub state: String,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageCell {
    pub stage: FactoryStage,
    pub status: StageStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryItemSummary {
    pub id: Id,
    pub key: String,
    pub workspace_id: Id,
    pub title: String,
    pub kind: FactoryKind,
    pub source: FactorySource,
    pub repo_id: Option<Id>,
    pub repo_name: Option<String>,
    pub stage: FactoryStage,
    pub state: FactoryState,
    pub now: String,
    pub waiting_on: Option<String>,
    pub open_gates: u32,
    pub stages: Vec<StageCell>,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub elapsed_secs: u64,
    pub active_secs: u64,
    pub cost: FactoryCost,
    pub pr: Option<FactoryPrRef>,
    pub rev: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateFactoryItemReq {
    pub request: String,
    pub title: Option<String>,
    pub kind: Option<FactoryKind>,
    pub repo_id: Id,
    pub base_branch: Option<String>,
    pub depth: Option<FactoryDepth>,
    pub autonomy: Option<FactoryAutonomy>,
    pub source: Option<FactorySource>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub start: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PatchFactoryItemReq {
    pub title: Option<String>,
    pub kind: Option<FactoryKind>,
    pub autonomy: Option<FactoryAutonomy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlVerb {
    Pause,
    Resume,
    Stop,
    Retry,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ControlReq {
    pub action: ControlVerb,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResolveGateReq {
    pub action: String,
    pub answer: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DirectionsReq {
    pub message: String,
    #[serde(default)]
    pub rethink: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreatePrReq {
    pub title: String,
    pub body: String,
    pub draft: bool,
    pub head_guard: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    pub mins_low: u32,
    pub mins_high: u32,
    pub usd_low: Option<f64>,
    pub usd_high: Option<f64>,
    pub basis: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryStageInfo {
    pub stage: FactoryStage,
    pub status: StageStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub active_secs: u64,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateRef {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateAction {
    pub id: String,
    pub label: String,
    pub style: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_answer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryGate {
    pub id: Id,
    pub stage: FactoryStage,
    pub kind: GateKind,
    pub title: String,
    pub body: String,
    #[serde(rename = "ref")]
    pub reference: Option<GateRef>,
    pub actions: Vec<GateAction>,
    pub status: GateStatus,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolved_by: Option<String>,
    pub resolution: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryCriterion {
    pub id: String,
    pub text: String,
    pub status: String,
    pub check_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryQuestion {
    pub id: Id,
    pub text: String,
    pub why: Option<String>,
    pub blocking: bool,
    pub status: String,
    pub answer: Option<String>,
    pub answered_by: Option<String>,
    pub answered_by_name: Option<String>,
    pub asked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryTask {
    pub id: Id,
    pub title: String,
    pub files: Vec<String>,
    pub owner: String,
    pub provider: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FactoryPlan {
    pub approach: Option<String>,
    pub risks: Vec<String>,
    pub tasks: Vec<FactoryTask>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryFileChange {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
    pub status: String,
    pub task_id: Option<Id>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FactoryChanges {
    pub base: Option<String>,
    pub files: Vec<FactoryFileChange>,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryCheck {
    pub id: Id,
    pub title: String,
    pub criterion_id: Option<String>,
    pub task_ids: Vec<Id>,
    pub kind: String,
    pub command: Option<String>,
    pub status: String,
    pub run_by: Option<String>,
    pub exit_code: Option<i32>,
    pub duration_secs: Option<u64>,
    pub output_tail: Option<String>,
    pub preexisting: bool,
    pub blocked_reason: Option<String>,
    pub at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryAttempt {
    pub n: u32,
    pub at: DateTime<Utc>,
    pub summary: String,
    pub failing_check_ids: Vec<Id>,
    pub metric: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Excerpt {
    pub start_line: u32,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryFinding {
    pub id: Id,
    pub severity: String,
    pub title: String,
    pub claim: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub excerpt: Option<Excerpt>,
    pub status: String,
    pub status_note: Option<String>,
    pub reviewer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryAgent {
    pub id: Id,
    pub role: String,
    pub provider: String,
    pub model: Option<String>,
    pub task_id: Option<Id>,
    pub task_title: Option<String>,
    pub status: String,
    pub activity: Option<String>,
    pub last_message: Option<String>,
    pub quiet_secs: u64,
    pub active_secs: u64,
    pub budget_secs: Option<u64>,
    pub session_id: Option<Id>,
    pub stage: FactoryStage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryLogEntry {
    pub at: DateTime<Utc>,
    pub by: String,
    pub by_name: Option<String>,
    pub text: String,
    pub stage: Option<FactoryStage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryResult {
    pub outcome: String,
    pub summary: String,
    pub criteria_met: u32,
    pub criteria_total: u32,
    pub checks_passed: u32,
    pub checks_total: u32,
    pub findings_fixed: u32,
    pub findings_accepted: u32,
    pub findings_open: u32,
    pub known_issues: Vec<String>,
    pub not_done: Vec<String>,
    pub how_to_try: Option<String>,
    pub finished_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryItemDetail {
    #[serde(flatten)]
    pub summary: FactoryItemSummary,
    pub request: String,
    pub depth: FactoryDepth,
    pub autonomy: FactoryAutonomy,
    pub base_branch: Option<String>,
    pub branch: Option<String>,
    pub flow_run_id: Option<Id>,
    pub thread_session_id: Option<Id>,
    pub error: Option<String>,
    pub estimate: Option<Estimate>,
    pub stage_info: Vec<FactoryStageInfo>,
    pub gates: Vec<FactoryGate>,
    pub criteria: Vec<FactoryCriterion>,
    pub questions: Vec<FactoryQuestion>,
    pub plan: FactoryPlan,
    pub changes: FactoryChanges,
    pub checks: Vec<FactoryCheck>,
    pub attempts: Vec<FactoryAttempt>,
    pub findings: Vec<FactoryFinding>,
    pub agents: Vec<FactoryAgent>,
    pub log: Vec<FactoryLogEntry>,
    pub result: Option<FactoryResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryPrPreview {
    pub repository: String,
    pub base: String,
    pub head: String,
    pub head_guard: String,
    pub title: String,
    pub body: String,
    pub files: Vec<FactoryFileChange>,
    pub blocked_files: Vec<String>,
    pub can_open: bool,
    pub reason: Option<String>,
    pub visibility: String,
}
