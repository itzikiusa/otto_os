// Thread Flows (v0.7.7): Otto's multi-agent orchestrator inside Threads.
// Mirrors crates/otto-flows (docs/contracts/api.md "Thread Flows", ws.md
// `thread_flow_updated`). DB `*_json` columns travel without the suffix.
import type { Id } from './core';
import type { FlowPermission } from './thread-flow-permission';
import type { SecurityFindingMeta, SecurityRunConfig, SecurityVerdict } from './security-review';
import type { TurnTokenUsage } from './agent-runtime/events';
import type { PromptImage } from './agent-runtime/sessions';

import type { AnswerFlowWaitReq, FlowPlanChange, FlowPlanRepo, FlowWait, FlowWaitAnswer, FlowWaitKind, FlowWaitWord } from './thread-flow-waits';

export type { FlowPermission };
export type { AnswerFlowWaitReq, FlowPlanChange, FlowPlanRepo, FlowWait, FlowWaitAnswer, FlowWaitKind, FlowWaitWord };
export type FlowCategory = 'feature' | 'performance' | 'review' | 'testing' | 'debugging' | 'refactor' | 'security' | 'docs' | 'release' | 'custom';
export type FlowStepKind =
  | 'plan' | 'plan_review' | 'scan' | 'task_list' | 'implement' | 'task_review' | 'summary'
  | 'full_review' | 'verify_findings' | 'fix_loop' | 'final_summary' | 'verify_gate';
/** `verifier` runs as a skeptic agent; an empty pick falls back to `skeptic`. */
export type FlowRole = 'planner' | 'plan_reviewer' | 'implementer' | 'task_reviewer' | 'lens_reviewer' | 'skeptic' | 'fixer' | 'summarizer' | 'verifier' | 'scanner' | 'collector';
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
  /** The person's own subscription account; none = the default login. */
  account_id?: string | null;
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
  /** Otto runs command checks itself, sandboxed like a session (default false: opt-in). */
  checks_run_by_daemon?: boolean;
  /** The plan names the other repositories that must change (default false; a Factory item: true). */
  planner_picks_repos?: boolean;
  /** quick | standard | deep (default standard). */
  depth?: FlowDepth;
  /** How long a turn of a role is expected to take, in seconds; null or 0 = unknown. It ends nothing. */
  turn_budgets?: Partial<Record<'planner' | 'plan_reviewer' | 'builder' | 'verifier' | 'reviewer' | 'summary', number | null>>;
  /** Wall-time budget in seconds; null or 0 = none. */
  run_budget_secs?: number | null;
  /** Fresh-token budget (uncached input + output); null or 0 = none. */
  run_budget_tokens?: number | null;
  /** Seconds a blocking question waits before the lead answers; null or 0 = waits for the person (default). */
  question_auto_answer_secs?: number | null;
  /** Checks one task may carry; null = the depth's default (2 / 4 / 8). */
  max_checks_per_task?: number | null;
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
  /** Seconds the run worked (waiting on a person, paused and parked time excluded). */
  wall_secs?: number;
  /** Times the run budget parked the run; each Resume grants one more. */
  budget_hits?: number;
  /** `wall_secs` at the last budget hit; the next cap is this plus one budget. */
  budget_base_wall_secs?: number | null;
  /** Fresh tokens at the last budget hit; the next cap is this plus one budget. */
  budget_base_tokens?: number | null;
  /** The budget (the first is 1) whose near end the run has told. */
  budget_near?: number;
  /** How long the run is expected to work, when no budget says how long it may. */
  expected_secs?: number | null;
  /** The run has told that it works longer than that. Nothing paused. */
  expected_passed?: boolean;
  /** What the settled agents used, per step and role. */
  spent?: FlowSpend[];
  /** Agents whose turn reached its role's budget (only older builds wrote it). */
  budget_exhausted_agents?: Id[];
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
  /** A stopped run's deterministic result (failed, cancelled, paused); absent on older daemons. */
  outcome?: FlowOutcome | null;
  /** The run's own local branch (`otto/flow-<short id>` unless the start request named one). Null for read-only runs and runs from before own branches (they worked in the checkout). */
  branch?: string | null;
  /** The branch the run's branch was cut from; null for a detached HEAD or an explicit commit. */
  base_branch?: string | null;
  /** The commit the run's branch was cut from. */
  base_sha?: string | null;
  /** The flow folder inside the run's own worktree; null once removed (the branch stays). */
  worktree_path?: string | null;
  /** One entry per repository the run has a branch in. */
  branches?: FlowBranch[];
  /** E.g. the checkout's uncommitted changes were not included. */
  branch_notice?: string | null;
  /** The agents' permission requests, oldest first (absent on older daemons). */
  permissions?: FlowPermission[];
  /** What the run waits for now, and what was decided about it before (absent on older daemons). */
  waits?: FlowWait[];
  /** Every change to the plan while the run was open, oldest first. */
  plan_changes?: FlowPlanChange[];
}

/** A repository's branch of an own-branch run. */
export interface FlowBranch {
  /** The repository's folder in the flow folder; '' when the flow folder is inside it. */
  repo: string;
  branch: string;
  base_branch: string | null;
  base_sha: string;
  /** The person's checkout (the repository's root). */
  checkout: string;
  worktree_path: string | null;
  /** Why the plan added it; null for the repository a person picked. */
  reason?: string | null;
}

