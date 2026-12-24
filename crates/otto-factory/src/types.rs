//! The Factory wire types (docs/contracts/api.md § Factory; the UI mirrors
//! them in `ui/src/lib/api/types/factory.ts`). Every enum is snake_case.

use chrono::{DateTime, Utc};
use otto_core::Id;
use otto_core::agent_runtime::PromptImage;
use otto_flows::types::{FlowPresetConfig, FlowRoleAssignment};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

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
    Permission = "permission",
    Wait = "wait",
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

// `restart`: Otto restarted and could not carry it on by itself. `limit`: a
// provider limit or a budget. `problem`: the run parked itself.
words!(PausedBy {
    Restart = "restart",
    Limit = "limit",
    Person = "person",
    Problem = "problem",
});

impl PausedBy {
    /// It waits for its person like an item that needs them.
    pub fn asks(self) -> bool {
        matches!(self, Self::Restart | Self::Limit)
    }
}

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

    /// An item with a run in this state takes one of the workspace's slots
    /// (the store's `HOLDS_SLOT` counts the same ones).
    pub fn holds_slot(self) -> bool {
        !self.finished() && self != Self::Paused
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
    /// The flow it runs, or would run now.
    pub flow_name: Option<String>,
    /// Its place in the start queue (from 1); null when it does not wait to
    /// start by itself.
    pub position: Option<u32>,
    pub queue_reason: Option<String>,
    /// Queued but not in the start queue: a person starts or queues it.
    pub held: bool,
    /// Why it is paused; null when it is not.
    pub paused_by: Option<PausedBy>,
    /// `resume` or `retry` goes on where it stopped.
    pub can_continue: bool,
    /// `start_over` starts it again from its request.
    pub can_start_over: bool,
}

