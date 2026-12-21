/** Wire shapes for docs/contracts/git-actions.md. */
import type { Id } from './core';
import type { DiffResp, StashInfo } from './git';
import type { Finding, Review } from './review';

// Worktree inspection and multi-repository updates

export interface DelegatedWorktreeMeta {
  worktree_path: string;
  branch: string;
  base_sha: string;
  base_branch?: string;
  parent_repo: string;
  relative_cwd?: string;
  created_at: string;
}

interface DelegatedWorktreeDirtySummary {
  dirty: boolean;
  staged_or_modified: number;
  untracked: number;
  commits_ahead: number;
  changed_files?: string[];
}

export interface DelegatedInspectReq {
  meta: DelegatedWorktreeMeta;
  max_diff_bytes?: number | null;
}

export interface DelegatedWorktreeInspection {
  meta: DelegatedWorktreeMeta;
  exists: boolean;
  current_head?: string;
  dirty: DelegatedWorktreeDirtySummary;
  diff_stat: string;
  diff_patch: string;
  diff_truncated: boolean;
  removal_risks?: string[];
}

type UpdateStrategy = 'fast_forward' | 'merge' | 'rebase';

export interface MultiRepoItemReq {
  repo_id: Id;
  branch: string;
  expected_base_sha: string;
  target_ref_or_sha: string;
  strategy: UpdateStrategy;
  label?: string | null;
}

export interface MultiRepoRehearseReq {
  items: MultiRepoItemReq[];
}

type RepoRehearsalOutcome =
  | { kind: 'clean_fast_forward'; target_sha: string; already_up_to_date: boolean }
  | { kind: 'clean_merge'; preview_tree: string }
  | { kind: 'conflict'; conflicting_paths: string[]; detail: string }
  | { kind: 'dirty_worktree'; dirty_paths: string[]; detail: string }
  | { kind: 'pin_mismatch'; expected: string; actual: string }
  | { kind: 'error'; message: string };

interface RepoRehearsalEntry {
  label: string;
  repo_path: string;
  branch: string;
  strategy: UpdateStrategy;
  expected_base_sha: string;
  target_ref_or_sha: string;
  observed_base_sha?: string;
  resolved_target_sha?: string;
  branch_unchanged_verified: boolean;
  outcome: RepoRehearsalOutcome;
}

export interface MultiRepoRehearsalReport {
  entries: RepoRehearsalEntry[];
  all_clean: boolean;
  can_apply_atomically: boolean;
  clean_count: number;
  conflict_count: number;
  blocked_count: number;
  summary: string;
}

export interface MultiRepoApplyReq {
  repo_ids: Id[];
  report: MultiRepoRehearsalReport;
  confirmed: true;
  allow_partial?: boolean;
}

type AppliedRepoOutcome =
  | { kind: 'updated'; before_sha: string; after_sha: string }
  | { kind: 'already_up_to_date'; sha: string }
  | { kind: 'skipped'; reason: string }
  | { kind: 'failed'; error: string };

interface MultiRepoApplyEntry {
  label: string;
  repo_path: string;
  branch: string;
  strategy: UpdateStrategy;
  outcome: AppliedRepoOutcome;
}

export interface MultiRepoApplyReport {
  entries: MultiRepoApplyEntry[];
  applied_count: number;
  already_up_to_date_count: number;
  skipped_count: number;
  failed_count: number;
  all_succeeded: boolean;
}

// Interrupted operations

type InterruptedOperationKind =
  | 'none'
  | 'branch_switch'
  | 'merge'
  | 'rebase'
  | 'cherry_pick'
  | 'revert'
  | 'stash_apply';

interface GitOperationMarkers {
  merge_head?: string;
  rebase_head?: string;
  rebase_merge_dir: boolean;
  rebase_apply_dir: boolean;
  rebase_head_name?: string;
  rebase_orig_head?: string;
  cherry_pick_head?: string;
  revert_head?: string;
  orig_head?: string;
  auto_merge?: string;
  squash_msg: boolean;
}

interface StagedEntry {
  path: string;
  status: string;
  orig_path?: string;
  index_oid?: string;
  index_mode?: string;
  head_oid?: string;
}

interface ConflictStageEntry {
  mode: string;
  oid: string;
}

interface UnresolvedPath {
  path: string;
  xy: string;
  description: string;
  base?: ConflictStageEntry;
  ours?: ConflictStageEntry;
  theirs?: ConflictStageEntry;
  has_conflict_markers: boolean;
}

interface StashInventory {
  stash_oid: string;
  selector?: string;
  message: string;
  base_head_oid: string;
  index_commit_oid: string;
  untracked_commit_oid?: string;
  index_staged_entries: StagedEntry[];
  worktree_unstaged_paths: string[];
  untracked_paths: string[];
  is_partial_stash: boolean;
}

