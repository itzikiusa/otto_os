// Thread Flow insights, verification and plan changes.
import type { FlowAgentRole } from './thread-flows';

export interface FlowWorkspaceQuery {
  workspace_id?: string;
}

export interface FlowLineAttributionQuery extends FlowWorkspaceQuery {
  file?: string;
  line?: number;
}

export interface FlowReproReq {
  round?: number;
}

export interface DeferCheckReq {
  reason: string;
  followup_ref?: string;
}

export interface ContestVerdictReq {
  target_kind: 'finding' | 'check';
  target_id: string;
  counterexample: string;
  expected_outcome?: string;
  command_or_input?: string;
}

export interface DirectionChangePreviewReq {
  summary?: string;
  changed_files?: string[];
  changed_task_ids?: string[];
  changed_check_ids?: string[];
}

export interface ReplacementTaskSpec {
  title: string;
  description?: string;
  owned_files?: string[];
  depends_on?: string[];
  group?: string;
}

export interface ScopedReplanReq {
  withdrawn_task_id: string;
  reason: string;
  replacement_tasks?: ReplacementTaskSpec[];
}

export interface AgentTimeBreakdown {
  agent_id: string;
  label: string;
  role: FlowAgentRole;
  active_secs: number;
  queue_wait_secs: number;
}

export interface CriticalPathNode {
  task_id: string;
  seq: number;
  title: string;
  status: string;
  depth: number;
  remaining_downstream: number;
  eligible_to_resume: boolean;
  blocked_by: string[];
}

export interface CriticalPathReport {
  chain: CriticalPathNode[];
  chain_length: number;
  total_tasks: number;
  eligible_task_ids: string[];
  blocked_task_ids: string[];
  bottleneck_task_id: string | null;
  checkpoint_revision: string | null;
}

export interface DiskProvisionEstimate {
  repo_working_bytes: number;
  estimated_per_worktree_bytes: number;
  planned_worktrees: number;
  peak_bytes: number;
  free_disk_bytes: number;
  min_free_disk_bytes: number;
  within_budget: boolean;
  recommended_max_worktrees: number;
  warning: string | null;
}

export interface CapacityConstraint {
  code: string;
  label: string;
  detail: string;
  affected_tasks: number;
}

export interface CapacityUtilizationReport {
  configured_parallel_agents: number;
  configured_worktrees: number;
  effective_concurrency: number;
  active_workers: number;
  idle_slots: number;
  ready_queued_tasks: number;
  blocked_by_dependencies: number;
  reasons: CapacityConstraint[];
}

export type FindingEvidenceTier = 'independently_reproduced' | 'speculative';

export interface ClassifiedFinding {
  finding_id: string;
  title: string;
  severity: string;
  status: string;
  tier: FindingEvidenceTier;
  reason: string;
}

export interface FindingEvidencePartition {
  reproduced: ClassifiedFinding[];
  speculative: ClassifiedFinding[];
  reproduced_count: number;
  speculative_count: number;
}

export interface ChecklistProvenanceEntry {
  check_id: string;
  check_title: string;
  question_id: string;
  question_text: string;
  answer_text: string;
  answered_by: string;
  answered_at: string;
  change_kind: string;
  diff_summary: string;
}

export interface ScopedReplanResult {
  withdrawn_task_id: string;
  reason: string;
  affected_task_ids: string[];
  preserved_task_ids: string[];
  added_task_ids: string[];
  superseded_plan_version: number;
  checkpoint_revision: string | null;
}

export interface InvalidatedTaskPreview {
  task_id: string;
  seq: number;
  title: string;
  status: string;
  reason: string;
  direct: boolean;
}

export interface DirectionChangePreview {
  summary: string;
  invalidated_completed_tasks: InvalidatedTaskPreview[];
  invalidated_pending_tasks: InvalidatedTaskPreview[];
  preserved_completed_tasks: string[];
  invalidated_check_ids: string[];
  preserved_check_ids: string[];
  estimated_rework_tokens: number;
  checkpoint_revision: string | null;
}

export interface CauseCluster {
  cause_key: string;
  canonical_finding_id: string;
  canonical_title: string;
  file_path: string;
  symbol: string | null;
  duplicate_finding_ids: string[];
  lenses: string[];
  total_leads: number;
}

export interface VerdictContestation {
  id: string;
  target_kind: 'finding' | 'check';
  target_id: string;
  prior_verdict: string;
  new_status: string;
  reviewer_id: string;
  counterexample: string;
  expected_outcome: string;
  command_or_input: string | null;
  checkpoint_revision: string | null;
  created_at: string;
}

export interface PassMarginalYield {
  round: number;
  raw_findings: number;
  newly_confirmed: number;
  deduped: number;
  refuted: number;
  cumulative_confirmed: number;
  marginal_yield_pct: number;
  diminishing_returns: boolean;
}

export interface StartupVarianceReport {
  metric_name: string;
  sample_count: number;
  cold_first_ms: number;
  steady_median_ms: number;
  startup_ratio: number;
  overall_cv_pct: number;
  steady_cv_pct: number;
  dominated_by_startup_variance: boolean;
  recommendation: string;
}

export interface ExcludedReplaySample {
  index: number;
  baseline_ms: number;
  candidate_ms: number;
  reason: string;
}

export interface ReplayExclusionImpact {
  total_samples: number;
  excluded_count: number;
  speedup_all_samples: number;
  speedup_included_only: number;
  delta_speedup: number;
  delta_pct: number;
  target_speedup: number | null;
  changes_verdict: boolean;
  excluded: ExcludedReplaySample[];
}

