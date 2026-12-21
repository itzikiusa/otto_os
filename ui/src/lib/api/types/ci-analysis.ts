// CI investigation, failure analysis and provenance response types.
import type { GhaRate } from './gha';

/** Mirrors `crates/otto-gha/src/diagnose.rs` `GhaDiagnoseAnnotation`. */
export interface GhaDiagnoseAnnotation {
  level: 'failure' | 'warning' | 'notice' | string;
  path: string;
  start_line: number;
  end_line: number;
  title?: string;
  message: string;
  raw_details?: string;
}

/** Mirrors `crates/otto-gha/src/diagnose.rs` `InvestigationGuard`. */
export interface InvestigationGuard {
  mode: 'read_only';
  allow_checkout_mutation: boolean;
  allow_pr_publish: boolean;
  requires_approval_for_repro: boolean;
}

/** Mirrors `GET /gha/connections/{id}/diagnose` (`crates/otto-gha/src/diagnose.rs`). */
export interface GhaDiagnoseContext {
  provider: 'github_actions';
  packet_digest: string;
  repo: string;
  remote: string;
  workflow_id: number;
  workflow_name: string;
  workflow_path: string;
  run_id: number;
  run_number: number;
  run_attempt: number;
  event: string;
  display_title: string;
  head_sha: string;
  head_branch?: string;
  actor?: string;
  job_id: number;
  job_name: string;
  job_status: string;
  job_conclusion?: string;
  job_html_url: string;
  runner_labels: string[];
  steps: string[];
  failed_step?: string;
  failed_command?: string;
  log: string;
  log_source: 'step' | 'job' | 'pending';
  log_lines_dropped: number;
  annotations: GhaDiagnoseAnnotation[];
  annotations_truncated: boolean;
  workflow_excerpt?: string;
  workflow_truncated: boolean;
  redacted: number;
  guard: InvestigationGuard;
}

export type FailureRole = 'origin' | 'independent' | 'cascade_failed' | 'cascade_skipped' | 'cascade_canceled';
export type FailureCategory = 'shared_setup' | 'test_failure' | 'build_failure' | 'infrastructure' | 'unknown';

export interface MatrixVariantRef {
  job_id: string;
  job_name: string;
  matrix_label: string;
  conclusion: string;
  completed_at_ms?: number;
}

export interface ActionableFailureGroup {
  group_id: string;
  node_key: string;
  node_name: string;
  role: FailureRole;
  category: FailureCategory;
  signature: string;
  failed_step?: string;
  representative_job_id: string;
  representative_job_name: string;
  variants: MatrixVariantRef[];
  variant_count: number;
  total_matrix_variants: number;
  canceled_siblings: number;
  cascade_downstream_count: number;
  blocked_downstream_nodes: string[];
  common_axes: string[];
  summary: string;
}

export interface CascadeItem {
  node_key: string;
  node_name: string;
  job_id?: string;
  role: FailureRole;
  caused_by: string[];
  reason: string;
}

export interface FailureIsolation {
  total_jobs: number;
  failed_jobs: number;
  actionable_count: number;
  origin_count: number;
  independent_count: number;
  cascade_skipped_count: number;
  cascade_canceled_count: number;
  cascade_failed_count: number;
  primary_origin?: ActionableFailureGroup;
  origins: ActionableFailureGroup[];
  independent_failures: ActionableFailureGroup[];
  cascades: CascadeItem[];
  summary: string;
}

export type FailureClassification =
  | 'new_regression'
  | 'repeated_deterministic'
  | 'intermittent_flake'
  | 'insufficient_history';

export type RecommendedAction =
  | 'investigate_fix'
  | 'investigate_regression'
  | 'scoped_rerun'
  | 'inspect_logs';

export type HistoryScope = 'same_commit' | 'same_branch' | 'default_branch_baseline';
export type EquivalentOutcomeKind = 'pass' | 'same_failure' | 'other_failure' | 'skipped';

export interface EquivalentRunOutcome {
  run_id: string;
  run_number: number;
  commit_sha?: string;
  branch?: string;
  timestamp?: string;
  outcome: EquivalentOutcomeKind;
  signature_matched: boolean;
}

