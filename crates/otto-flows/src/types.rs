use chrono::{DateTime, Utc};
use otto_core::{Id, new_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;

macro_rules! words {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }
    };
}

words!(PresetCategory {
    Feature,
    Performance,
    Review,
    Testing,
    Debugging,
    Refactor,
    Security,
    Docs,
    Release,
    Custom
});
words!(StepKind {
    Plan,
    PlanReview,
    Scan,
    TaskList,
    Implement,
    TaskReview,
    Summary,
    FullReview,
    VerifyFindings,
    FixLoop,
    FinalSummary,
    VerifyGate
});
words!(SessionMode { New, Reuse });
words!(RunStatus {
    Queued,
    Running,
    WaitingInput,
    Paused,
    Completed,
    Failed,
    Cancelled
});
words!(StepStatus {
    Pending,
    Running,
    WaitingInput,
    Completed,
    Skipped,
    Failed
});
words!(TaskStatus {
    Pending,
    InProgress,
    NeedsInput,
    ReadyForReview,
    InReview,
    NeedsFixes,
    Done,
    Skipped
});
words!(QuestionStatus {
    Open,
    AnsweredUser,
    AnsweredAi,
    Dismissed
});
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocker,
    Major,
    #[default]
    Minor,
    Note,
}

impl<'de> Deserialize<'de> for Severity {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = Option::<String>::deserialize(d)?.unwrap_or_default();
        let s = raw.trim();
        if s.is_empty()
            || s.eq_ignore_ascii_case("minor")
            || s.eq_ignore_ascii_case("medium")
            || s.eq_ignore_ascii_case("moderate")
            || s.eq_ignore_ascii_case("warning")
            || s.eq_ignore_ascii_case("warn")
            || s.eq_ignore_ascii_case("p2")
        {
            Ok(Self::Minor)
        } else if s.eq_ignore_ascii_case("blocker")
            || s.eq_ignore_ascii_case("critical")
            || s.eq_ignore_ascii_case("p0")
            || s.eq_ignore_ascii_case("fatal")
            || s.eq_ignore_ascii_case("showstopper")
            || s.eq_ignore_ascii_case("severe")
            || s.eq_ignore_ascii_case("sev0")
            || s.eq_ignore_ascii_case("sev1")
        {
            Ok(Self::Blocker)
        } else if s.eq_ignore_ascii_case("major")
            || s.eq_ignore_ascii_case("high")
            || s.eq_ignore_ascii_case("error")
            || s.eq_ignore_ascii_case("p1")
            || s.eq_ignore_ascii_case("important")
            || s.eq_ignore_ascii_case("sev2")
        {
            Ok(Self::Major)
        } else if s.eq_ignore_ascii_case("note")
            || s.eq_ignore_ascii_case("low")
            || s.eq_ignore_ascii_case("info")
            || s.eq_ignore_ascii_case("informational")
            || s.eq_ignore_ascii_case("nit")
            || s.eq_ignore_ascii_case("suggestion")
            || s.eq_ignore_ascii_case("p3")
            || s.eq_ignore_ascii_case("p4")
            || s.eq_ignore_ascii_case("trivial")
            || s.eq_ignore_ascii_case("style")
        {
            Ok(Self::Note)
        } else {
            // An unfamiliar label must not discard the whole agent report.
            Ok(Self::Minor)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Unverified,
    Verified,
    Refuted,
    Deduped,
    Assigned,
    Fixed,
    Reverified,
}

impl<'de> Deserialize<'de> for FindingStatus {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        match raw
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '-'], "_")
            .as_str()
        {
            "unverified" => Ok(Self::Unverified),
            "verified" | "confirmed" | "valid" | "true_positive" | "real" | "accepted"
            | "still_present" | "unresolved" | "not_fixed" | "open" => Ok(Self::Verified),
            "refuted" | "false_positive" | "invalid" | "rejected" | "not_a_bug"
            | "not_an_issue" | "wont_fix" => Ok(Self::Refuted),
            "deduped" | "duplicate" | "dup" => Ok(Self::Deduped),
            "assigned" => Ok(Self::Assigned),
            "fixed" => Ok(Self::Fixed),
            "reverified" | "resolved" | "fix_verified" | "closed" => Ok(Self::Reverified),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &[
                    "unverified",
                    "verified",
                    "refuted",
                    "deduped",
                    "assigned",
                    "fixed",
                    "reverified",
                ],
            )),
        }
    }
}
words!(AgentRole {
    Conductor,
    Planner,
    PlanReviewer,
    Scanner,
    Implementer,
    TaskReviewer,
    LensReviewer,
    Skeptic,
    Fixer,
    Summarizer
});
words!(AgentStatus {
    Queued,
    Running,
    WaitingLock,
    WaitingInput,
    Stalled,
    Done,
    Failed,
    Cancelled
});
words!(CheckKind {
    Command,
    Api,
    Ui,
    Metric,
    Inspect,
    Human
});
words!(CheckPriority { High, Medium, Low });
// The verification ladder's rung a check stands on, strongest first.
words!(CheckMethod {
    Shape,
    Static,
    Test,
    Formal,
    Runtime,
    Loop,
    Judgment
});

