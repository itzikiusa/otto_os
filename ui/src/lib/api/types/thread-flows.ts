// Thread Flows (v0.7.7): Otto's multi-agent orchestrator inside Threads.
// Mirrors crates/otto-flows (docs/contracts/api.md "Thread Flows", ws.md
// `thread_flow_updated`). DB `*_json` columns travel without the suffix.
import type { Id } from './core';
import type { SecurityFindingMeta, SecurityRunConfig, SecurityVerdict } from './security-review';
import type { PromptImage } from './agent-runtime/sessions';

export type FlowCategory = 'feature' | 'performance' | 'review' | 'testing' | 'debugging' | 'refactor' | 'security' | 'docs' | 'release' | 'custom';
export type FlowStepKind =
  | 'plan' | 'plan_review' | 'scan' | 'task_list' | 'implement' | 'task_review' | 'summary'
  | 'full_review' | 'verify_findings' | 'fix_loop' | 'final_summary' | 'verify_gate';
/** `verifier` runs as a skeptic agent; an empty pick falls back to `skeptic`. */
export type FlowRole = 'planner' | 'plan_reviewer' | 'implementer' | 'task_reviewer' | 'lens_reviewer' | 'skeptic' | 'fixer' | 'summarizer' | 'verifier';
export type FlowAgentRole = 'conductor' | 'planner' | 'plan_reviewer' | 'scanner' | 'implementer' | 'task_reviewer' | 'lens_reviewer' | 'skeptic' | 'fixer' | 'summarizer';
export type FlowSessionMode = 'new' | 'reuse';

export type FlowRunStatus = 'queued' | 'running' | 'waiting_input' | 'paused' | 'completed' | 'failed' | 'cancelled';
export type FlowStepStatus = 'pending' | 'running' | 'waiting_input' | 'completed' | 'skipped' | 'failed';
export type FlowTaskStatus = 'pending' | 'in_progress' | 'needs_input' | 'ready_for_review' | 'in_review' | 'needs_fixes' | 'done' | 'skipped';
export type FlowQuestionStatus = 'open' | 'answered_user' | 'answered_ai' | 'dismissed';
export type FlowFindingSeverity = 'blocker' | 'major' | 'minor' | 'note';
export type FlowFindingStatus = 'unverified' | 'verified' | 'refuted' | 'deduped' | 'assigned' | 'fixed' | 'reverified';
export type FlowAgentStatus = 'queued' | 'running' | 'waiting_lock' | 'waiting_input' | 'stalled' | 'done' | 'failed' | 'cancelled';
export type FlowCheckKind = 'command' | 'api' | 'ui' | 'metric' | 'inspect' | 'human';
export type FlowCheckPriority = 'high' | 'medium' | 'low';
export type FlowCheckStatus = 'pending' | 'passed' | 'failed' | 'needs_decision' | 'skipped' | 'not_relevant';
export type FlowEvidenceKind = 'command' | 'http' | 'image' | 'metric' | 'note';
export type FlowCheckEffort = 'small' | 'medium' | 'large';
export type FlowCheckDecisionKind = 'fix' | 'skip' | 'not_relevant' | 'passed' | 'fails';

/** Null provider/model: Otto resolves the person's flagship default — never a cheaper model. */
export interface FlowRoleAssignment {
  provider: string | null;
  model: string | null;
  effort: string | null;
}

export interface FlowStepSpec {
  key: string;
  title: string;
  kind: FlowStepKind;
  enabled: boolean;
  skippable: boolean;
  delegate_to_ai: boolean;
  multi_model: boolean;
  budget_secs: number;
  description: string;
}

