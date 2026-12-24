use chrono::{DateTime, Utc};
use otto_core::{Id, new_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::command_rules::FlowPermissionTarget;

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
    /// The subscription account the role runs under, one of the person who
    /// starts the run; none = the provider's default login.
    #[serde(default)]
    pub account_id: Option<Id>,
}

impl FlowRoleAssignment {
    /// The account that was picked, if any.
    pub fn account(&self) -> Option<&Id> {
        self.account_id.as_ref().filter(|id| !id.is_empty())
    }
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
    /// Reads and measures before the plan; empty falls back to `planner`.
    pub scanner: FlowRoleAssignment,
    /// Collects facts (runs as `AgentRole::Scanner`); empty takes the lighter
    /// model of the planner's provider, else falls back to `planner`.
    pub collector: FlowRoleAssignment,
}

impl FlowRoles {
    pub(crate) fn get(&self, role: AgentRole) -> &FlowRoleAssignment {
        match role {
            AgentRole::Conductor | AgentRole::Planner => &self.planner,
            AgentRole::Scanner => own_or(&self.scanner, &self.planner),
            AgentRole::PlanReviewer => &self.plan_reviewer,
            AgentRole::Implementer => &self.implementer,
            AgentRole::TaskReviewer => &self.task_reviewer,
            AgentRole::LensReviewer => &self.lens_reviewer,
            AgentRole::Skeptic => &self.skeptic,
            AgentRole::Fixer => &self.fixer,
            AgentRole::Summarizer => &self.summarizer,
        }
    }

    /// Who collects facts.
    pub(crate) fn collecting(&self) -> &FlowRoleAssignment {
        own_or(&self.collector, &self.planner)
    }
}

fn own_or<'a>(
    own: &'a FlowRoleAssignment,
    other: &'a FlowRoleAssignment,
) -> &'a FlowRoleAssignment {
    if *own == FlowRoleAssignment::default() {
        other
    } else {
        own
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
    /// Boxed: a run's settings are copied into many futures.
    pub roles: Box<FlowRoles>,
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
    /// Otto runs command checks itself, sandboxed like the run's agents'
    /// sessions (when one of them is confined, so is the command), instead of
    /// asking a verifier agent to run them. A command an agent wrote after
    /// the plan stays with the verifier. Off by default here; Factory turns
    /// it on for its items (`otto_factory::config`).
    pub checks_run_by_daemon: bool,
    /// The person picks one repository and the plan names the others that must
    /// change, now or while the run is open. Each works on its own branch in
    /// its own worktree under `integration/<name>`. Off by default here;
    /// Factory turns it on for its items. Nothing for a read-only flow, a
    /// Moonshot, a flow that records behaviour first, a Security Review, or a
    /// folder that is not a repository's root.
    pub planner_picks_repos: bool,
    /// How much the run does: Quick, Standard (default) or Deep.
    pub depth: FlowDepth,
    /// How long a turn of each role is expected to take, in seconds.
    pub turn_budgets: TurnBudgets,
    /// The run's wall-time budget in seconds; `None` or `Some(0)` = none.
    /// Reaching it parks the run with its result. Without one the depth only
    /// says how long the run is expected to work.
    pub run_budget_secs: Option<u64>,
    /// The run's budget of fresh tokens (input not served from cache, plus
    /// output); `None` or `Some(0)` = none.
    pub run_budget_tokens: Option<u64>,
    /// Seconds a blocking question waits for a person before the lead
    /// answers it with its recommendation; `None` or `Some(0)` = wait for the
    /// person (the default). A run that delegates questions never waits,
    /// except on a question that must wait for the person.
    pub question_auto_answer_secs: Option<u64>,
    /// Checks an agent has to judge that the plan may give one task (a check
    /// decided by its command is not counted); `None` = the depth's default.
    pub max_checks_per_task: Option<usize>,
}

/// The `source` of a check an agent's credential added or gave its command.
pub(crate) const BY_AGENT: &str = "agent";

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
            source: "preset".into(),
            task_ids: Vec::new(),
            status: CheckStatus::Pending,
            attempts: 0,
            rounds_allowed,
            preexisting: false,
            evidence: Vec::new(),
            triage: None,
            decision: None,
            expected_secs: None,
            expected_why: None,
            created_at: now,
            updated_at: now,
        }
    }
}