/** `POST /thread-flows/{run_id}/apply`. */
export interface FlowApplyReq {
  dry_run?: boolean;
  repo?: string;
}

export type FlowApplyMode = 'up_to_date' | 'fast_forward' | 'merge';

export interface FlowApplyResult {
  repo: string;
  branch: string;
  checkout: string;
  checkout_branch: string | null;
  mode: FlowApplyMode;
  files: string[];
  /** Why applying is refused (dry runs; a real apply answers 409). */
  blocked: string | null;
  applied: boolean;
  head: string;
}

export type FlowDepth = 'quick' | 'standard' | 'deep';

/** What a stopped run leaves: written from the store, no agent needed. */
export interface FlowOutcome {
  kind: 'failed' | 'paused' | 'cancelled' | 'budget' | 'completed';
  reason: string;
  next_action: string;
  /** What Resume does; empty when the run cannot be resumed. */
  resume: string;
  recoverable: boolean;
  tasks: FlowTaskOutcome[];
  files_changed: string[];
  checks_passed: number;
  checks_failed: number;
  checks_pending: number;
  findings_open: number;
  /** Standing, and accepted by a person as known issues. */
  findings_accepted?: number;
  findings_fixed: number;
  work_paths: string[];
  lock_waits: { label: string; secs: number }[];
  written_by: 'deterministic' | 'agent';
  at: string | null;
}

export interface FlowTaskOutcome {
  task_id: Id;
  seq: number;
  title: string;
  state: 'integrated' | 'built' | 'running' | 'failed' | 'not_started' | 'skipped';
  detail: string;
  fix_rounds_used: number;
  fix_round_cap: number;
  budget_exhausted: boolean;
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
  /** The repository's folder in a run over several repositories; absent when the flow folder is inside the repository. */
  repo?: string;
  repo_id: Id;
  number: number;
  url: string;
  branch: string;
  title: string;
  /** Opened as a draft; Otto does not follow it afterwards. */
  draft?: boolean;
  created_at: string;
}

/** `POST /thread-flows/{run_id}/pull-request`: preview with `dry_run`, else create. */
export interface FlowPullRequestReq {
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

/** What a run's pull request would hold; nothing is sent for it. */
export interface FlowPullRequestPreview {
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
  /** The command that shows a failure; Otto compares it with the task's base commit. */
  command?: string | null;
}

export interface ThreadFlowTask {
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

export interface FlowCheckEvidence {
  /** 0 on an agent-verified check: its task's own verification before integration. */
  round: number;
  kind: FlowEvidenceKind;
  passed: boolean;
  summary: string;
  command: string | null;
  exit_code: number | null;
  /** At most 2 KiB from an agent's run; 8 KiB (head and tail, redacted) from Otto's. */
  output_tail: string;
  value: number | null;
  /** Names in the evidence store; round 0 (a task's own verification) names them `folder/name`. */
  files: string[];
  session_id: Id | null;
  at: string;
  /** An `api` check with requests: the daemon's run (absent otherwise). */
  api?: FlowApiCheckRun;
  /** Who ran the command; rows from before Otto's runner read `agent`. */
  run_by?: FlowCheckRunBy;
  /** Otto's run: wall-clock seconds, lock wait excluded. */
  duration_secs?: number | null;
  /** Otto's run: seconds waited for the heavy-command lock. */
  lock_wait_secs?: number | null;
  /** Otto's run hit its time limit and was killed. */
  timed_out?: boolean;
  /** What Otto's sandboxed run lacked ("network access"); the person decides. */
  blocked?: string | null;
}

export type FlowCheckRunBy = 'otto' | 'agent';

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
  /** How long its command should take, and why, by the plan. */
  expected_secs?: number | null;
  expected_why?: string | null;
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
  /** The asker's recommended answer (absent on older daemons). */
  recommended?: string | null;
  /** When the lead answers with `recommended` if no person has; null = waits for you. */
  auto_answer_at?: string | null;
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
  meta?: SecurityFindingMeta;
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
  /** The agent's newest message this turn (redacted, ≤ 400 chars). */
  last_message?: string | null;
  /** When the agent last produced anything (timeline change or output). */
  last_activity_at?: string | null;
  /** Seconds without progress; shown as "Quiet for Nm" from 240 s. */
  quiet_secs?: number;
  /** The settled turn's usage as its provider reported it. */
  usage?: TurnTokenUsage | null;
  /** The step it worked for (absent on older rows). */
  step_id?: Id | null;
  /** What its conversation began with: nothing but its prompt, its own
   *  session that went on, or a copy of one that had read the shared files. */
  began?: 'fresh' | 'continued' | 'forked' | null;
}

/** What the agents of one step and role used. */
export interface FlowSpend {
  step_id: Id | null;
  role: FlowAgentRole;
  agents: number;
  /** Input that no cache served or kept. */
  fresh_input: number;
  cache_write: number;
  /** The part of `cache_write` kept for an hour. */
  cache_write_1h: number;
  cache_read: number;
  output: number;
  /** Requests to the model, of the agents whose provider reports them. */
  model_calls: number;
  /** The first request's input, summed over those agents. */
  first_context: number;
  /** The largest input of one request. */
  peak_context: number;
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
  /** The run's branch name (suffixed when taken); defaults to `otto/flow-<short run id>`. Ignored for read-only flows. */
  branch?: string | null;
  /** The commit-ish the run's branch starts from; defaults to the checkout's HEAD. */
  base?: string | null;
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