export interface FailureHistoryComparison {
  target_key: string;
  target_name: string;
  variant_key: string;
  signature: string;
  failed_step?: string;
  classification: FailureClassification;
  recommended_action: RecommendedAction;
  suggest_rerun: boolean;
  suppress_blind_rerun: boolean;
  scope: HistoryScope;
  compared_runs: number;
  excluded_runs: number;
  pass_count: number;
  same_failure_count: number;
  other_failure_count: number;
  consecutive_same_failures: number;
  prior_consecutive_passes: number;
  last_green_commit?: string;
  last_green_run_number?: number;
  recent_outcomes: EquivalentRunOutcome[];
  rationale: string;
  follow_up: string;
}

export interface ScopedFollowUp {
  target_key: string;
  target_name: string;
  classification: FailureClassification;
  action: RecommendedAction;
  label: string;
  detail: string;
}

export interface RunRerunAdvisory {
  overall_suggest_rerun: boolean;
  suppress_blind_rerun: boolean;
  suppress_reason?: string;
  overall_classification: FailureClassification;
  comparisons: FailureHistoryComparison[];
  scoped_follow_ups: ScopedFollowUp[];
}

export type ProvenanceProvider = 'github_actions' | 'jenkins';
export type ProvenanceStageRole = 'build' | 'promote' | 'release' | 'deploy' | 'unknown';
export type ProvenanceHopRelation = 'origin' | 'promoted_match' | 'republished_match';
export type SubstitutionKind = 'digest_mismatch' | 'missing_digest';
export type IntegrityStatus = 'verified_chain' | 'substituted' | 'unverified_digest' | 'single_origin';

export interface ProvenanceInput {
  name: string;
  value: string;
  redacted: boolean;
}

export interface ProvenanceTestSummary {
  passed: number;
  failed: number;
  skipped: number;
  total: number;
  status: string;
  source: string;
}

export interface ArtifactProvenance {
  artifact_id?: string;
  artifact_name: string;
  artifact_path?: string;
  digest?: string;
  digest_verified: boolean;
  size_bytes?: number;
  provider: ProvenanceProvider;
  pipeline_id: string;
  repo_or_job: string;
  workflow_or_pipeline: string;
  run_id: string;
  run_number: number;
  run_attempt?: number;
  source_commit_sha?: string;
  source_branch?: string;
  source_repo_url?: string;
  build_inputs: ProvenanceInput[];
  test_results?: ProvenanceTestSummary;
  produced_at?: string;
  stage_role: ProvenanceStageRole;
  html_url?: string;
}

export interface ProvenanceHop {
  relation: ProvenanceHopRelation;
  provenance: ArtifactProvenance;
}

export interface ArtifactSubstitutionAlert {
  severity: 'critical' | 'warning';
  kind: SubstitutionKind;
  artifact_name: string;
  expected_digest?: string;
  actual_digest?: string;
  provider: ProvenanceProvider;
  repo_or_job: string;
  run_number: number;
  source_commit_sha?: string;
  summary: string;
}

export interface ArtifactProvenanceChain {
  target_name: string;
  canonical_digest?: string;
  integrity_status: IntegrityStatus;
  origin: ArtifactProvenance;
  hops: ProvenanceHop[];
  substitutions: ArtifactSubstitutionAlert[];
  providers_crossed: ProvenanceProvider[];
  origin_source_verified: boolean;
}

export interface GhaAttemptRevisionBinding {
  build_id: string;
  revision: string;
  attempt: number;
}

export interface CiPipelineHighlight {
  line: number;
  kind: 'added' | 'removed';
  category: 'runner' | 'matrix' | 'condition' | 'env' | 'step' | 'config';
  text: string;
}