impl Default for FlowPresetConfig {
    fn default() -> Self {
        Self {
            steps: Vec::new(),
            roles: Box::default(),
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
            checks_run_by_daemon: false,
            planner_picks_repos: false,
            depth: FlowDepth::Standard,
            turn_budgets: TurnBudgets::default(),
            run_budget_secs: None,
            run_budget_tokens: None,
            question_auto_answer_secs: None,
            max_checks_per_task: None,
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
    /// Seconds the run has worked: running, not waiting on a person, paused
    /// or parked.
    pub wall_secs: u64,
    /// Times the run budget parked it; each Resume grants one more budget.
    pub budget_hits: u32,
    /// `wall_secs` at the last budget hit: the next wall-time cap is this
    /// plus one budget. `None` before the first hit (and on older rows).
    pub budget_base_wall_secs: Option<u64>,
    /// Fresh tokens at the last budget hit: the next token cap is this plus
    /// one budget.
    pub budget_base_tokens: Option<u64>,
    /// The budget (the first is 1) whose near end the run has told.
    pub budget_near: u32,
    /// How long the run is expected to work, when no budget says how long it
    /// may. Longer pauses nothing.
    pub expected_secs: Option<u64>,
    /// The run has told that it works longer than that.
    pub expected_passed: bool,
    /// What the settled agents used, per step and role.
    pub spent: Vec<FlowSpend>,
    /// Agents whose turn reached its role's budget. Only builds that ended
    /// turns by the clock wrote it.
    pub budget_exhausted_agents: Vec<Id>,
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
    /// The command that shows a failure: Otto compares it with the task's base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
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
    /// The deterministic result of a run that stopped (failed, cancelled,
    /// paused): what was done, what was not, why it stopped and what next.
    #[serde(default)]
    pub outcome: Option<FlowOutcome>,
    /// The run's own local branch (`otto/flow-<short id>` unless the start
    /// request named one), checked out in its own worktree under the
    /// daemon's data folder. `None` for a read-only run and for a run from
    /// before own branches, which worked in the person's checkout. With
    /// several repositories this is the name every repository's branch has.
    #[serde(default)]
    pub branch: Option<String>,
    /// The branch the run's branch was cut from; `None` when the base was
    /// a detached HEAD or an explicit commit.
    #[serde(default)]
    pub base_branch: Option<String>,
    /// The commit the run's branch was cut from.
    #[serde(default)]
    pub base_sha: Option<String>,
    /// The run's own worktree (the flow folder inside it): where tasks are
    /// integrated and checks run. Removed when the run ends; the branch stays.
    #[serde(default)]
    pub worktree_path: Option<String>,
    /// One entry per repository the run has a branch in.
    #[serde(default, deserialize_with = "null_or_default")]
    pub branches: Vec<FlowBranch>,
    /// What the person should know about the branch: e.g. uncommitted
    /// changes in their checkout were not included.
    #[serde(default)]
    pub branch_notice: Option<String>,
    /// Every change to the plan while the run was open, oldest first; the
    /// first is the planner's choice of repositories (`planner_picks_repos`).
    #[serde(default, deserialize_with = "null_or_default")]
    pub plan_changes: Vec<FlowPlanChange>,
    /// What the run's agents asked permission for, oldest first, and who
    /// decided it.
    #[serde(default, deserialize_with = "null_or_default")]
    pub permissions: Vec<FlowPermission>,
    /// What the run waits for now, and what it waited for longer than
    /// expected, with every decision about it.
    #[serde(default, deserialize_with = "null_or_default")]
    pub waits: Vec<FlowWait>,
}

impl ThreadFlowRun {
    /// Leaves out what only a reader who may open its threads sees.
    pub fn hide_permissions(&mut self) {
        self.permissions.iter_mut().for_each(FlowPermission::hide);
        self.waits.iter_mut().for_each(FlowWait::hide);
    }
}

// `Command`: a check's command, which Otto runs. `Turn`: an agent's turn.
// `Tool`: the command, database query or tool an agent waits for.
words!(WaitKind {
    Command,
    Turn,
    Tool
});
// `Look`: look closer, then decide. `Again`: stop it and run it again, also in
// another way. `Without`: stop it and go on without it.
words!(WaitWord {
    Wait,
    Look,
    Again,
    Without
});

/// Something a run waits for. It is never ended by a clock: once it takes
/// longer than expected or shows no sign of life, the run's lead (or the
/// person, in a run that asks them) decides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowWait {
    pub id: Id,
    /// The attempt that runs it: an agent's id, or one of Otto's own.
    pub owner: Id,
    /// The same thing in every attempt.
    pub key: String,
    pub kind: WaitKind,
    pub what: String,
    #[serde(default)]
    pub agent_id: Option<Id>,
    #[serde(default)]
    pub task_id: Option<Id>,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub ended_at: Option<DateTime<Utc>>,
    /// `None`: unknown.
    #[serde(default)]
    pub expected_secs: Option<u64>,
    /// Where the expected time comes from.
    #[serde(default)]
    pub expected_from: String,
    /// The open question: since when, and what is known.
    #[serde(default)]
    pub asked_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub facts: String,
    /// The last line it had printed then.
    #[serde(default)]
    pub last_line: String,
    /// The question waits for a person.
    #[serde(default)]
    pub asks_person: bool,
    /// It is not asked about before it has run this long.
    #[serde(default)]
    pub look_again_secs: Option<u64>,
    /// The run cannot go on without it: "without" runs it again.
    #[serde(default)]
    pub needed: bool,
    #[serde(default)]
    pub answers: Vec<FlowWaitAnswer>,
}

/// One decision about a [`FlowWait`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowWaitAnswer {
    pub word: WaitWord,
    pub reason: String,
    /// How to run it again: another command, or what to do instead.
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub look_again_minutes: Option<f64>,
    /// A person's id, [`BY_AI`] or [`BY_RULE`].
    pub by: Id,
    pub at: DateTime<Utc>,
    /// How long it had run then, and the last line it had printed.
    pub elapsed_secs: u64,
    #[serde(default)]
    pub last_line: String,
}