interface BranchOperationJournal {
  version: number;
  operation_id: string;
  operation_kind: InterruptedOperationKind;
  created_at: string;
  original_branch?: string;
  original_head_sha: string;
  target_branch?: string;
  stash_oid?: string;
  stash_message?: string;
  staged_entries: StagedEntry[];
  unstaged_paths: string[];
  untracked_paths: string[];
}

export interface InterruptedOperationInventory {
  repo_path: string;
  interrupted: boolean;
  operation_kind: InterruptedOperationKind;
  current_branch?: string;
  current_head_sha?: string;
  original_branch?: string;
  original_head_sha?: string;
  markers: GitOperationMarkers;
  journal?: BranchOperationJournal;
  stash?: StashInventory;
  all_stashes: StashInfo[];
  staged_paths: string[];
  staged_entries: StagedEntry[];
  staged_diff: string;
  staged_diff_truncated: boolean;
  unstaged_paths: string[];
  untracked_paths: string[];
  unresolved_paths: UnresolvedPath[];
  summary: string;
}

type UnresolvedHandling =
  | 'refuse_if_unresolved'
  | 'preserve_unresolved'
  | 'reset_and_replay_from_backup';

export interface RecoveryRestoreOptions {
  handling?: UnresolvedHandling;
  drop_stash_after_restore?: boolean;
  restore_untracked?: boolean;
  explicit_stash_oid?: string;
}

export interface RecoveryPlan {
  inventory: InterruptedOperationInventory;
  handling: UnresolvedHandling;
  can_restore_immediately: boolean;
  blocked_by_unresolved: boolean;
  target_branch?: string;
  target_head_sha?: string;
  will_abort_in_progress_op?: InterruptedOperationKind;
  will_restore_staged_paths: string[];
  will_restore_unstaged_paths: string[];
  will_restore_untracked_paths: string[];
  unresolved_paths: UnresolvedPath[];
  steps: string[];
  warnings: string[];
}

interface PreservedUnresolvedFile {
  path: string;
  backup_path: string;
  xy: string;
}

export interface RecoveryRestoreResult {
  restored_branch?: string;
  restored_head_sha: string;
  used_stash_oid?: string;
  stash_dropped: boolean;
  journal_cleared: boolean;
  reconstructed_via: string;
  restored_staged_paths: string[];
  restored_unstaged_paths: string[];
  restored_untracked_paths: string[];
  preserved_unresolved_paths: PreservedUnresolvedFile[];
  remaining_unresolved_paths: UnresolvedPath[];
  notes: string[];
}

// Repository queries and previews

export interface IssueLite {
  number: number;
  title: string;
  body: string;
  url: string;
  state: string;
}

export interface SquashMatchesQuery {
  base?: string | null;
}

type BranchLandedMechanism = 'direct_merge' | 'squash_merge' | 'patch_equivalent' | 'not_landed';

interface SquashLandedExplanation {
  branch: string;
  base: string;
  landed: boolean;
  mechanism: BranchLandedMechanism;
  branch_tip_sha: string;
  merge_base_sha: string;
  matching_base_commit_sha?: string;
  matching_base_subject?: string;
  patch_id?: string;
  reason: string;
  safe_to_delete: boolean;
}

export type SquashMatchesResp = Record<string, SquashLandedExplanation>;

export interface FileRenamesQuery {
  path: string;
  limit?: number | null;
}

interface FileRenameStep {
  sha: string;
  short_sha: string;
  timestamp: number;
  author: string;
  subject: string;
  status: string;
  previous_path?: string;
  path: string;
  similarity_pct?: number;
  folder_moved: boolean;
}

export interface FileRenameTrace {
  current_path: string;
  steps: FileRenameStep[];
  distinct_paths: string[];
  rename_count: number;
  folder_move_count: number;
}

export interface CherryCompareQuery {
  base: string;
  head: string;
  exclude_cherry_picks?: boolean;
}

interface CherryCompareCommit {
  sha: string;
  short_sha: string;
  author: string;
  timestamp: number;
  subject: string;
  side: string;
}

interface CherryAwareBranchComparison {
  base: string;
  head: string;
  unique_to_base: CherryCompareCommit[];
  unique_to_head: CherryCompareCommit[];
  excluded_cherry_picks: CherryCompareCommit[];
  total_before_exclusion: number;
  summary: string;
}

export interface CherryCompareResp {
  comparison: CherryAwareBranchComparison;
  diff: DiffResp;
  unique_head_paths: string[];
}

export interface SubmodulePointerQuery {
  staged?: boolean | null;
  base?: string | null;
  head?: string | null;
}

interface NestedCommitSummary {
  sha: string;
  short_sha: string;
  author: string;
  subject: string;
}