export interface GhaWorkflowInsights {
  skipped_jobs: {
    binding: GhaAttemptRevisionBinding;
    job_key: string;
    job_name: string;
    category: 'event_filter' | 'branch_filter' | 'path_filter' | 'upstream_failed' | 'condition_expression' | 'unknown';
    condition_expr?: string;
    reason: string;
  }[];
  pipeline_diff?: {
    binding: GhaAttemptRevisionBinding;
    last_green_revision: string;
    file_path: string;
    changed: boolean;
    added_lines: number;
    removed_lines: number;
    highlights: CiPipelineHighlight[];
  } | null;
  inherited_inputs?: {
    binding: GhaAttemptRevisionBinding;
    inputs: {
      caller_job: string;
      reusable_workflow: string;
      name: string;
      effective_value?: string | null;
      source: 'caller_override' | 'reusable_default' | 'missing_required' | 'unset_optional';
      required: boolean;
      redacted: boolean;
    }[];
    secrets_inherited: boolean;
  } | null;
  current_matrix?: {
    axes: Record<string, string[]>;
    include_count: number;
    exclude_count: number;
    max_parallel?: number | null;
  } | null;
  job_environments: Record<string, string>;
  flaky_samples: {
    case_name: string;
    runner_image: string;
    image_available: boolean;
    passed: boolean;
    revision: string;
    attempt: number;
  }[];
  workflow_inputs: Record<string, string>;
  comparable_run?: {
    run_id: number;
    run_number: number;
    event: string;
    revision: string;
    attempt: number;
    inputs: Record<string, string>;
  } | null;
  current_test_counts?: { passed: number; failed: number; skipped: number; source: string };
  test_baseline?: {
    run_id: number;
    run_number: number;
    revision: string;
    attempt: number;
    duration_ms: number;
    passed: number;
    failed: number;
    skipped: number;
    source: string;
  } | null;
  pr_watch?: {
    pr_number: number;
    pr_head_sha: string;
    merge_state: 'blocked' | 'pending' | 'ready';
    blocking_checks: {
      check_name: string;
      run_id?: number;
      check_run_id?: number;
      attempt?: number;
      revision: string;
      status: string;
      conclusion: string | null;
      blocking: boolean;
      stale_revision: boolean;
    }[];
    ignored_non_blocking: number;
    stale_checks_excluded: number;
  } | null;
  pr_required_checks_verified: boolean;
  pr_watch_status?: string;
}

export interface GhaRunAnalysisResp {
  repo: string;
  run_id: number;
  run_number: number;
  run_attempt: number;
  insights?: GhaWorkflowInsights | null;
  rate?: GhaRate;
  failure_isolation: FailureIsolation;
  rerun_advisory: RunRerunAdvisory;
}

export interface JenkinsBuildAnalysisResp {
  pipeline_diff?: {
    last_green_number: number;
    last_green_revision: string;
    current_revision: string;
    file_path: string;
    changed: boolean;
    added_lines: number;
    removed_lines: number;
    highlights: CiPipelineHighlight[];
  } | null;
  test_baseline?: {
    number: number;
    revision: string;
    duration_ms: number;
    passed: number;
    failed: number;
    skipped: number;
  } | null;
  job: string;
  number: number;
  failure_isolation: FailureIsolation;
  rerun_advisory: RunRerunAdvisory;
}

export type JenkinsQueueCancelOutcome =
  | { readonly status: 'cancelled'; readonly queue_id: number; readonly task?: string }
  | {
      readonly status: 'already_started';
      readonly queue_id: number;
      readonly task: string;
      readonly build_number: number;
      readonly abort_available: boolean;
      readonly message: string;
    }
  | { readonly status: 'already_cancelled'; readonly queue_id: number; readonly task?: string }
  | { readonly status: 'still_queued'; readonly queue_id: number; readonly task?: string; readonly message: string }
  | { readonly status: 'pending_recheck'; readonly queue_id: number; readonly task?: string; readonly message: string };

export interface GhaRunAnalysisQuery extends GhaRunQuery {
  include_insights?: boolean;
}

export interface GhaRunQuery {
  repo: string;
  run_id: number;
  attempt?: number;
}

export interface GhaDiagnoseQuery extends GhaRunQuery {
  job_id?: number;
}

export interface GhaRunProvenanceResp {
  repo: string;
  run_id: number;
  run_number: number;
  artifacts: ArtifactProvenance[];
  rate?: GhaRate;
}

export interface JenkinsBuildQuery {
  job: string;
  number: number;
}

export interface JenkinsBuildAnalysisQuery extends JenkinsBuildQuery {
  include_insights?: boolean;
}

export interface JenkinsProvenanceResp extends JenkinsBuildQuery {
  artifacts: ArtifactProvenance[];
}

export interface JenkinsRenameQuery {
  job: string;
  remote?: string;
  revision?: string;
}

/** The client-side scoring model uses camelCase. These are the wire keys. */
export interface JenkinsRenamedJobCandidate {
  full_name: string;
  score: number;
  confidence: 'high' | 'medium' | 'low';
  reasons: string[];
  last_build_number?: number;
  matched_revision?: string;
}

export interface JenkinsRenamedJobResolution {
  original_job: string;
  expected_remote?: string;
  expected_revision?: string;
  best_match?: JenkinsRenamedJobCandidate;
  candidates: JenkinsRenamedJobCandidate[];
}

export interface JenkinsQueueCancelReq {
  job?: string;
  confirm_name?: string;
}