impl FlowWait {
    /// Whether it was stopped by a decision, and which.
    pub fn stopped(&self) -> Option<&FlowWaitAnswer> {
        (self.answers.last()).filter(|a| matches!(a.word, WaitWord::Again | WaitWord::Without))
    }

    fn hide(&mut self) {
        if self.kind == WaitKind::Tool {
            self.what.clear();
        }
        self.facts.clear();
        self.last_line.clear();
        for answer in &mut self.answers {
            answer.reason.clear();
            answer.how.clear();
            answer.last_line.clear();
        }
    }
}

// `Deciding`: by the fixed check and an AI. `Waiting`: for a person.
// `Withdrawn`: nobody decided (the agent stopped, or Otto restarted).
words!(PermissionStatus {
    Deciding,
    Waiting,
    Allowed,
    Denied,
    Withdrawn
});

/// Who decided a [`FlowPermission`] that no person decided.
pub const BY_RULE: &str = "otto";
pub const BY_AI: &str = "ai";

/// One permission request of a run's agent. Allowed means once: this request
/// only, never the next one like it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowPermission {
    pub id: Id,
    /// The provider's request, in the thread that asked.
    pub request_id: Id,
    pub thread_id: Id,
    pub agent_id: Id,
    #[serde(default)]
    pub task_id: Option<Id>,
    /// Who asked, for a person to read (`Build · Add the endpoint`).
    pub asked_by: String,
    /// The whole command, or the tool and what it was given; known secrets
    /// are masked.
    pub command: String,
    /// Why the agent's CLI asked, in its own words.
    #[serde(default)]
    pub reason: Option<String>,
    pub status: PermissionStatus,
    /// Why it was decided so or, while it waits, why a person decides.
    #[serde(default)]
    pub why: String,
    /// A person's id, [`BY_AI`] or [`BY_RULE`].
    #[serde(default)]
    pub decided_by: Option<Id>,
    /// What it would delete or overwrite, counted before it was decided.
    #[serde(default)]
    pub holds: Vec<FlowPermissionTarget>,
    /// It is answered in Otto's approvals, not here.
    #[serde(default)]
    pub elsewhere: bool,
    pub asked_at: DateTime<Utc>,
    #[serde(default)]
    pub decided_at: Option<DateTime<Utc>>,
}

impl FlowPermission {
    pub fn open(&self) -> bool {
        matches!(
            self.status,
            PermissionStatus::Deciding | PermissionStatus::Waiting
        )
    }

    /// How long the agent waited for the decision so far.
    pub fn waited_ms(&self, now: DateTime<Utc>) -> u64 {
        let end = self.decided_at.unwrap_or(now);
        (end - self.asked_at).num_milliseconds().max(0) as u64
    }

    /// Keeps that an agent asked, and how it went: what a reader who may not
    /// open its thread sees.
    fn hide(&mut self) {
        self.command.clear();
        self.reason = None;
        self.why.clear();
        self.holds.clear();
    }