type SubmodulePointerDirection = 'forward' | 'rewind' | 'diverged' | 'initialized' | 'removed' | 'unchanged';

export interface SubmodulePointerPreview {
  path: string;
  old_sha: string;
  new_sha: string;
  direction: SubmodulePointerDirection;
  staged: boolean;
  nested_commits: NestedCommitSummary[];
  commit_count: number;
  summary: string;
}

export type SubmodulePointerResp = SubmodulePointerPreview[];

export interface SubmoduleCheckoutPreflightQuery {
  target: string;
}

interface DirtySubmoduleEntry {
  path: string;
  recorded_sha: string;
  pointer_changed: boolean;
  staged_count: number;
  unstaged_count: number;
  untracked_count: number;
  dirty: boolean;
  status_unavailable: boolean;
  summary: string;
}

export interface DirtySubmoduleCheckoutReport {
  target_ref: string;
  has_dirty_submodules: boolean;
  has_unavailable_submodules: boolean;
  blocking_paths: string[];
  unavailable_paths: string[];
  submodules: DirtySubmoduleEntry[];
  guidance: string;
}

interface BuildArtifactDirUsage {
  name: string;
  rel_path: string;
  bytes: number;
  file_count: number;
}

export interface WorktreeBuildDiskUsage {
  path: string;
  branch?: string;
  is_main: boolean;
  total_build_bytes: number;
  categories: BuildArtifactDirUsage[];
  share_of_total_pct: number;
}

export type WorktreeDiskUsageResp = WorktreeBuildDiskUsage[];

export interface StagedPatchExport {
  patch: string;
  staged_files: string[];
  excluded_unstaged_files: string[];
  excluded_untracked_files: string[];
  byte_len: number;
  line_count: number;
  is_empty: boolean;
}

export interface ConflictAncestorQuery {
  path: string;
}

export interface ConflictAncestorExplanation {
  path: string;
  operation: string;
  has_common_ancestor: boolean;
  is_criss_cross: boolean;
  ancestor_sha?: string;
  ancestor_short_sha?: string;
  ancestor_subject?: string;
  ancestor_author?: string;
  stage1_blob_sha?: string;
  stage2_blob_sha?: string;
  stage3_blob_sha?: string;
  explanation: string;
}

interface StashRemovedPathsEntry {
  stash_ref: string;
  stash_sha: string;
  message: string;
  total_files: number;
  removed_in_head: string[];
  removed_in_worktree: string[];
  surviving_paths: string[];
  has_removed_paths: boolean;
  summary: string;
}

interface StashDualComparison {
  stash_sha: string;
  original_base_sha: string;
  original_base_subject: string;
  current_head_sha: string;
  current_branch: string;
  same_base: boolean;
  commits_diverged_from_base: number;
  vs_original_base_files: string[];
  vs_current_head_files: string[];
  drifting_paths: string[];
  clean_apply_likely: boolean;
  summary: string;
}

export interface StashAnalysisResp {
  removed: StashRemovedPathsEntry | null;
  dual: StashDualComparison;
  base_patch: string;
  current_patch: string;
  truncated: boolean;
}

interface BisectSkipEstimate {
  total_candidates: number;
  skipped_commits: number;
  testable_candidates: number;
  min_rounds: number;
  worst_case_rounds: number;
  ambiguous_culprit_range: boolean;
  summary: string;
}

export interface BisectInsightsResp {
  active: boolean;
  live_candidates: number;
  active_skipped_shas: string[];
  total_skipped_refs: number;
  estimate: BisectSkipEstimate;
}

export interface CommitIdentityQuery {
  amend?: boolean;
}

export interface EffectiveCommitIdentity {
  author_name: string;
  author_email: string;
  author_source: string;
  committer_name: string;
  committer_email: string;
  signing_enabled: boolean;
  signing_format: string;
  signing_key?: string;
  signing_key_source?: string;
  warnings: string[];
}

export interface ReflogReachabilityQuery {
  limit?: number | null;
}

interface UnreachableReflogEntry {
  sha: string;
  short_sha: string;
  selector: string;
  action: string;
  subject: string;
  author: string;
  timestamp: number;
  reachable_from_any_branch: boolean;
  recovery_command: string;
}

interface ReadOnlyReflogScan {
  entries: UnreachableReflogEntry[];
  unreachable_count: number;
  total_scanned: number;
}

export interface ReflogReachabilityResp {
  reachable_shas: string[];
  scan: ReadOnlyReflogScan;
}

export interface RemoteRefQuery {
  branch: string;
  remote?: string | null;
}

export interface RemoteRefResp {
  remote: string;
  branch: string;
  sha: string | null;
  source: 'forge' | 'unavailable';
}

// Review scope, coverage and findings

export interface GeneratedFileCapPolicy {
  max_reviews_per_generated_file: number;
  always_review_globs: string[];
  manual_force: boolean;
}