export interface FlowPresetConfig {
  steps: FlowStepSpec[];
  roles: Record<FlowRole, FlowRoleAssignment>;
  extra_planners: FlowRoleAssignment[];
  review_lenses: string[];
  max_parallel_agents: number;
  max_worktrees: number;
  session_mode: FlowSessionMode;
  review_fix_iterations: number;
  delegate_questions_to_ai: boolean;
  require_build_gate_before_review: boolean;
  delta_only_rereviews: boolean;
  shared_context_digest: boolean;
  enforce_skill_evals: boolean;
  use_heavy_lock: boolean;
  default_step_budget_secs: number;
  max_total_tokens: number | null;
  min_free_disk_gb: number;
  max_ram_percent: number;
  read_only: boolean;
  capture_before_after: boolean;
  discovery_passes?: number;
  finding_target?: number;
  speedup_target?: number | null;
  skills: string[];
  instructions: string;
  /** Verify fix rounds per stage entry before a check needs a decision (default 3). */
  verify_fix_rounds: number;
  /** Wait after the blueprint so the checklist can be reviewed (default false). */
  pause_after_planning: boolean;
  /** Moonshot: a missed target goes back to the planner (default false). */
  explore_on_miss: boolean;
  /** Moonshot: integrate only bets whose measured gain clears `min_gain_pct`. */
  keep_only_measured_wins: boolean;
  min_gain_pct: number;
  explore_rounds: number;
  /** Standing checks every run of the preset starts with (source `preset`); at most 100. */
  checks: FlowPresetCheck[];
  /** Security Review with live targets (the `security-audit` preset); absent = static review. */
  security?: SecurityRunConfig | null;
}

/** A preset's standing check: the fields a person adds to a run by hand. */
export interface FlowPresetCheck {
  title: string;
  detail?: string;
  kind: FlowCheckKind;
  priority: FlowCheckPriority;
  command?: string | null;
  how?: string;
  expect?: string;
  metric?: FlowCheckMetric | null;
  /** An `api` check's requests; with them it needs no command. */
  requests?: FlowCheckRequest[];
  /** Defaults from `kind`. */
  method?: FlowCheckMethod | null;
}

/** A request an `api` check plans, in the API client's automation step shape; `url` may use `{{base_url}}`. */
export interface FlowCheckRequest {
  name: string;
  /** Default `GET`. */
  method?: string;
  url: string;
  headers?: Record<string, string>;
  /** A string is sent raw; any other JSON value as JSON. */
  body?: unknown;
  assertions?: { kind: 'status' | 'json_path' | 'duration_ms'; path?: string; op?: 'eq' | 'ne' | 'contains' | 'lt' | 'gt'; value?: unknown }[];
  /** Save a response value (`path`: JSON path, `status` or `header:<name>`) into `{{var}}` for later requests. */
  extract?: { path: string; var: string }[];
}

/** The daemon's own API client run of an `api` check's requests. */
export interface FlowApiCheckRun {
  automation_id: Id;
  run_id: Id;
  /** Every step ran and passed every assertion. */
  passed: boolean;
  steps: FlowApiCheckStep[];
  /** The worker thread that asked for the run. */
  session_id: Id;
  at: string;
}

export interface FlowApiCheckStep {
  name: string;
  method: string;
  url: string;
  status: number | null;
  duration_ms: number;
  ok: boolean;
  assertions: { desc: string; passed: boolean; actual?: unknown }[];
  /** First 2 KiB of the response body. */
  response_excerpt: string | null;
  error: string | null;
}

/** The verification ladder's rung, strongest first. */
export type FlowCheckMethod = 'shape' | 'static' | 'test' | 'formal' | 'runtime' | 'loop' | 'judgment';

export interface FlowPreset {
  id: string;
  workspace_id: Id | null;
  name: string;
  description: string;
  category: FlowCategory;
  icon: string;
  shortcut: string | null;
  builtin: boolean;
  config: FlowPresetConfig;
  created_at: string;
  updated_at: string;
}

export interface FlowResourceSnapshot {
  free_disk_gb: number | null;
  cpu_load_pct: number | null;
  ram_used_pct: number | null;
  warning: string | null;
  sampled_at: string | null;
}

export interface FlowRunMetrics {
  tokens_in: number;
  tokens_out: number;
  tokens_cached: number;
  tokens_saved_estimate: number;
  budget_utilization_pct: number;
  active_secs: number;
  lock_wait_secs: number;
  heavy_lock_holder: string | null;
  heavy_lock_queue_depth: number;
  resources: FlowResourceSnapshot | null;
}

/** One before/after row (Performance Optimization flows). */
export interface ComparisonMetric {
  metric: string;
  baseline: string | number;
  after: string | number;
  delta: string | number;
  improved: boolean;
  unit?: string | null;
}

export interface FlowDirection {
  id: Id;
  by: Id;
  at: string;
  message: string;
  rethink: boolean;
  plan: string | null;
}

