// Wire types for docs/contracts/skill-operations.md.
import type { ImprovementEdit, ImprovementTarget, KeptCopiesResp } from './skills-context';
import type { ScoreWeights } from './skills-eval';

// Self-improvement review and workspace sampling

export interface InstructionHunk {
  id: string;
  index: number;
  before_start_line: number;
  before_end_line: number;
  after_start_line: number;
  after_end_line: number;
  before_lines: string[];
  after_lines: string[];
  summary: string;
}

export interface HunkReviewPlan {
  edit_id: string;
  target_ref: string;
  before_sha256: string;
  after_sha256: string;
  hunks: InstructionHunk[];
}

export interface PartialApprovalResult {
  edit_id: string;
  target_ref: string;
  approved_hunk_ids: string[];
  skipped_hunk_ids: string[];
  merged_content: string;
  merged_sha256: string;
}

export interface ApproveHunksReq {
  approved_hunk_ids: string[];
}

export interface ApproveHunksResp {
  edit: ImprovementEdit;
  /** The merged content reflects the selected hunks. */
  partial: PartialApprovalResult;
}

export interface MotivatingSession {
  source_id: string;
  source_kind: 'session' | 'thread';
  title: string;
  provider: string;
  timestamp: string;
  cwd: string;
  matched: boolean;
}

export interface MemoryRewriteProvenance {
  edit_id: string;
  target_type: ImprovementTarget;
  target_ref: string;
  rationale: string;
  motivating_sessions: MotivatingSession[];
  unresolved_evidence: string[];
}

export interface RejectedSuggestionEntry {
  fingerprint: string;
  target_ref: string;
  kind: string;
  rationale_summary: string;
  edit_id: string;
  rejected_by: string;
  rejected_at: string;
}

export interface ImprovementPrivacyConfig {
  private_project: boolean;
  excluded_projects: string[];
}

/** PUT replaces both fields. Omitted values reset to false and []. */
export type UpdateImprovementPrivacyReq = Partial<ImprovementPrivacyConfig>;

// Library inspection and revision recovery

export interface SkillDescriptor {
  name: string;
  body: string;
  revision_id?: string;
  category?: string;
}

export interface PreviewCollisionsReq extends SkillDescriptor {
  sample_prompt?: string | null;
}

export interface ExplainSelectionReq {
  input_id?: string;
  task_prompt: string;
  candidates?: SkillDescriptor[];
}

export interface TriggerCollision {
  existing_skill: string;
  existing_revision: string;
  severity: 'high' | 'medium' | 'low';
  overlap_score: number;
  shared_triggers: string[];
  shared_keywords: string[];
  sample_conflicting_prompt: string;
  mitigated_by_boundary: boolean;
}

export interface TriggerCollisionReport {
  candidate_name: string;
  candidate_revision: string;
  candidate_triggers: string[];
  has_collisions: boolean;
  collisions: TriggerCollision[];
}

export interface CandidateSelectionTrace {
  skill_name: string;
  revision_id: string;
  matched_rule:
    | 'explicit_slash_mention'
    | 'negative_boundary_exclusion'
    | 'trigger_phrase_match'
    | 'description_keyword_overlap'
    | 'category_match'
    | 'no_match';
  score: number;
  excluded: boolean;
  matched_evidence: string[];
  explanation: string;
}

export interface SkillSelectionExplanation {
  input_id: string;
  task_prompt: string;
  selected_skill?: string;
  selected_revision?: string;
  winning_rule: string;
  winning_evidence: string[];
  summary: string;
  candidates: CandidateSelectionTrace[];
}

export interface ReferencedScriptStatus {
  path: string;
  exists: boolean;
  confined: boolean;
  executable: boolean;
  issue: string | null;
}

export interface ScriptVerificationReport {
  skill_name: string;
  revision_id: string;
  archive_source: string;
  ok: boolean;
  verified_scripts: ReferencedScriptStatus[];
  missing_scripts: string[];
  escaping_scripts: string[];
}

export interface PermissionEscalation {
  tool: string;
  risk: 'high' | 'medium';
  reason: string;
}

export interface UpgradePermissionsDiff {
  skill_name: string;
  from_revision: string;
  to_revision: string;
  added_tools: string[];
  removed_tools: string[];
  unchanged_tools: string[];
  risk_escalations: PermissionEscalation[];
  requires_review: boolean;
}

