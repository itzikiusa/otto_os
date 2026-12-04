use chrono::{DateTime, Utc};
use otto_core::Id;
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
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "minor" | "medium" | "moderate" | "warning" | "warn" | "p2" => Ok(Self::Minor),
            "blocker" | "critical" | "p0" | "fatal" => Ok(Self::Blocker),
            "major" | "high" | "error" | "p1" => Ok(Self::Major),
            "note" | "low" | "info" | "informational" | "nit" | "suggestion" | "p3" => {
                Ok(Self::Note)
            }
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["blocker", "major", "minor", "note"],
            )),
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
        match raw.trim().to_ascii_lowercase().as_str() {
            "unverified" => Ok(Self::Unverified),
            "verified" | "confirmed" => Ok(Self::Verified),
            "refuted" | "false_positive" | "invalid" | "rejected" => Ok(Self::Refuted),
            "deduped" | "duplicate" => Ok(Self::Deduped),
            "assigned" => Ok(Self::Assigned),
            "fixed" => Ok(Self::Fixed),
            "reverified" | "resolved" => Ok(Self::Reverified),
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
    pub skills: Vec<String>,
    pub instructions: String,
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
            default_step_budget_secs: 600,
            max_total_tokens: None,
            min_free_disk_gb: 20.0,
            max_ram_percent: 92.0,
            read_only: false,
            capture_before_after: false,
            skills: Vec::new(),
            instructions: String::new(),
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
pub struct ThreadFlowRun {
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
    #[serde(alias = "line")]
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