fn judgment() -> CheckMethod {
    CheckMethod::Judgment
}

impl CheckMethod {
    /// The rung a check of `kind` stands on when none was given.
    pub fn for_kind(kind: CheckKind) -> Self {
        match kind {
            CheckKind::Inspect | CheckKind::Human => Self::Judgment,
            _ => Self::Test,
        }
    }
}
words!(CheckStatus {
    Pending,
    Passed,
    Failed,
    NeedsDecision,
    Skipped,
    NotRelevant
});
words!(MetricDirection { Lower, Higher });
words!(EvidenceKind {
    Command,
    Http,
    Image,
    Metric,
    Note
});
words!(CheckEffort {
    Small,
    Medium,
    Large
});
words!(CheckDecisionKind {
    Fix,
    Skip,
    NotRelevant,
    Passed,
    Fails
});
words!(ControlAction {
    Pause,
    Resume,
    Cancel,
    SkipStep
});

impl RunStatus {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FlowRoleAssignment {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Selected provider account for this role (consulted exclusively for
    /// usage-limit reset recovery when an error omits the reset timestamp).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowRoles {
    pub planner: FlowRoleAssignment,
    pub plan_reviewer: FlowRoleAssignment,
    pub implementer: FlowRoleAssignment,
    pub task_reviewer: FlowRoleAssignment,
    pub lens_reviewer: FlowRoleAssignment,
    pub skeptic: FlowRoleAssignment,
    pub fixer: FlowRoleAssignment,
    pub summarizer: FlowRoleAssignment,
    /// Runs as `AgentRole::Skeptic`; empty falls back to `skeptic`.
    pub verifier: FlowRoleAssignment,
}

impl FlowRoles {
    pub(crate) fn get(&self, role: AgentRole) -> &FlowRoleAssignment {
        match role {
            AgentRole::Conductor | AgentRole::Planner | AgentRole::Scanner => &self.planner,
            AgentRole::PlanReviewer => &self.plan_reviewer,
            AgentRole::Implementer => &self.implementer,
            AgentRole::TaskReviewer => &self.task_reviewer,
            AgentRole::LensReviewer => &self.lens_reviewer,
            AgentRole::Skeptic => &self.skeptic,
            AgentRole::Fixer => &self.fixer,
            AgentRole::Summarizer => &self.summarizer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowStepSpec {
    pub key: String,
    pub title: String,
    pub kind: StepKind,
    pub enabled: bool,
    pub skippable: bool,
    pub delegate_to_ai: bool,
    pub multi_model: bool,
    pub budget_secs: u64,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowPresetConfig {
    pub steps: Vec<FlowStepSpec>,
    pub roles: FlowRoles,
    pub extra_planners: Vec<FlowRoleAssignment>,
    pub review_lenses: Vec<String>,
    pub max_parallel_agents: usize,
    pub max_worktrees: usize,
    pub session_mode: SessionMode,
    pub review_fix_iterations: u32,
    pub delegate_questions_to_ai: bool,
    pub require_build_gate_before_review: bool,
    pub delta_only_rereviews: bool,
    pub shared_context_digest: bool,
    pub enforce_skill_evals: bool,
    pub use_heavy_lock: bool,
    pub default_step_budget_secs: u64,
    pub max_total_tokens: Option<u64>,
    pub min_free_disk_gb: f64,
    pub max_ram_percent: f64,
    pub read_only: bool,
    pub capture_before_after: bool,
    pub discovery_passes: u32,
    pub finding_target: usize,
    pub speedup_target: Option<f64>,
    pub skills: Vec<String>,
    pub instructions: String,
    pub verify_fix_rounds: u32,
    pub pause_after_planning: bool,
    pub explore_on_miss: bool,
    pub keep_only_measured_wins: bool,
    pub min_gain_pct: f64,
    pub explore_rounds: u32,
    /// Standing checks every run of the preset starts with (source `preset`).
    pub checks: Vec<PresetCheck>,
    /// A Security Review's set-up (the `security-audit` preset); `None` is
    /// the static source review.
    pub security: Option<crate::security::SecurityRunConfig>,
}

/// A preset's standing check: the fields a person adds to a run by hand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetCheck {
    pub title: String,
    #[serde(default)]
    pub detail: String,
    pub kind: CheckKind,
    pub priority: CheckPriority,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub expect: String,
    #[serde(default)]
    pub metric: Option<CheckMetric>,
    /// An `api` check's requests; with them it needs no command.
    #[serde(default)]
    pub requests: Vec<CheckRequest>,
    /// Defaults from `kind`.
    #[serde(default)]
    pub method: Option<CheckMethod>,
    /// Independent behavioral check withheld from builders and executed on the
    /// final integrated revision.
    #[serde(default)]
    pub held_out: bool,
}

impl PresetCheck {
    /// The check as a pending row of run `run_id`.
    pub(crate) fn row(&self, run_id: &str, seq: usize, rounds_allowed: u32) -> ThreadFlowCheck {
        let now = Utc::now();
        ThreadFlowCheck {
            id: new_id(),
            run_id: run_id.into(),
            seq,
            title: self.title.trim().to_string(),
            detail: self.detail.clone(),
            kind: self.kind,
            priority: self.priority,
            command: self.command.clone().filter(|c| !c.trim().is_empty()),
            how: self.how.clone(),
            expect: self.expect.clone(),
            metric: self.metric.clone(),
            requests: self.requests.clone(),
            method: self.method.unwrap_or(CheckMethod::for_kind(self.kind)),
            held_out: self.held_out,
            source: "preset".into(),
            task_ids: Vec::new(),
            status: CheckStatus::Pending,
            attempts: 0,
            rounds_allowed,
            preexisting: false,
            evidence: Vec::new(),
            triage: None,
            decision: None,
            created_at: now,
            updated_at: now,
        }
    }
}

impl Default for FlowPresetConfig {
    fn default() -> Self {
        Self {
            steps: Vec::new(),
            roles: FlowRoles::default(),
            extra_planners: Vec::new(),
            review_lenses: [
                "correctness",
                "security",
                "performance",
                "architecture",
                "tests",
                "usability",
            ]
            .map(str::to_string)
            .to_vec(),
            max_parallel_agents: 3,
            max_worktrees: 3,
            session_mode: SessionMode::New,
            review_fix_iterations: 2,
            delegate_questions_to_ai: false,
            require_build_gate_before_review: true,
            delta_only_rereviews: true,
            shared_context_digest: true,
            enforce_skill_evals: true,
            use_heavy_lock: true,
            // 0 = unlimited: never kill an actively working step on wall-clock time.
            default_step_budget_secs: 0,
            max_total_tokens: None,
            min_free_disk_gb: 20.0,
            max_ram_percent: 92.0,
            read_only: false,
            capture_before_after: false,
            discovery_passes: 1,
            finding_target: 0,
            speedup_target: None,
            skills: Vec::new(),
            instructions: String::new(),
            verify_fix_rounds: 3,
            pause_after_planning: false,
            explore_on_miss: false,
            keep_only_measured_wins: false,
            min_gain_pct: 5.0,
            explore_rounds: 4,
            checks: Vec::new(),
            security: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowPreset {
    pub id: Id,
    pub workspace_id: Option<Id>,
    pub name: String,
    pub description: String,
    pub category: PresetCategory,
    pub icon: String,
    pub shortcut: Option<String>,
    pub builtin: bool,
    pub config: FlowPresetConfig,
    #[serde(skip_serializing)]
    pub(crate) created_by: Option<Id>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowRunMetrics {
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub tokens_cached: u64,
    pub tokens_saved_estimate: u64,
    pub budget_utilization_pct: f64,
    pub active_secs: u64,
    pub lock_wait_secs: u64,
    pub heavy_lock_holder: Option<Id>,
    pub heavy_lock_queue_depth: usize,
    pub resources: Option<ResourceSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceSnapshot {
    pub free_disk_gb: f64,
    pub cpu_load_pct: f32,
    pub ram_used_pct: f64,
    pub warning: Option<String>,
    pub sampled_at: DateTime<Utc>,
}

fn null_or_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// A line as an integer, a numeric string, `"L12"` or a range like `"12-15"`.
fn lenient_line<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| {
                        f.is_finite() && *f >= 0.0 && f.fract() == 0.0 && *f <= f64::from(u32::MAX)
                    })
                    .map(|f| f as u64)
            })
            .and_then(|n| u32::try_from(n).ok()),
        Some(Value::String(s)) => s
            .trim()
            .trim_start_matches(['L', 'l'])
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|n| n.parse().ok()),
        _ => None,
    })
}

/// A string list that also accepts a single string or scalar items.
pub(crate) fn lenient_strings<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<String>, D::Error> {
    let text = |v: Value| match v {
        Value::String(s) => Some(s),
        Value::Null => None,
        other => Some(other.to_string()),
    };
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::Array(items)) => items.into_iter().filter_map(text).collect(),
        Some(value) => text(value).into_iter().collect(),
        None => Vec::new(),
    })
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComparisonMetric {
    #[serde(deserialize_with = "null_or_default")]
    pub metric: String,
    #[serde(deserialize_with = "null_or_default")]
    pub baseline: MetricValue,
    #[serde(deserialize_with = "null_or_default")]
    pub after: MetricValue,
    #[serde(deserialize_with = "null_or_default")]
    pub delta: MetricValue,
    #[serde(deserialize_with = "null_or_default")]
    pub improved: bool,
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MetricValue {
    Number(f64),
    Text(String),
}

impl Default for MetricValue {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillCheckResult {
    pub skill: String,
    pub kind: Option<String>,
    pub passed: Option<bool>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowDirection {
    pub id: Id,
    pub by: Id,
    pub at: DateTime<Utc>,
    pub message: String,
    pub rethink: bool,
    pub plan: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DirectFlowReq {
    pub message: String,
    #[serde(default)]
    pub rethink: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadFlowRun {
    #[serde(default)]
    pub directions: Vec<FlowDirection>,
    pub id: Id,
    pub workspace_id: Id,
    pub root_session_id: Option<Id>,
    pub preset_id: Id,
    pub preset_name: String,
    pub title: String,
    pub prompt: String,
    pub cwd: String,
    pub status: RunStatus,
    pub current_step_id: Option<Id>,
    pub current_iteration: u32,
    pub config: FlowPresetConfig,
    pub external_links: Vec<String>,
    pub skills: Vec<String>,
    pub instructions: String,
    pub context_digest: Option<Value>,
    pub metrics: FlowRunMetrics,
    pub summary_markdown: Option<String>,
    pub comparison: Option<Vec<ComparisonMetric>>,
    pub error_message: Option<String>,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub goal: Option<String>,
    #[serde(default, deserialize_with = "null_or_default")]
    pub pull_requests: Vec<FlowPullRequest>,
    #[serde(default, deserialize_with = "null_or_default")]
    pub review_scores: Vec<ReviewScore>,
    /// The request's images and PDFs; every fresh agent thread gets them
    /// with its brief.
    #[serde(default, deserialize_with = "null_or_default")]
    pub attachments: Vec<FlowAttachment>,
}

/// A file the person attached to the flow's request, stored with the run's
/// evidence (`path`, absolute) and served by `GET …/attachments/{n}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowAttachment {
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    pub sha256: String,
    pub path: String,
}

/// A lens reviewer's own score of the change in one review round: 0 to 10,
/// 10 = nothing to fix; `None` when it gave none. An opinion only: the
/// review's stop rule keys on confirmed findings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewScore {
    pub round: u32,
    pub lens: String,
    pub score: Option<f32>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowPullRequest {
    /// The repository's folder in the flow folder; empty when the flow
    /// folder is inside the repository.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    pub repo_id: Id,
    pub number: u64,
    pub url: String,
    pub branch: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    /// Selected task IDs when this pull request was cut from a coherent task subset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_ids: Vec<Id>,
}

/// `POST /thread-flows/{run_id}/pull-request`: preview with `dry_run`,
/// else create.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FlowPullRequestReq {
    pub dry_run: bool,
    /// The repository's folder in a run over several repositories.
    pub repo: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub target_branch: Option<String>,
    pub draft: Option<bool>,
    /// The HEAD the preview showed: creation is refused when it moved.
    pub head: Option<String>,
    /// Optional subset of completed task IDs to include in this pull request.
    /// When `None`, the full run's changes are included.
    #[serde(default)]
    pub task_ids: Option<Vec<Id>>,
    /// Optional shell command executed inside the isolated subset checkout
    /// before committing and opening a subset pull request.
    #[serde(default)]
    pub recheck_command: Option<String>,
}

/// A missing prerequisite task that makes a pull-request task subset incoherent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingTaskDependency {
    pub task_id: Id,
    pub task_title: String,
    pub missing_dep_id: Id,
    pub missing_dep_title: String,
    pub reason: String,
}

/// What a run's pull request would hold. `repo_id` is unset when the
/// folder's repository is not registered in Otto; `blocked_files` had the
/// person's uncommitted edits when the run started and refuse creation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowPullRequestPreview {
    /// The repository this pull request is for (its folder; empty when the
    /// flow folder is inside it) and every repository the run wrote to.
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub repos: Vec<String>,
    pub repo_id: Option<Id>,
    pub repository: Option<String>,
    pub target_branch: String,
    pub branch: String,
    pub commit_message: String,
    pub title: String,
    pub description: String,
    pub draft: bool,
    pub files: Vec<String>,
    pub commits_ahead: Vec<String>,
    pub blocked_files: Vec<String>,
    /// The checkout's HEAD the branch is cut from.
    pub head: String,
    /// The target is neither on origin nor local, so what rides along is
    /// unknown: creation is refused.
    pub target_missing: bool,
    /// Selected completed task IDs when previewing a subset pull request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_task_ids: Vec<Id>,
    /// Completed task IDs intentionally excluded from the subset (preserved in checkout).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_task_ids: Vec<Id>,
    /// Prerequisites required by dependency closure that were omitted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_dependencies: Vec<MissingTaskDependency>,
    /// Coherence explanation when the requested task subset cannot be opened as-is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subset_error: Option<String>,
    /// OT-06.01: verification claims invalidated by post-completion drift at PR time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale_claims: Vec<String>,
    /// OT-06.01: independent verification claims whose evidence bindings remain valid at PR time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proven_claims: Vec<String>,
    /// OT-06.30: commands that will be executed in the isolated subset checkout before publication.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_recheck_commands: Vec<String>,
}

/// Lifecycle state of one per-task integration boundary in the integration journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskIntegrationState {
    /// Pre-apply WAL entry written before touching the live checkout.
    InFlight,
    /// Patch applied to the checkout and boundary trees recorded.
    Landed,
    /// Rolled back cleanly to `pre_tree` for this task's paths.
    RolledBack,
    /// Held back (semantic conflict or checkout conflict); checkout untouched.
    Held,
}

/// Durable boundary record for a single task's integration into a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskIntegrationRecord {
    pub seq: usize,
    pub task_id: Id,
    pub task_title: String,
    pub step_key: String,
    pub attempt_key: String,
    #[serde(default)]
    pub repo_rel: String,
    pub worker_base_tree: String,
    pub worker_end_tree: String,
    pub pre_tree: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_tree: Option<String>,
    pub paths: Vec<String>,
    pub before_blobs: std::collections::BTreeMap<String, String>,
    pub after_blobs: std::collections::BTreeMap<String, String>,
    pub state: TaskIntegrationState,
    pub updated_at: DateTime<Utc>,
}