export interface ThreadFlowRun {
  directions?: FlowDirection[];
  id: Id;
  workspace_id: Id;
  root_session_id: Id | null;
  preset_id: string;
  preset_name: string;
  title: string;
  prompt: string;
  cwd: string;
  status: FlowRunStatus;
  current_step_id: Id | null;
  current_iteration: number;
  config: FlowPresetConfig;
  external_links: string[];
  skills: string[];
  instructions: string;
  /** The shared repo/diff digest computed once per run (token saving). */
  context_digest: unknown | null;
  metrics: Partial<FlowRunMetrics>;
  summary_markdown: string | null;
  comparison: ComparisonMetric[] | null;
  error_message: string | null;
  created_by: string;
  created_at: string;
  updated_at: string;
  finished_at: string | null;
  /** The blueprint's goal; null until planned (and on older runs). */
  goal: string | null;
  pull_requests: FlowPullRequest[];
  /** Each lens reviewer's own score per review round (an opinion; absent on older daemons). */
  review_scores?: ReviewScore[];
  /** The request's images and PDFs (absent on older daemons); bytes at `GET /thread-flows/{run_id}/attachments/{n}`. */
  attachments?: FlowAttachment[];
}

/** A file the person attached to a flow's request. */
export interface FlowAttachment {
  name: string;
  mime: string;
  bytes: number;
  sha256: string;
  path: string;
}

/** A lens reviewer's 0–10 score of the change in one round (10 = nothing to fix); null when it gave none. */
export interface ReviewScore {
  round: number;
  lens: string;
  score: number | null;
  note: string;
}

export interface FlowPullRequest {
  task_ids?: Id[];
  /** The repository's folder in a run over several repositories; absent when the flow folder is inside the repository. */
  repo?: string;
  repo_id: Id;
  number: number;
  url: string;
  branch: string;
  title: string;
  created_at: string;
}

/** `POST /thread-flows/{run_id}/pull-request`: preview with `dry_run`, else create. */
export interface FlowPullRequestReq {
  task_ids?: Id[];
  recheck_command?: string;
  dry_run?: boolean;
  title?: string;
  description?: string;
  target_branch?: string;
  draft?: boolean;
  /** The HEAD the preview showed; creation is refused (409) when it moved. */
  head?: string;
  /** The repository's folder in a run over several repositories (required there). */
  repo?: string;
}

export interface MissingTaskDependency {
  task_id: string;
  task_title: string;
  missing_dep_id: string;
  missing_dep_title: string;
  reason: string;
}

export interface FlowPrSubsetFields {
  selected_task_ids?: string[];
  excluded_task_ids?: string[];
  missing_dependencies?: MissingTaskDependency[];
  subset_error?: string | null;
  stale_claims?: string[];
  proven_claims?: string[];
  derived_recheck_commands?: string[];
}

/** What a run's pull request would hold; nothing is sent for it. */
export interface FlowPullRequestPreview extends FlowPrSubsetFields {
  /** The repository's folder (`""` when the flow folder is inside it) and every repository the run wrote to. */
  repo?: string;
  repos?: string[];
  /** null when the folder's repository is not registered in Otto. */
  repo_id: Id | null;
  repository: string | null;
  target_branch: string;
  /** `flow/<slug>`, cut from the checkout's HEAD. */
  branch: string;
  commit_message: string;
  title: string;
  description: string;
  draft: boolean;
  files: string[];
  /** `"<sha> <subject>"`: HEAD's commits the target lacks; they ride along. */
  commits_ahead: string[];
  /** Changed files that had uncommitted edits before the run: they refuse creation. */
  blocked_files: string[];
  /** The checkout's HEAD the branch is cut from. */
  head: string;
  /** The target is neither on origin nor local: creation is refused. */
  target_missing: boolean;
}

export interface ThreadFlowStep {
  id: Id;
  run_id: Id;
  step_key: string;
  title: string;
  step_order: number;
  status: FlowStepStatus;
  delegated_to_ai: boolean;
  iteration: number;
  budget_secs: number;
  active_secs: number;
  lock_wait_secs: number;
  output_summary: string | null;
  started_at: string | null;
  finished_at: string | null;
}

export interface SkillCheckResult {
  /** Skill or eval name. */
  skill: string;
  kind?: 'skill' | 'eval' | string;
  passed: boolean | null;
  detail?: string | null;
}

