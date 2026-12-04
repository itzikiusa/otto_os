// Thread Flows (v0.7.7): Otto's multi-agent orchestrator inside Threads.
// Mirrors crates/otto-flows (docs/contracts/api.md "Thread Flows", ws.md
// `thread_flow_updated`). DB `*_json` columns travel without the suffix.
import type { Id } from './core';

export type FlowCategory = 'feature' | 'performance' | 'review' | 'testing' | 'debugging' | 'refactor' | 'security' | 'docs' | 'release' | 'custom';
export type FlowStepKind =
  | 'plan' | 'plan_review' | 'scan' | 'task_list' | 'implement' | 'task_review' | 'summary'
  | 'full_review' | 'verify_findings' | 'fix_loop' | 'final_summary' | 'verify_gate';
export type FlowRole = 'planner' | 'plan_reviewer' | 'implementer' | 'task_reviewer' | 'lens_reviewer' | 'skeptic' | 'fixer' | 'summarizer';
export type FlowAgentRole = 'conductor' | 'planner' | 'plan_reviewer' | 'scanner' | 'implementer' | 'task_reviewer' | 'lens_reviewer' | 'skeptic' | 'fixer' | 'summarizer';
export type FlowSessionMode = 'new' | 'reuse';

export type FlowRunStatus = 'queued' | 'running' | 'waiting_input' | 'paused' | 'completed' | 'failed' | 'cancelled';
export type FlowStepStatus = 'pending' | 'running' | 'waiting_input' | 'completed' | 'skipped' | 'failed';
export type FlowTaskStatus = 'pending' | 'in_progress' | 'needs_input' | 'ready_for_review' | 'in_review' | 'needs_fixes' | 'done' | 'skipped';
export type FlowQuestionStatus = 'open' | 'answered_user' | 'answered_ai' | 'dismissed';
export type FlowFindingSeverity = 'blocker' | 'major' | 'minor' | 'note';
export type FlowFindingStatus = 'unverified' | 'verified' | 'refuted' | 'deduped' | 'assigned' | 'fixed' | 'reverified';
export type FlowAgentStatus = 'queued' | 'running' | 'waiting_lock' | 'waiting_input' | 'stalled' | 'done' | 'failed' | 'cancelled';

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
  skills: string[];
  instructions: string;
}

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

export interface ThreadFlowRun {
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

export type ThreadFlowEventKind = 'run' | 'step' | 'task' | 'question' | 'finding' | 'agent' | 'metrics' | 'summary';