    pub(crate) fn settle(&mut self, status: PermissionStatus, by: Option<&str>, why: &str) {
        self.status = status;
        self.decided_by = by.map(str::to_string);
        self.why = why.to_string();
        self.decided_at = Some(Utc::now());
    }
}

// `Requested`: not applied yet; the lead decides it beside the tasks at work or
// at the run's next safe point. `Waiting`: decided, and waits for the person.
words!(PlanChangeStatus {
    Requested,
    Waiting,
    Applied,
    Refused
});

/// A change to a run's plan: who asked and why, what the lead decided, who
/// agreed, and what it did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowPlanChange {
    pub id: Id,
    pub status: PlanChangeStatus,
    /// Who asked, for a person to read (`Build · Add the endpoint`); several
    /// when the same change was asked for more than once.
    #[serde(default)]
    pub asked_by: Vec<String>,
    /// The person who asked; unset when an agent did.
    #[serde(default)]
    pub user: Option<Id>,
    pub asked_at: DateTime<Utc>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub evidence: String,
    /// The built tasks whose review still asks for changes and that go on
    /// only after this is decided.
    #[serde(default)]
    pub waiting: Vec<Id>,
    /// The repositories asked for, then the ones added.
    #[serde(default)]
    pub repos: Vec<FlowPlanRepo>,
    /// The tasks and checks asked for, in the asker's words.
    #[serde(default)]
    pub wants: Vec<String>,
    #[serde(default)]
    pub decided_at: Option<DateTime<Utc>>,
    /// What the lead decided, or why it refused.
    #[serde(default)]
    pub decision: String,
    /// Who agreed to weaken a check or drop a task, when that was needed.
    #[serde(default)]
    pub agreed_by: Option<String>,
    /// What changed, one line each.
    #[serde(default)]
    pub added: Vec<String>,
    #[serde(default)]
    pub edited: Vec<String>,
    #[serde(default)]
    pub dropped: Vec<String>,
    /// The checks it added and the ones it dropped.
    #[serde(default)]
    pub checks_added: Vec<Id>,
    #[serde(default)]
    pub checks_dropped: Vec<Id>,
    /// What was left out, and why.
    #[serde(default)]
    pub notes: Vec<String>,
    /// Set while it is open and decided beside the tasks at work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead: Option<FlowPlanAhead>,
}

/// How far the lead is with a [`FlowPlanChange`] it decides while tasks are
/// built. The plan changes only once no task is at work.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowPlanAhead {
    /// The first of the changes decided together.
    pub batch: Id,
    /// The tasks that start only after it is applied (`*`: every task);
    /// unset until the lead decided.
    #[serde(default)]
    pub holds: Option<Vec<Id>>,
}

/// A repository of a [`FlowPlanChange`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowPlanRepo {
    pub path: String,
    /// Its folder in the run's layout, once it was added.
    pub name: String,
    pub reason: String,
    /// What has to be done there.
    pub work: String,
}

/// A repository's branch of an own-branch run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowBranch {
    /// The repository's folder in the flow folder; empty when the flow
    /// folder is inside the repository.
    #[serde(default)]
    pub repo: String,
    pub branch: String,
    pub base_branch: Option<String>,
    pub base_sha: String,
    /// The person's checkout (the repository's root) the branch lives in.
    pub checkout: String,
    /// The run's worktree of this repository; `None` once removed.
    pub worktree_path: Option<String>,
    /// Why the plan works here too; unset for the repository the person
    /// picked and for a folder that already held several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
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
    /// Opened as a draft; Otto does not follow it afterwards.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft: bool,
    pub created_at: DateTime<Utc>,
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
    /// Who ran the command: Otto itself (`engine/check_runner.rs`) or an
    /// agent's turn, observed from its runtime. Rows from before the daemon
    /// runner read as `agent`.
    #[serde(default)]
    pub run_by: CheckRunBy,
    /// Wall-clock seconds of Otto's own run (lock wait excluded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    /// Seconds Otto's run waited for the heavy-command lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_wait_secs: Option<f64>,
    /// Otto's run hit its timeout and its process group was killed.
    #[serde(default)]
    pub timed_out: bool,
    /// Why Otto's sandboxed run could not decide the check ("needs a running
    /// service"); it then waits for the person instead of a fixer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

/// Who ran a check's command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckRunBy {
    #[default]
    Agent,
    Otto,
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