export interface ResourceUsagePoint {
  ram_used_pct: number;
  cpu_load_pct: number;
  free_disk_gb: number;
  tokens_total: number;
}

export interface SpeedupResourceComparison {
  metric_name: string;
  baseline_value: number | null;
  current_value: number | null;
  target_value: number | null;
  speedup_ratio: number | null;
  target_speedup_ratio: number | null;
  target_met: boolean;
  baseline_resources: ResourceUsagePoint | null;
  after_resources: ResourceUsagePoint | null;
  ram_delta_pct: number | null;
  cpu_delta_pct: number | null;
  disk_delta_gb: number | null;
  resource_regression_warning: string | null;
}

export interface MinimalReproBundle {
  id: string;
  run_id: string;
  check_id: string;
  check_title: string;
  round: number;
  revision: string | null;
  command: string;
  exit_code: number | null;
  failing_excerpt: string;
  repro_script: string;
  artifact_path: string;
  created_at: string;
}

export interface ChangedBranchLocation {
  file: string;
  line: number;
  kind: string;
  snippet: string;
  exercised: boolean;
}

export interface ChangedBranchCoverage {
  total_changed_branches: number;
  exercised_branches: number;
  unexercised_branches: number;
  coverage_pct: number;
  branches: ChangedBranchLocation[];
}

export interface CheckBranchCoverageReport {
  check_id: string;
  check_title: string;
  revision: string | null;
  coverage: ChangedBranchCoverage;
}

export interface LineAttribution {
  file: string;
  line: number | null;
  task_id: string;
  task_seq: number;
  task_title: string;
  worker_session_id: string | null;
  worker_provider: string | null;
  worker_model: string | null;
  integration_seq: number;
  revision: string | null;
}

export interface CriterionDeferral {
  check_id: string;
  check_title: string;
  deferred_by: string;
  reason: string;
  followup_ref: string | null;
  checkpoint_revision: string | null;
  deferred_at: string;
}

export interface StepTimeBreakdown {
  step_key: string;
  title: string;
  active_secs: number;
  queue_wait_secs: number;
  lock_wait_secs?: number;
  scheduler_queue_secs?: number;
  active_pct: number;
}

export interface TimeBreakdownReport {
  active_agent_secs: number;
  queue_wait_secs: number;
  lock_wait_secs?: number;
  scheduler_queue_secs?: number;
  scheduler_queue_ms?: number;
  total_accounted_secs: number;
  active_pct: number;
  queue_pct: number;
  wall_clock_secs: number;
  by_step: StepTimeBreakdown[];
}

export interface CriterionRetryCost {
  check_id: string;
  check_title: string;
  total_attempts: number;
  retry_attempts: number;
  failed_rounds: number;
  estimated_retry_tokens: number;
  share_of_retry_cost_pct: number;
  status: string;
  shared_task_tokens?: boolean;
}

export interface TaskSplitSuggestion {
  hotspot_file: string;
  block_count: number;
  affected_task_ids: string[];
  affected_task_titles: string[];
  suggested_splits: string[];
  rationale: string;
}

export interface PlanRevision {
  version: number;
  superseded_at: string;
  reason: string;
  goal: string | null;
  revision_stamp: string | null;
  tasks: { id: string; seq: number; title: string; owned_files: string[]; depends_on: string[]; status: string }[];
  checklist_titles: string[];
}

export interface ReplayCommandVersion {
  check_id: string;
  version: number;
  command: string;
  command_sha256: string;
  edited_by: string;
  reason: string;
  invalidated_rounds: number[];
  edited_at: string;
}

export interface RetryStaggerSlot {
  worker_key: string;
  worker_index: number;
  attempt: number;
  base_delay_ms: number;
  stagger_offset_ms: number;
  jitter_ms: number;
  total_delay_ms: number;
  scheduled_at: string;
}

export interface RetryStaggerSchedule {
  attempt: number;
  min_gap_ms: number;
  slots: RetryStaggerSlot[];
}

export interface SanitizedCompactReport {
  run_id: string;
  title: string;
  status: string;
  revision: string | null;
  redacted_usernames_count: number;
  tasks_done: number;
  tasks_total: number;
  checks_passed: number;
  checks_total: number;
  active_agent_secs: number;
  queue_wait_secs: number;
  markdown: string;
  generated_at: string;
}

export interface FlowInsightsReport {
  run_id: string;
  checkpoint_revision: string | null;
  critical_path: CriticalPathReport;
  disk_estimate: DiskProvisionEstimate | null;
  capacity: CapacityUtilizationReport;
  findings_partition: FindingEvidencePartition;
  checklist_provenance: ChecklistProvenanceEntry[];
  cause_clusters: CauseCluster[];
  verdict_contestations: VerdictContestation[];
  pass_marginal_yield: PassMarginalYield[];
  speedup_resources: SpeedupResourceComparison | null;
  minimal_repros: MinimalReproBundle[];
  line_attribution: LineAttribution[];
  deferred_criteria: CriterionDeferral[];
  time_breakdown: TimeBreakdownReport & { by_agent: AgentTimeBreakdown[] };
  verification_retry_costs: CriterionRetryCost[];
  task_split_suggestions: TaskSplitSuggestion[];
  superseded_plans: PlanRevision[];
  replay_command_versions: ReplayCommandVersion[];
  retry_stagger: RetryStaggerSchedule | null;
  startup_variance?: StartupVarianceReport[];
  replay_exclusions?: ReplayExclusionImpact[];
  branch_coverage?: CheckBranchCoverageReport[];
}