/// Outcome of reconstructing interrupted per-task integrations against the live checkout.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationRecoveryReport {
    pub landed_task_ids: Vec<Id>,
    pub recovered_already_applied: Vec<Id>,
    pub rolled_back_partial: Vec<Id>,
    pub pending_task_ids: Vec<Id>,
    pub local_edits_preserved: bool,
    /// Paths touched by an interrupted integration whose disk blob matches
    /// neither pre_tree nor post_tree (external/user edit preserved untouched).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diverged_paths: Vec<String>,
    /// True when unknown divergent edits require reconciliation before resuming.
    #[serde(default)]
    pub needs_reconciliation: bool,
}

/// Semantic contract overlap detected between two workers editing disjoint files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticOverlap {
    pub task_a: Id,
    pub task_a_title: String,
    pub task_b: Id,
    pub task_b_title: String,
    pub files_a: Vec<String>,
    pub files_b: Vec<String>,
    pub symbols: Vec<String>,
}

/// Recorded cross-task semantic verification outcome attributing regressions to
/// the colliding disjoint-file tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticConflictReport {
    pub incoming_task_id: Id,
    pub incoming_task_title: String,
    pub overlaps: Vec<SemanticOverlap>,
    pub passed: bool,
    pub summary: String,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadFlowStep {
    pub id: Id,
    pub run_id: Id,
    pub step_key: String,
    pub title: String,
    pub step_order: usize,
    pub status: StepStatus,
    pub delegated_to_ai: bool,
    pub iteration: u32,
    pub budget_secs: u64,
    pub active_secs: u64,
    pub lock_wait_secs: u64,
    pub output_summary: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadFlowTask {
    pub id: Id,
    pub run_id: Id,
    pub seq: usize,
    pub title: String,
    pub description: String,
    pub owned_files: Vec<String>,
    pub status: TaskStatus,
    pub assigned_provider: Option<String>,
    pub assigned_model: Option<String>,
    pub assigned_session_id: Option<Id>,
    pub worktree_path: Option<String>,
    pub required_skills: Vec<String>,
    pub skill_checks: Vec<SkillCheckResult>,
    pub review_notes: Option<String>,
    pub fix_attempts: u32,
    pub tokens_used: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, deserialize_with = "null_or_default")]
    pub context: String,
    pub bet: Option<TaskBet>,
    /// The service the task belongs to, or its feature slice (a label).
    #[serde(default, deserialize_with = "null_or_default")]
    pub group: String,
    /// Prerequisite task IDs that must integrate before this task starts.
    #[serde(default, deserialize_with = "null_or_default")]
    pub depends_on: Vec<Id>,
}