/// How the note of a check begins whose command was given up while it ran.
pub(crate) const NOT_VERIFIED: &str = "Not verified: ";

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
    /// `plan`, `skill:<name>`, `review`, `user`, `agent` (added, or its
    /// command written, by an agent's credential), `preset` or `record` (the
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
    /// How long its command should take, as the planner knows it, and from
    /// what. Never a limit.
    #[serde(default)]
    pub expected_secs: Option<u64>,
    #[serde(default)]
    pub expected_why: Option<String>,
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
    /// The asker's (or the lead's) recommended answer.
    #[serde(default)]
    pub recommended: Option<String>,
    /// When the lead answers a blocking question with `recommended` if no
    /// person has; `None` = no deadline.
    #[serde(default)]
    pub auto_answer_at: Option<DateTime<Utc>>,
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
    /// `accepted` = `{by, at}`: a person took it as a known issue.
    #[serde(default, deserialize_with = "null_or_default")]
    pub meta: serde_json::Map<String, Value>,
}

const LEFT_OUT: &str = "left_out";

impl ThreadFlowFinding {
    /// A person accepted it as a known issue: nobody fixes it or asks again,
    /// and every report lists it.
    pub fn accepted(&self) -> bool {
        self.meta.contains_key("accepted")
    }

    /// Whether nobody fixes it: accepted, or left out by the plan for a reason
    /// the plan reviewer accepted.
    pub(crate) fn left_alone(&self) -> bool {
        self.accepted() || self.meta.contains_key(LEFT_OUT)
    }

    /// Record whether the plan leaves it out for an accepted reason.
    pub(crate) fn leave_out(&mut self, yes: bool) {
        self.meta.remove(LEFT_OUT);
        if yes {
            self.meta.insert(LEFT_OUT.into(), true.into());
        }
    }

    /// Record that `by` accepted it.
    pub fn accept(&mut self, by: Option<&str>) {
        self.updated_at = Utc::now();
        let row = serde_json::json!({"by": by, "at": self.updated_at});
        self.meta.insert("accepted".into(), row);
    }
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
    /// The agent's newest message of this turn (redacted, ≤ 400 chars).
    #[serde(default)]
    pub last_message: Option<String>,
    /// When the agent last produced anything (a timeline change or output).
    #[serde(default)]
    pub last_activity_at: Option<DateTime<Utc>>,
    /// Seconds without progress while running (0 while a command runs or the
    /// agent waits on a person or the heavy lock). See `watchdog::QUIET_AFTER`.
    #[serde(default)]
    pub quiet_secs: u64,
    /// The turn's usage as its provider reported it, with the model that
    /// answered (`model` is the one asked for): what the turn is priced by.
    /// `None` until it settles, and on rows from before it was kept.
    #[serde(default)]
    pub usage: Option<otto_core::agent_runtime::TurnTokenUsage>,
    /// The step the agent worked for (`None` on rows from before it was kept).
    #[serde(default)]
    pub step_id: Option<Id>,
    /// What its conversation began with.
    #[serde(default)]
    pub began: Option<AgentStart>,
}

/// What an agent's conversation began with: every request sends it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStart {
    /// Nothing but its prompt.
    Fresh,
    /// A session of its own that went on.
    Continued,
    /// A copy of a session that had read the shared files.
    Forked,
}

/// What the agents of one step and role used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowSpend {
    pub step_id: Option<Id>,
    pub role: AgentRole,
    pub agents: u64,
    /// Input that no cache served or kept.
    pub fresh_input: u64,
    /// Input written to the cache, and the part of it kept for an hour.
    pub cache_write: u64,
    pub cache_write_1h: u64,
    pub cache_read: u64,
    pub output: u64,
    /// Requests to the model, of the agents whose provider reports them.
    pub model_calls: u64,
    /// The first request's input, summed over those agents.
    pub first_context: u64,
    /// The largest input of one request.
    pub peak_context: u64,
}