export interface UpstreamFileDiff {
  path: string;
  status: 'unchanged' | 'modified' | 'local_only' | 'upstream_only';
  added_lines: number;
  removed_lines: number;
  preview_hunks: string[];
}

export interface UpstreamCustomizationReport {
  skill_name: string;
  local_revision: string;
  upstream_revision: string;
  local_sha256: string;
  upstream_sha256: string;
  has_local_customizations: boolean;
  local_only_files: string[];
  upstream_only_files: string[];
  modified_files: string[];
  added_local_rules: string[];
  removed_upstream_rules: string[];
  files: UpstreamFileDiff[];
}

export interface ObsoleteExampleFinding {
  example_location: string;
  reason: 'missing_script' | 'missing_reference' | 'deprecated_pattern';
  stale_reference: string;
  suggested_replacement: string;
}

export interface ObsoleteExamplesReport {
  skill_name: string;
  revision_id: string;
  obsolete_count: number;
  findings: ObsoleteExampleFinding[];
}

export interface SkillBackupRecord {
  id: string;
  skill_name: string;
  semver: string;
  content_sha256: string;
  tree_sha256?: string;
  created_at: string;
  created_epoch_secs: number;
  reason: string;
  verified: boolean;
  source_eval_id?: string;
  description?: string;
}

export interface SkillBackupsResp {
  skill_name: string;
  current_semver?: string;
  current_sha256?: string;
  backups: SkillBackupRecord[];
}

export interface RollbackSkillReq {
  backup_id?: string | null;
  reason?: string | null;
}

export interface SkillRollbackAffectedRun {
  kind: 'skill_eval' | 'session' | 'runtime_thread';
  id: string;
  workspace_id: string;
  status: string;
  state: 'active' | 'completed';
  title: string;
  matched_by: 'content_hash' | 'active_window' | 'skill_trail' | 'turn_tool';
  turn_ids?: string[];
  timestamp: string;
}

export interface RollbackSkillResp extends KeptCopiesResp {
  skill_name: string;
  withdrawn_semver: string;
  withdrawn_sha256: string;
  withdrawn_since_epoch: number;
  withdrawn_since_rfc3339: string;
  withdrawn_backup_id?: string;
  restored_backup_id: string;
  restored_semver: string;
  restored_sha256: string;
  user_owned?: string[];
  affected_runs: SkillRollbackAffectedRun[];
  active_affected_count: number;
  completed_affected_count: number;
}

// Evaluation comparison, diagnostics and reproducibility

export interface PromoteGateQuery {
  iteration_id?: string;
  source?: 'tested' | 'improved';
  name?: string;
}

export interface BlindedJudgmentInput {
  score_x: number;
  score_y: number;
  /** Prefer x, y or tie. An unrecognized label falls back to the scores. */
  winner: string;
  rationale?: string;
}

export interface BlindedPairExampleReq {
  example_id: string;
  task?: string;
  eval_a_id?: string | null;
  eval_b_id?: string | null;
  candidate_a_output?: string | null;
  candidate_b_output?: string | null;
  forward_x_is_a?: boolean | null;
  forward?: BlindedJudgmentInput | null;
  reversed?: BlindedJudgmentInput | null;
}

export interface BlindedPairEvalReq {
  candidate_a: string;
  candidate_b: string;
  /** Use a safe integer for a repeatable seed in JavaScript. */
  seed?: number | null;
  criteria?: string;
  judge_provider?: string | null;
  run_judge?: boolean;
  examples: BlindedPairExampleReq[];
}

export interface PairedExampleReport {
  example_id: string;
  task: string;
  forward_winner: 'a' | 'b' | 'tie';
  reversed_winner?: 'a' | 'b' | 'tie';
  order_unstable: boolean;
  position_bias_detected: boolean;
  score_a_mean: number;
  score_b_mean: number;
  paired_delta: number;
  order_flip_gap: number;
  forward_rationale?: string;
  reversed_rationale?: string;
}