/// A Moonshot bet: a task with a hypothesis and its measured outcome.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskBet {
    pub hypothesis: String,
    pub expected: String,
    pub cost: String,
    pub kill_if: String,
    pub measured: Option<f64>,
    pub kept: Option<bool>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckMetric {
    pub name: String,
    #[serde(default)]
    pub baseline: Option<f64>,
    pub target: f64,
    #[serde(default)]
    pub unit: String,
    pub direction: MetricDirection,
    #[serde(default)]
    pub best: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckEvidence {
    pub round: u32,
    pub kind: EvidenceKind,
    pub passed: bool,
    pub summary: String,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub output_tail: String,
    pub value: Option<f64>,
    pub files: Vec<String>,
    pub session_id: Option<Id>,
    pub at: DateTime<Utc>,
    /// The daemon's own API client run of an `api` check with requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<ApiCheckRun>,
    /// Cryptographic binding to the integrated revision, check inputs, and replay baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<EvidenceBinding>,
}

/// Cryptographic binding of a verification evidence entry to the exact
/// integrated revision, check inputs, and replay baseline it was produced against.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EvidenceBinding {
    /// Exact integrated git tree/revision stamp that was verified (`None` outside Git).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// SHA-256 digest of the check's canonical verification inputs (kind, command,
    /// how, expect, metric specification, API requests, method, and source).
    pub inputs_digest: String,
    /// Fingerprint of the Record-step replay baseline, when this check replays a recording.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_baseline: Option<ReplayBaselineFingerprint>,
}