/// `Some(None)` for an explicit `null`, `None` for a missing field.
fn given<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// What an item sets over its flow. A create ignores `null`; in a patch it
/// clears the field.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SetupReq {
    #[serde(deserialize_with = "given")]
    pub flow_id: Option<Option<Id>>,
    /// A partial flow configuration, merged last.
    #[serde(deserialize_with = "given")]
    pub config: Option<Option<Value>>,
    #[serde(deserialize_with = "given")]
    pub skills: Option<Option<Vec<String>>>,
    #[serde(deserialize_with = "given")]
    pub links: Option<Option<Vec<String>>>,
    #[serde(deserialize_with = "given")]
    pub instructions: Option<Option<String>>,
    #[serde(deserialize_with = "given")]
    pub attachments: Option<Option<Vec<PromptImage>>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateFactoryItemReq {
    /// May be empty in a preview.
    #[serde(default)]
    pub request: String,
    pub title: Option<String>,
    pub kind: Option<FactoryKind>,
    /// This or `path`.
    pub repo_id: Option<Id>,
    /// A folder on this Mac (absolute or `~`): a person's pick only.
    pub path: Option<String>,
    #[serde(flatten)]
    pub setup: SetupReq,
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
    /// This and the set-up: only while the item is queued.
    pub depth: Option<FactoryDepth>,
    #[serde(flatten)]
    pub setup: SetupReq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlVerb {
    /// Put a held item at the end of the start queue.
    Queue,
    /// Put it at the front, held or not.
    RunNext,
    /// Take it out of the start queue.
    Hold,
    Pause,
    Resume,
    Stop,
    Retry,
    /// Run a stopped or failed item again from its request.
    StartOver,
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
    /// The repository's folder in a run over several (required there).
    #[serde(default)]
    pub repo: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddRepositoryReq {
    pub repo_id: Option<Id>,
    /// Any folder on this Mac in a Git repository the person may pick.
    pub path: Option<String>,
    /// What to do there; the lead reads it.
    #[serde(default)]
    pub note: String,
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
    /// 1 = the first try, 0 = not started.
    pub attempt: u32,
    pub retry_reason: Option<String>,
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
    /// Times an agent built it (1 = the first try, 0 = not started).
    pub attempt: u32,
    /// The most `attempt` can reach; null once the task is over.
    pub max_attempts: Option<u32>,
    /// Why it was built again the last time.
    pub retry_reason: Option<String>,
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
    /// Why `files` is empty although the run may have changed some.
    #[serde(default)]
    pub missing: Option<String>,
    /// Every repository of the run, also one with no finished change yet.
    #[serde(default)]
    pub repos: Vec<FactoryRepoChanges>,
    /// What the tasks being built now have changed in their own worktrees. It
    /// is not on the branch, nor counted above.
    #[serde(default)]
    pub working: Vec<FactoryTaskChanges>,
}

/// One repository of a run and its finished changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryRepoChanges {
    /// Its folder, which its paths start with; empty for the only one.
    pub repo: String,
    pub name: String,
    pub files: usize,
    pub additions: u64,
    pub deletions: u64,
}

/// The unfinished changes of one task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryTaskChanges {
    pub task_id: Id,
    pub title: String,
    /// The folder of the repository it works in, as in `repos`.
    pub repo: String,
    pub files: Vec<FactoryFileChange>,
    /// Changed files beyond the ones listed.
    pub more: usize,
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
    /// An agent judged it by reading: no command ran.
    pub judged: bool,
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
    pub pull_request: PullRequestReady,
    /// One entry per repository a finished run changed.
    pub pr_repos: Vec<FactoryPrRepo>,
    pub estimate: Option<Estimate>,
    pub stage_info: Vec<FactoryStageInfo>,
    pub gates: Vec<FactoryGate>,
    pub criteria: Vec<FactoryCriterion>,
    pub questions: Vec<FactoryQuestion>,
    /// What its run waits for now, and what was decided about it before.
    pub waits: Vec<otto_flows::types::FlowWait>,
    /// How long its run should work, from its plan; it stops nothing.
    pub expected_secs: Option<u64>,
    /// What its agents used, per step and role.
    pub spent: Vec<otto_flows::types::FlowSpend>,
    pub plan: FactoryPlan,
    pub changes: FactoryChanges,
    pub checks: Vec<FactoryCheck>,
    pub attempts: Vec<FactoryAttempt>,
    pub findings: Vec<FactoryFinding>,
    pub agents: Vec<FactoryAgent>,
    pub log: Vec<FactoryLogEntry>,
    pub result: Option<FactoryResult>,
    pub flow: Option<FlowRef>,
    /// The settings in effect: the run's once started, else what would run
    /// now; null when they do not resolve (its flow was deleted, …).
    pub config: Option<FlowPresetConfig>,
    /// The settings this item set itself.
    pub config_changes: Vec<String>,
    pub skills: Vec<String>,
    pub links: Vec<String>,
    pub instructions: String,
    /// The folder of an item that works outside Git.
    pub folder: Option<String>,
    pub attachments: Vec<AttachmentInfo>,
    /// Who named `base_branch`; null = it is what was checked out.
    pub base_from: Option<crate::store::BaseFrom>,
    /// The folder to open the item's work in: the run's own copy with all its
    /// repositories while it is there, else the checkout. Null = none is there.
    #[serde(default)]
    pub work_folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowRef {
    pub id: Id,
    pub name: String,
    pub icon: String,
    pub builtin: bool,
    /// Deleted since.
    #[serde(default)]
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub name: Option<String>,
    pub mime: String,
    pub bytes: u64,
}

words!(RepoSource {
    Workspace = "workspace",
    OtherWorkspace = "other_workspace",
    Disk = "disk",
});

/// A repository the picker offers. `id` only when it is registered in this
/// workspace: any other is picked by its `path`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FactoryRepo {
    pub id: Option<Id>,
    pub name: String,
    pub path: String,
    pub source: RepoSource,
    pub workspace_name: Option<String>,
    pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FactoryRepos {
    pub repos: Vec<FactoryRepo>,
    /// A search of the disk still runs: ask again for the rest.
    pub scanning: bool,
    /// Not everything: more match than `limit`, or the search was cut short.
    pub truncated: bool,
    /// The folders searched.
    pub roots: Vec<String>,
    /// Folders macOS guards, searched only when the settings name them.
    pub not_searched: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PreviewStep {
    pub key: String,
    pub title: String,
    pub kind: otto_flows::types::StepKind,
    pub roles: Vec<String>,
}

words!(ValueSource {
    Item = "item",
    Flow = "flow",
    Workspace = "workspace",
    Default = "default",
});

#[derive(Debug, Clone, Serialize)]
pub struct TeamRow {
    pub role: String,
    pub label: String,
    pub provider: String,
    pub provider_name: String,
    pub model: Option<String>,
    pub model_label: Option<String>,
    pub effort: Option<String>,
    pub source: ValueSource,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PreviewLimits {
    pub parallel_agents: usize,
    pub effective_parallel_agents: usize,
    pub worktrees: usize,
    pub review_fix_iterations: u32,
    pub verify_fix_rounds: u32,
    pub run_budget_secs: Option<u64>,
    pub run_budget_tokens: Option<u64>,
    /// How long it is expected to work, without a time budget.
    pub expected_secs: Option<u64>,
    pub max_total_tokens: Option<u64>,
    /// Why fewer agents work at once than the settings ask for.
    pub reasons: Vec<String>,
}

words!(Starts {
    Now = "now",
    Queued = "queued",
});

#[derive(Debug, Clone, Serialize)]
pub struct FactoryPreview {
    pub flow: FlowRef,
    pub config: FlowPresetConfig,
    pub steps: Vec<PreviewStep>,
    pub team: Vec<TeamRow>,
    pub limits: PreviewLimits,
    pub starts: Starts,
    pub queue_reason: Option<String>,
    /// Items that hold a slot now, and the slots there are.
    pub running: u32,
    pub max_running: u32,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowByKind {
    pub feature: Option<Id>,
    pub bug: Option<Id>,
    pub performance: Option<Id>,
    pub chore: Option<Id>,
}

/// A workspace's Factory settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FactorySettings {
    /// null = Otto's flow for the kind.
    pub flow_by_kind: FlowByKind,
    pub depth: FactoryDepth,
    pub autonomy: FactoryAutonomy,
    /// null = the repository's current branch.
    pub base_branch: Option<String>,
    /// Default models per role; null = the flow's own.
    pub roles: std::collections::BTreeMap<String, Option<FlowRoleAssignment>>,
    pub max_running_items: u32,
    pub max_parallel_agents: Option<usize>,
    pub run_budget_secs: Option<u64>,
    pub run_budget_tokens: Option<u64>,
    /// Items in the start queue start as soon as a slot is free.
    pub auto_start: bool,
    /// Extra folders the repository picker searches.
    pub scan_roots: Vec<String>,
}

impl Default for FactorySettings {
    fn default() -> Self {
        Self {
            flow_by_kind: FlowByKind::default(),
            depth: FactoryDepth::Standard,
            autonomy: FactoryAutonomy::AskBeforeShip,
            base_branch: None,
            roles: std::collections::BTreeMap::new(),
            max_running_items: 3,
            max_parallel_agents: None,
            run_budget_secs: None,
            run_budget_tokens: None,
            auto_start: true,
            scan_roots: Vec::new(),
        }
    }
}

/// What is in force right now; null when it is not known.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FactoryLimits {
    pub running_items: Option<u64>,
    pub max_running_items: Option<u64>,
    pub queued_items: Option<u64>,
    pub open_agents: Option<u64>,
    pub max_linked_open: Option<u64>,
    pub heavy_slots: Option<u64>,
    pub free_disk_gb: Option<f64>,
    pub min_free_disk_gb: Option<f64>,
    pub ram_percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FactorySettingsView {
    pub settings: FactorySettings,
    pub defaults: FactorySettings,
    pub limits: FactoryLimits,
    pub flow_roles: Vec<FlowRoleView>,
}

/// What a role runs with when the workspace names nothing for it.
#[derive(Debug, Clone, Serialize)]
pub struct FlowRoleView {
    pub role: String,
    pub label: String,
    /// The flows of the four kinds do not agree.
    pub varies: bool,
    pub flows: Vec<RoleInFlow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoleInFlow {
    pub flow_id: Id,
    pub flow_name: String,
    pub kinds: Vec<FactoryKind>,
    pub provider: String,
    pub provider_name: String,
    pub model: Option<String>,
    pub model_label: Option<String>,
    pub effort: Option<String>,
}

/// Whether a pull request can be opened now and, when not, why.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PullRequestReady {
    pub can_open: bool,
    pub reason: Option<String>,
}

/// A repository the item's run changed, and its pull request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactoryPrRepo {
    /// Its folder in the run; empty when the run worked inside it.
    pub repo: String,
    pub name: String,
    pub can_open: bool,
    pub reason: Option<String>,
    pub pr: Option<FactoryPrRef>,
}

/// A flow run no Factory item stands for.
#[derive(Debug, Clone, Serialize)]
pub struct EarlierRun {
    pub run_id: Id,
    pub title: String,
    pub flow_name: String,
    pub status: otto_flows::types::RunStatus,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub root_session_id: Option<Id>,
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