export type SetRepoScopeHygieneReq = Pick<GeneratedFileCapPolicy, 'max_reviews_per_generated_file'> &
  Partial<Pick<GeneratedFileCapPolicy, 'always_review_globs' | 'manual_force'>>;

export interface RepoScopeHygieneResp {
  policy: GeneratedFileCapPolicy;
  prior_counts: Record<string, number>;
}

interface GeneratedCapDecision {
  path: string;
  is_generated: boolean;
  generated_reason?: string;
  prior_review_count: number;
  capped: boolean;
  decision_reason: string;
}

interface ReviewedTextEntry {
  path: string;
  added_lines: number;
  deleted_lines: number;
  reviewed_as_text: boolean;
}

interface SkippedBinaryEntry {
  path: string;
  byte_size: number;
  skip_reason: string;
  reviewed_as_text: boolean;
}

export interface ContentClassificationReport {
  reviewed_text: ReviewedTextEntry[];
  unseen_text: (ReviewedTextEntry & { reason: string })[];
  unseen_text_lines: number;
  skipped_binary: SkippedBinaryEntry[];
  reviewed_text_lines: number;
  skipped_binary_bytes: number;
}

type CoverageStatus = 'covered' | 'partial' | 'omitted';

type OmissionReason =
  | 'generated_or_lockfile'
  | 'binary'
  | 'exceeded_diff_budget'
  | 'reviewer_failed'
  | 'lens_skipped'
  | 'out_of_scope';

interface OmissionDetail {
  reason: OmissionReason;
  explanation: string;
}

interface ReviewerAssignment {
  reviewer: string;
  lens: string;
  provider: string;
  status: string;
}

interface SkippedLens {
  lens: string;
  reason: string;
}

interface LineRange {
  start: number;
  end: number;
}

interface FileCoverage {
  path: string;
  old_path?: string;
  added_ranges: LineRange[];
  deleted_ranges: LineRange[];
  added_lines: number;
  deleted_lines: number;
  changed_lines: number;
  covered_lines: number;
  omitted_lines: number;
  assigned_reviewers: ReviewerAssignment[];
  completed_reviewers: ReviewerAssignment[];
  assigned_lenses: string[];
  completed_lenses: string[];
  status: CoverageStatus;
  omissions?: OmissionDetail[];
}

interface ReviewerCoverageSummary {
  reviewer: string;
  lens: string;
  provider: string;
  status: string;
  completed: boolean;
  note?: string;
  files_assigned: number;
  files_covered: number;
  files_partial: number;
  files_omitted: number;
  lines_covered: number;
  lines_omitted: number;
  findings_count: number;
}

interface CoverageRollup {
  total_files: number;
  files_covered: number;
  files_partial: number;
  files_omitted: number;
  total_changed_lines: number;
  reviewable_changed_lines: number;
  generated_or_lockfile_lines: number;
  lines_fully_covered: number;
  lines_partially_covered: number;
  lines_covered: number;
  lines_omitted: number;
  unlisted_omitted_files: number;
  diff_truncated: boolean;
  fully_covered: boolean;
  reviewable_fully_covered: boolean;
  omissions_by_reason?: Partial<Record<OmissionReason, number>>;
}

interface ReviewCoverageMap {
  base_sha?: string;
  head_sha?: string;
  pr_size?: string;
  files: FileCoverage[];
  reviewers: ReviewerCoverageSummary[];
  skipped_lenses?: SkippedLens[];
  global_omissions?: OmissionDetail[];
  rollup: CoverageRollup;
}

interface OmittedRangeGap {
  path: string;
  omitted_lines: number;
  reasons: string[];
}

export interface SourceBranchStatusResp {
  source_branch: string | null;
  source_repo?: string;
  status: 'active' | 'disappeared' | 'unavailable' | 'unknown';
  checked_remote: boolean;
  detail?: string;
}

export interface ReviewCoverageSnapshot {
  review_id: Id;
  coverage: ReviewCoverageMap;
  content_classification: ContentClassificationReport;
  generated_cap_decisions: GeneratedCapDecision[];
  failed_reviewer_indices: number[];
  omitted_file_ranges: OmittedRangeGap[];
  head_file_line_counts: Record<string, number>;
  base_file_line_counts: Record<string, number>;
}

export interface ResumeGapsResp {
  review: Review;
  retried_agent_indices: number[];
  targeted_omitted_paths: string[];
  preserved_completed_reviewers: string[];
}

export interface LinkTestReq {
  linked_test: string;
  command?: string | null;
  snippet?: string | null;
  fails_on_revision?: string | null;
}

export interface ReopenReq {
  reason?: string | null;
  review_date?: string | null;
}

export type LinkTestResp = Finding;
export type ReopenResp = Finding;

export type * from './batch-comments';