export interface BlindedPairReport {
  candidate_a: string;
  candidate_b: string;
  seed: number;
  verdict: 'winner_a' | 'winner_b' | 'unstable' | 'conflicting' | 'tie';
  winner?: string;
  winner_withheld: boolean;
  mean_delta: number;
  variance: number;
  std_dev: number;
  std_error: number;
  a_wins: number;
  b_wins: number;
  ties: number;
  unstable_count: number;
  stability_rate: number;
  reasons: string[];
  examples: PairedExampleReport[];
}

export interface EvalTaskSample {
  id: string;
  revision_id: string;
  prompt: string;
  tags?: string[];
}

export interface DuplicateTaskMatch {
  training_id: string;
  training_revision: string;
  eval_id: string;
  eval_revision: string;
  match_kind: 'exact' | 'near_duplicate';
  similarity: number;
  canonical_fingerprint: string;
  shared_excerpt: string;
}

export interface DuplicateTaskReport {
  total_training: number;
  total_eval: number;
  duplicate_count: number;
  contamination_detected: boolean;
  matches: DuplicateTaskMatch[];
}

export interface RepeatedRunSample {
  input_id: string;
  revision_id: string;
  run_id: string;
  score: number;
}

export interface ScoreRangeSummary {
  input_id: string;
  revision_id: string;
  run_ids: string[];
  sample_count: number;
  scores: number[];
  min: number;
  q1: number;
  median: number;
  mean: number;
  q3: number;
  max: number;
  range: number;
  std_dev: number;
}

export interface LanguageTaskSample {
  input_id: string;
  language: string;
  task_type: string;
  revision_a: string;
  score_a: number;
  revision_b: string;
  score_b: number;
}

export interface LanguageTaskBucket {
  language: string;
  task_type: string;
  count: number;
  input_ids: string[];
  mean_a: number;
  mean_b: number;
  delta: number;
  highlight: 'gain' | 'regression' | 'neutral';
}

export interface LanguageTaskBreakdown {
  revision_a: string;
  revision_b: string;
  buckets: LanguageTaskBucket[];
  biggest_gain: string | null;
  biggest_regression: string | null;
}

export interface SkillEvalDiagnosticsReq {
  training_tasks?: EvalTaskSample[];
  eval_tasks?: EvalTaskSample[];
  repeated_runs?: RepeatedRunSample[];
  language_samples?: LanguageTaskSample[];
  similarity_threshold?: number | null;
}

export interface SkillEvalDiagnosticsResp {
  duplicates: DuplicateTaskReport;
  score_ranges: ScoreRangeSummary[];
  language_task_breakdown: LanguageTaskBreakdown;
}

export interface MinimalFailureReq {
  repro_command?: string | null;
}

export interface MinimalFailingInput {
  input_id: string;
  revision_id: string;
  skill_name: string;
  minimal_prompt: string;
  failing_check: string;
  repro_command: string;
  failing_locations: string[];
  failure_class: 'infrastructure' | 'quality' | 'none';
  original_prompt_chars: number;
  minimal_prompt_chars: number;
}

export type MinimalFailureResp = MinimalFailingInput | null;

export interface BenchmarkPin {
  benchmark_id: string;
  input_id: string;
  revision_id: string;
  provider: string;
  model: string;
  cli_version: string;
  tool_versions: Record<string, string>;
  rubric_sha256: string;
  pinned_at: string;
}

export interface ScoringCriteriaSnapshot {
  weights: ScoreWeights;
  rubric: string;
  test_cmd: string;
  lint_cmd: string;
  required_checks: string[];
}

export interface RecipeExampleInput {
  id: string;
  prompt: string;
  language: string;
  task_type: string;
  private?: boolean;
  test_cmd?: string;
}

export interface ExportRecipeReq {
  examples?: RecipeExampleInput[];
  revisions?: string[];
}

export interface ReproducibleEvalRecipe {
  schema_version: number;
  skill_name: string;
  revisions: string[];
  benchmark_pin: BenchmarkPin;
  criteria_fingerprint: string;
  criteria: ScoringCriteriaSnapshot;
  fixture_setup_sha256: string;
  fixture_base_ref: string;
  fixture_setup_commands: string[];
  included_examples: Array<Required<RecipeExampleInput> & { private: false }>;
  included_example_ids: string[];
  redacted_private_count: number;
  recipe_sha256: string;
}