export interface ThreadFlowTask {
  /** Prerequisite task IDs that must integrate before this task starts. */
  depends_on?: Id[];
  id: Id;
  run_id: Id;
  seq: number;
  title: string;
  description: string;
  owned_files: string[];
  status: FlowTaskStatus;
  assigned_provider: string | null;
  assigned_model: string | null;
  assigned_session_id: Id | null;
  worktree_path: string | null;
  required_skills: string[];
  skill_checks: SkillCheckResult[];
  review_notes: string | null;
  fix_attempts: number;
  tokens_used: number;
  created_at: string;
  updated_at: string;
  /** Blueprint notes and read-first files for this task. */
  context: string;
  /** Moonshot bets only. */
  bet: FlowTaskBet | null;
  /** The service the task belongs to, or its feature slice ('' when the plan gave none). */
  group: string;
}

export interface FlowTaskBet {
  hypothesis: string;
  expected: string;
  cost: string;
  kill_if: string;
  measured: number | null;
  kept: boolean | null;
  note: string;
}

export interface FlowCheckMetric {
  name: string;
  baseline: number | null;
  target: number;
  unit: string;
  direction: 'lower' | 'higher';
  best: number | null;
}

export interface ReplayBaselineFingerprint {
  manifest_digest: string;
  baseline_revision: string;
  cases_digest?: string;
}

export interface EvidenceBinding {
  revision?: string;
  inputs_digest: string;
  replay_baseline?: ReplayBaselineFingerprint;
}

export interface FlowCheckEvidence {
  /** Verification inputs and integrated revision used to detect stale results. */
  binding?: EvidenceBinding;
  /** 0 on an agent-verified check: its task's own verification before integration. */
  round: number;
  kind: FlowEvidenceKind;
  passed: boolean;
  summary: string;
  command: string | null;
  exit_code: number | null;
  /** At most 2 KiB. */
  output_tail: string;
  value: number | null;
  /** Names in the evidence store; round 0 (a task's own verification) names them `folder/name`. */
  files: string[];
  session_id: Id | null;
  at: string;
  /** An `api` check with requests: the daemon's run (absent otherwise). */
  api?: FlowApiCheckRun;
}

export interface FlowCheckTriage {
  why: string;
  to_fix: string;
  effort: FlowCheckEffort;
  risk: string;
}

export interface FlowCheckDecision {
  decision: FlowCheckDecisionKind;
  note: string;
  by: Id;
  at: string;
}

/** One falsifiable statement about the result, verified with evidence. */
export interface ThreadFlowCheck {
  id: Id;
  run_id: Id;
  seq: number;
  title: string;
  detail: string;
  kind: FlowCheckKind;
  priority: FlowCheckPriority;
  command: string | null;
  how: string;
  expect: string;
  metric: FlowCheckMetric | null;
  /** An `api` check's requests, run by the daemon through the API client. */
  requests: FlowCheckRequest[];
  /** The verification ladder's rung (defaults from `kind` when a request leaves it out). */
  method: FlowCheckMethod;
  /** `plan`, `skill:<name>`, `review`, `user`, `preset` (a preset's standing check; a plan's not-relevant mark has `decision.by` `plan`) or `record` (the Record step's replay checks). */
  source: string;
  task_ids: Id[];
  status: FlowCheckStatus;
  attempts: number;
  rounds_allowed: number;
  /** Failed on the untouched baseline. */
  preexisting: boolean;
  /** The last three rounds. */
  evidence: FlowCheckEvidence[];
  triage: FlowCheckTriage | null;
  decision: FlowCheckDecision | null;
  created_at: string;
  updated_at: string;
}

export interface ThreadFlowQuestion {
  id: Id;
  run_id: Id;
  task_id: Id | null;
  step_key: string | null;
  question: string;
  context: string;
  options: string[];
  status: FlowQuestionStatus;
  answer: string | null;
  answered_by: string | null;
  blocking: boolean;
  created_at: string;
  answered_at: string | null;
}

export interface ThreadFlowFinding {
  id: Id;
  run_id: Id;
  round: number;
  lens: string;
  severity: FlowFindingSeverity;
  title: string;
  file_path: string;
  line_start: number | null;
  symbol: string | null;
  claim: string;
  evidence: string;
  fingerprint: string;
  duplicate_of: Id | null;
  status: FlowFindingStatus;
  verifier_note: string | null;
  assigned_task_id: Id | null;
  reviewer_session_id: Id | null;
  fixer_session_id: Id | null;
  created_at: string;
  updated_at: string;
  /** Security triage: confirmed / questionable / dismissed (absent on other runs). */
  verdict?: SecurityVerdict | null;
  meta?: SecurityFindingMeta & {
    reproduced?: boolean;
    repro_command?: string;
    repro_exit_code?: number;
  };
}