/// Fingerprint of a Record-step replay baseline, binding the immutable recording
/// manifest digest, starting baseline tree revision, and recorded cases file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplayBaselineFingerprint {
    /// SHA-256 digest of `recording/manifest.json` locked at Record time.
    pub manifest_digest: String,
    /// Starting baseline git tree revision stamp captured when the recording was made.
    pub baseline_revision: String,
    /// SHA-256 digest of `cases.jsonl` in the kept recording, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cases_digest: Option<String>,
}

/// A planned request of an `api` check, in the API client's step shape.
pub use otto_core::api::ApiPlannedRequest as CheckRequest;

/// One API client run of an `api` check's requests, recorded by the daemon
/// when the run's verifier asked for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiCheckRun {
    pub automation_id: Id,
    pub run_id: Id,
    /// Every step ran and passed every assertion.
    pub passed: bool,
    pub steps: Vec<ApiCheckStep>,
    /// The worker thread that asked for the run.
    pub session_id: Id,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiCheckStep {
    pub name: String,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub duration_ms: i64,
    pub ok: bool,
    /// `[{desc, passed, actual}]`
    pub assertions: Value,
    pub response_excerpt: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckTriage {
    pub why: String,
    pub to_fix: String,
    pub effort: CheckEffort,
    pub risk: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckDecision {
    pub decision: CheckDecisionKind,
    pub note: String,
    pub by: Id,
    pub at: DateTime<Utc>,
}

/// One falsifiable statement about the result, verified with evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadFlowCheck {
    pub id: Id,
    pub run_id: Id,
    pub seq: usize,
    pub title: String,
    pub detail: String,
    pub kind: CheckKind,
    pub priority: CheckPriority,
    pub command: Option<String>,
    pub how: String,
    pub expect: String,
    pub metric: Option<CheckMetric>,
    /// An `api` check's requests, run by the daemon through the API client.
    #[serde(default)]
    pub requests: Vec<CheckRequest>,
    /// The verification ladder's rung.
    #[serde(default = "judgment")]
    pub method: CheckMethod,
    /// Independent behavioral suite kept outside builder prompts/sandboxes and
    /// executed only on the final integrated revision.
    #[serde(default)]
    pub held_out: bool,
    /// `plan`, `skill:<name>`, `review`, `user`, `preset` or `record` (the
    /// Record step's replay checks).
    pub source: String,
    pub task_ids: Vec<Id>,
    pub status: CheckStatus,
    /// Verification rounds run on this check.
    pub attempts: u32,
    /// Starts at `verify_fix_rounds`; each "Fix it" adds the same again.
    pub rounds_allowed: u32,
    /// Failed on the untouched baseline.
    pub preexisting: bool,
    /// The last three rounds.
    pub evidence: Vec<CheckEvidence>,
    pub triage: Option<CheckTriage>,
    pub decision: Option<CheckDecision>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadFlowQuestion {
    pub id: Id,
    pub run_id: Id,
    pub task_id: Option<Id>,
    pub step_key: Option<String>,
    pub question: String,
    pub context: String,
    pub options: Vec<String>,
    pub status: QuestionStatus,
    pub answer: Option<String>,
    pub answered_by: Option<Id>,
    pub blocking: bool,
    pub created_at: DateTime<Utc>,
    pub answered_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadFlowFinding {
    pub id: Id,
    pub run_id: Id,
    pub round: u32,
    pub lens: String,
    pub severity: Severity,
    pub title: String,
    pub file_path: String,
    pub line_start: Option<u32>,
    pub symbol: Option<String>,
    pub claim: String,
    pub evidence: String,
    pub fingerprint: String,
    pub duplicate_of: Option<Id>,
    pub status: FindingStatus,
    pub verifier_note: Option<String>,
    pub assigned_task_id: Option<Id>,
    pub reviewer_session_id: Option<Id>,
    pub fixer_session_id: Option<Id>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// A Security Review's triage outcome; `None` in every other flow.
    #[serde(default)]
    pub verdict: Option<crate::security::Verdict>,
    /// A security finding's severity, CWE/CVE, target, request ids, engine.
    #[serde(default, deserialize_with = "null_or_default")]
    pub meta: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadFlowAgent {
    pub id: Id,
    pub run_id: Id,
    pub role: AgentRole,
    pub label: String,
    pub provider: String,
    pub model: Option<String>,
    pub session_id: Option<Id>,
    pub task_id: Option<Id>,
    pub lens: Option<String>,
    pub worktree_path: Option<String>,
    pub status: AgentStatus,
    pub activity: String,
    pub budget_secs: u64,
    pub active_secs: u64,
    pub lock_wait_secs: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub tokens_cached: u64,
    pub last_heartbeat_at: DateTime<Utc>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowRunSnapshot {
    pub run: ThreadFlowRun,
    pub steps: Vec<ThreadFlowStep>,
    pub tasks: Vec<ThreadFlowTask>,
    pub questions: Vec<ThreadFlowQuestion>,
    pub findings: Vec<ThreadFlowFinding>,
    pub agents: Vec<ThreadFlowAgent>,
    #[serde(default)]
    pub checks: Vec<ThreadFlowCheck>,
}

#[derive(Debug, Deserialize)]
pub struct CreateFlowPresetReq {
    pub workspace_id: Option<Id>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub category: Option<PresetCategory>,
    pub icon: Option<String>,
    pub shortcut: Option<String>,
    pub config: FlowPresetConfig,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateFlowPresetReq {
    pub workspace_id: Option<Id>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub category: Option<PresetCategory>,
    pub icon: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub shortcut: Option<Option<String>>,
    pub config: Option<Value>,
}

fn nullable<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StartThreadFlowReq {
    pub preset_id: Id,
    pub root_session_id: Option<Id>,
    pub title: Option<String>,
    pub prompt: String,
    pub cwd: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub external_links: Vec<String>,
    #[serde(default)]
    pub instructions: String,
    pub config_override: Option<Value>,
    /// Images (PNG, JPEG, GIF, WebP) and PDFs: at most 6, 20 MiB in all.
    #[serde(default)]
    pub attachments: Vec<otto_core::agent_runtime::PromptImage>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListRuns {
    pub session_id: Option<Id>,
    pub status: Option<RunStatus>,
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct ControlFlowReq {
    pub action: ControlAction,
    pub step_key: Option<String>,
    pub reason: Option<String>,
    /// Explicitly adopt a completed manual JSON report from the root thread
    /// when resuming a failed flow (never done implicitly on plain Resume).
    #[serde(default)]
    pub adopt_reply: bool,
}

#[derive(Debug, Deserialize)]
pub struct AnswerFlowQuestionReq {
    /// Optional when `dismiss` is true.
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    pub dismiss: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateFlowTaskReq {
    pub status: Option<TaskStatus>,
    #[serde(default, deserialize_with = "nullable")]
    pub review_notes: Option<Option<String>>,
    pub skill_checks: Option<Vec<SkillCheckResult>>,
}

#[derive(Debug, Deserialize)]
pub struct AddFlowCheckReq {
    pub title: String,
    #[serde(default)]
    pub detail: String,
    pub kind: CheckKind,
    pub priority: CheckPriority,
    pub command: Option<String>,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub expect: String,
    pub metric: Option<CheckMetric>,
    #[serde(default)]
    pub requests: Vec<CheckRequest>,
    /// Defaults from `kind`.
    pub method: Option<CheckMethod>,
    #[serde(default)]
    pub task_ids: Vec<Id>,
    /// Keep this check outside builder prompts/sandboxes and run it only on the
    /// final integrated revision.
    #[serde(default)]
    pub held_out: bool,
    /// Optional clarification question ID that prompted adding this check (OT-06.08).
    #[serde(default)]
    pub question_id: Option<Id>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateFlowCheckReq {
    pub title: Option<String>,
    pub detail: Option<String>,
    pub kind: Option<CheckKind>,
    pub priority: Option<CheckPriority>,
    #[serde(default, deserialize_with = "nullable")]
    pub command: Option<Option<String>>,
    pub how: Option<String>,
    pub expect: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub metric: Option<Option<CheckMetric>>,
    pub requests: Option<Vec<CheckRequest>>,
    pub method: Option<CheckMethod>,
    pub task_ids: Option<Vec<Id>>,
    pub held_out: Option<bool>,
    /// Only `not_relevant`, or `pending` to reopen.
    pub status: Option<CheckStatus>,
    pub decision: Option<CheckDecisionKind>,
    pub note: Option<String>,
    /// Optional clarification question ID tracing why this check changed (OT-06.08).
    #[serde(default)]
    pub question_id: Option<Id>,
    /// Optional explanation recorded when editing a replay command (OT-06.31).
    #[serde(default)]
    pub command_edit_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReportFlowFindingReq {
    pub id: Option<Id>,
    pub round: Option<u32>,
    #[serde(deserialize_with = "null_or_default")]
    pub lens: String,
    #[serde(deserialize_with = "null_or_default")]
    pub severity: Severity,
    #[serde(alias = "summary", deserialize_with = "null_or_default")]
    pub title: String,
    #[serde(alias = "file", alias = "path", deserialize_with = "null_or_default")]
    pub file_path: String,
    #[serde(alias = "line", deserialize_with = "lenient_line")]
    pub line_start: Option<u32>,
    pub symbol: Option<String>,
    #[serde(alias = "description", deserialize_with = "null_or_default")]
    pub claim: String,
    #[serde(deserialize_with = "null_or_default")]
    pub evidence: String,
    pub reviewer_session_id: Option<Id>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateFlowFindingReq {
    pub status: FindingStatus,
    #[serde(default, deserialize_with = "nullable")]
    pub verifier_note: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub assigned_task_id: Option<Option<Id>>,
    #[serde(default, deserialize_with = "nullable")]
    pub duplicate_of: Option<Option<Id>>,
}

#[cfg(test)]
mod lenient_line_tests {
    use super::ReportFlowFindingReq;

    #[test]
    fn lenient_line_rejects_fractional_and_out_of_range_floats() {
        let frac: ReportFlowFindingReq =
            serde_json::from_str(r#"{"line": 12.5}"#).expect("deserialize");
        assert_eq!(frac.line_start, None);
        let huge: ReportFlowFindingReq =
            serde_json::from_str(r#"{"line": 1e20}"#).expect("deserialize");
        assert_eq!(huge.line_start, None);
        let ok: ReportFlowFindingReq =
            serde_json::from_str(r#"{"line": 42.0}"#).expect("deserialize");
        assert_eq!(ok.line_start, Some(42));
    }
}