impl FlowSpend {
    pub(crate) fn of(step_id: Option<Id>, role: AgentRole) -> Self {
        Self {
            step_id,
            role,
            agents: 0,
            fresh_input: 0,
            cache_write: 0,
            cache_write_1h: 0,
            cache_read: 0,
            output: 0,
            model_calls: 0,
            first_context: 0,
            peak_context: 0,
        }
    }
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

#[derive(Debug, Default, Deserialize, Serialize)]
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
    /// The run's branch name (a suffix is added when it exists); defaults
    /// to `otto/flow-<short run id>`.
    #[serde(default)]
    pub branch: Option<String>,
    /// The commit-ish the run's branch starts from; defaults to the
    /// checkout's HEAD. Not with several repositories.
    #[serde(default)]
    pub base: Option<String>,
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

/// A person's decision about something the run waits for.
#[derive(Debug, Deserialize)]
pub struct AnswerFlowWaitReq {
    pub word: WaitWord,
    #[serde(default)]
    pub reason: String,
    /// With `again`: another command, or what the worker does instead.
    #[serde(default)]
    pub how: String,
    /// With `wait`: when to ask again.
    #[serde(default)]
    pub look_again_minutes: Option<f64>,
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
    /// Set by the route: the credential is an agent's, not a person's.
    #[serde(skip)]
    pub by_agent: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateFlowCheckReq {
    /// Set by the route: the credential is an agent's, not a person's.
    #[serde(skip)]
    pub by_agent: bool,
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
    /// Only `not_relevant`, or `pending` to reopen.
    pub status: Option<CheckStatus>,
    pub decision: Option<CheckDecisionKind>,
    pub note: Option<String>,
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowDepth {
    Quick,
    #[default]
    Standard,
    Deep,
}

/// How long a turn of each role is expected to take, in seconds (`None` or
/// `Some(0)` = unknown). It ends nothing: past it somebody is asked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TurnBudgets {
    pub planner: Option<u64>,
    pub plan_reviewer: Option<u64>,
    pub builder: Option<u64>,
    pub verifier: Option<u64>,
    pub reviewer: Option<u64>,
    pub summary: Option<u64>,
}

/// What a stopped run leaves: written from the store, no agent needed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowOutcome {
    /// `failed`, `paused`, `cancelled` or `budget`.
    pub kind: String,
    /// Why the run stopped, in plain words.
    pub reason: String,
    /// What the person can do next.
    pub next_action: String,
    /// What Resume does; empty when the run cannot be resumed.
    pub resume: String,
    /// Whether the stop keeps every finished turn and worktree.
    pub recoverable: bool,
    pub tasks: Vec<FlowTaskOutcome>,
    pub files_changed: Vec<String>,
    pub checks_passed: usize,
    pub checks_failed: usize,
    pub checks_pending: usize,
    pub findings_open: usize,
    pub findings_fixed: usize,
    /// Standing, and accepted by a person as known issues.
    pub findings_accepted: usize,
    /// Where the work is: the run's folder and its kept worktrees.
    pub work_paths: Vec<String>,
    /// Seconds agents waited for the heavy lock, by agent label.
    pub lock_waits: Vec<FlowLockWait>,
    /// `deterministic` or `agent` (the summarizer rewrote it within 3 min).
    pub written_by: String,
    pub at: Option<DateTime<Utc>>,
}

/// One task in a stopped run's outcome.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowTaskOutcome {
    pub task_id: Id,
    pub seq: usize,
    pub title: String,
    /// `integrated`, `built` (work kept, not integrated), `running`,
    /// `failed` (its checks failed after its fix rounds), `not_started`
    /// or `skipped`.
    pub state: String,
    pub detail: String,
    pub fix_rounds_used: u32,
    pub fix_round_cap: u32,
    pub budget_exhausted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowLockWait {
    pub label: String,
    pub secs: u64,
}

/// `POST /thread-flows/{run_id}/apply`: bring an own-branch run's branch
/// into the person's checkout. Nothing is forced or reset: a checkout with
/// uncommitted changes, or a branch that conflicts with it, is refused.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FlowApplyReq {
    /// Say what would happen and change nothing.
    pub dry_run: bool,
    /// The repository's folder in a run over several repositories.
    pub repo: Option<String>,
}

/// How a run's branch comes into the checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowApplyMode {
    /// The checkout already holds every commit of the branch.
    UpToDate,
    /// The checkout's HEAD is behind the branch: it moves forward.
    FastForward,
    /// Both moved: a merge commit without conflicts.
    Merge,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowApplyResult {
    #[serde(default)]
    pub repo: String,
    pub branch: String,
    /// The person's checkout (the repository's root).
    pub checkout: String,
    /// The branch checked out there; `None` on a detached HEAD.
    pub checkout_branch: Option<String>,
    pub mode: FlowApplyMode,
    /// Files the branch changes relative to the checkout's HEAD.
    pub files: Vec<String>,
    /// Set when applying is refused, with why (dry runs only: a real
    /// apply answers `409` instead).
    pub blocked: Option<String>,
    /// The checkout was changed (false for dry runs and `up_to_date`).
    pub applied: bool,
    /// The checkout's HEAD after the call.
    pub head: String,
}