export interface ThreadFlowAgent {
  id: Id;
  run_id: Id;
  role: FlowAgentRole;
  label: string;
  provider: string;
  model: string | null;
  session_id: Id | null;
  task_id: Id | null;
  lens: string | null;
  worktree_path: string | null;
  status: FlowAgentStatus;
  activity: string;
  budget_secs: number;
  active_secs: number;
  lock_wait_secs: number;
  tokens_in: number;
  tokens_out: number;
  tokens_cached: number;
  last_heartbeat_at: string;
  started_at: string;
  finished_at: string | null;
}

/** `GET /thread-flows/{id}`, `POST …/start`, `POST …/control`. */
export interface FlowRunSnapshot {
  run: ThreadFlowRun;
  steps: ThreadFlowStep[];
  tasks: ThreadFlowTask[];
  questions: ThreadFlowQuestion[];
  findings: ThreadFlowFinding[];
  agents: ThreadFlowAgent[];
  checks: ThreadFlowCheck[];
}

export interface CreateFlowPresetReq {
  workspace_id?: Id | null;
  name: string;
  description: string;
  category: FlowCategory;
  icon?: string;
  shortcut?: string | null;
  config: FlowPresetConfig;
}
export type UpdateFlowPresetReq = Partial<CreateFlowPresetReq>;
export interface DeleteFlowPresetResp {
  deleted: boolean;
  reset_builtin: boolean;
}

export interface StartThreadFlowReq {
  preset_id: string;
  root_session_id?: Id | null;
  title?: string | null;
  prompt: string;
  cwd: string;
  skills?: string[];
  external_links?: string[];
  instructions?: string;
  config_override?: Partial<FlowPresetConfig>;
  /** Images (PNG, JPEG, GIF, WebP) and PDFs: at most 6, 20 MiB in all. Every fresh agent thread gets them. */
  attachments?: PromptImage[];
}

export type FlowControlAction = 'pause' | 'resume' | 'cancel' | 'skip_step';
export interface FlowControlReq {
  action: FlowControlAction;
  step_key?: string;
  reason?: string;
  adopt_reply?: boolean;
}

export interface AnswerFlowQuestionReq {
  /** Optional when `dismiss` is true. */
  answer?: string;
  dismiss?: boolean;
}

export interface UpdateFlowTaskReq {
  status?: FlowTaskStatus;
  review_notes?: string | null;
  skill_checks?: SkillCheckResult[];
}

export interface AddFlowCheckReq {
  title: string;
  detail?: string;
  kind: FlowCheckKind;
  priority: FlowCheckPriority;
  command?: string | null;
  how?: string;
  expect?: string;
  metric?: FlowCheckMetric | null;
  requests?: FlowCheckRequest[];
  /** Defaults from `kind`. */
  method?: FlowCheckMethod;
  task_ids?: Id[];
}

/** Editing title, detail, kind, command, how, expect or metric resets the check to pending. */
export interface UpdateFlowCheckReq extends Partial<AddFlowCheckReq> {
  /** Only `not_relevant`, or `pending` to reopen. */
  status?: 'not_relevant' | 'pending';
  /** On a check that needs a decision, or an open `human` check (`passed` / `fails` are human only; `fails` needs a note). */
  decision?: FlowCheckDecisionKind;
  note?: string;
}

export interface ReportFlowFindingReq {
  /** Re-report (update) an existing finding. */
  id?: string;
  round?: number;
  lens: string;
  severity: FlowFindingSeverity;
  title: string;
  file_path?: string;
  line_start?: number | null;
  symbol?: string | null;
  claim: string;
  evidence?: string;
  reviewer_session_id?: Id | null;
}

export interface UpdateFlowFindingReq {
  status: FlowFindingStatus;
  verifier_note?: string | null;
  assigned_task_id?: Id | null;
  duplicate_of?: Id | null;
}

export interface HeavyLockHolder {
  lease_id: string;
  run_id: Id;
  agent_id: string;
  command_label: string;
  acquired_at: string;
}
export interface HeavyLockWaiter {
  run_id: Id;
  agent_id: string;
  command_label: string;
  enqueued_at: string;
}
export interface HeavyLockStatus {
  holder: HeavyLockHolder | null;
  queue_depth: number;
  waiting: HeavyLockWaiter[];
}

export type ThreadFlowEventKind = 'run' | 'step' | 'task' | 'question' | 'finding' | 'agent' | 'check' | 'metrics' | 'summary';
