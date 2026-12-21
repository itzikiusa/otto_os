// Wire contracts for story, issue and design review. See docs/contracts/review-operations.md.
import type { Id } from './core';
import type { FieldOption, JiraLink, JiraTransition } from './product';

// Issue preflight

export interface IssuePreflightTransitionField {
  key: string;
  name: string;
  required: boolean;
  schema_type: string;
  items?: string | null;
  allowed_values?: FieldOption[];
  has_default_value?: boolean;
}

interface TransitionFieldIssue {
  key: string;
  name: string;
  schema_type: string;
  reason: string;
  allowed_values?: string[];
}

export interface TransitionPreflightResult {
  transition_id: string;
  transition_name: string;
  to_status: string;
  ready_to_submit: boolean;
  required_fields: (IssuePreflightTransitionField & { has_default_value: boolean })[];
  missing_fields: TransitionFieldIssue[];
  invalid_fields: TransitionFieldIssue[];
  satisfied_field_keys: string[];
  external_update_sent: false;
}

type FormattingLossSeverity = 'degraded' | 'dropped' | 'cosmetic';

interface FormattingLossItem {
  id: string;
  construct: string;
  location: string;
  severity: FormattingLossSeverity;
  what_changes: string;
  excerpt: string;
}

export interface FormattingLossPreview {
  adf_valid: boolean;
  safe_to_publish_lossless: boolean;
  loss_count: number;
  dropped_count: number;
  degraded_count: number;
  losses: FormattingLossItem[];
  roundtrip_markdown: string;
  preserved_local_md: string;
  remote_revision_differs?: boolean;
  external_update_sent: false;
}

export interface IssuePreflightTransition extends JiraTransition {
  required_fields?: IssuePreflightTransitionField[];
}

export type TransitionPreflightReq = {
  current_fields?: Record<string, unknown>;
  fields?: Record<string, unknown>;
} & ({ transition: IssuePreflightTransition; transition_id?: string } | { transition_id: string; transition?: never });

export interface IssueFormatLossReq {
  markdown: string;
  remote_markdown?: string;
}

// Story versions and plans

type MergeStatus = 'clean_no_remote_change' | 'auto_merged' | 'conflicts_require_review';

interface StorySnapshotFields {
  title: string;
  body_md: string;
  tags?: string;
}

interface FieldMergeDecision {
  field: string;
  outcome: 'unchanged' | 'kept_local' | 'kept_remote' | 'auto_merged' | 'conflict';
  detail: string;
}

interface FieldConflict {
  field: string;
  base: string;
  local: string;
  remote: string;
}

type MergeSegment =
  | { kind: 'unchanged' | 'local_only' | 'remote_only' | 'convergent'; text: string }
  | { kind: 'conflict'; hunk: MergeConflictHunk };

interface MergeConflictHunk {
  id: string;
  section?: string;
  base: string;
  local: string;
  remote: string;
  start_block: number;
}

interface ThreeWayMergeResult {
  status: MergeStatus;
  merged_md: string;
  segments: MergeSegment[];
  conflicts: MergeConflictHunk[];
  auto_merged_local: number;
  auto_merged_remote: number;
  convergent_edits: number;
}

export interface StoryMergeResult {
  status: MergeStatus;
  has_conflicts: boolean;
  requires_review: boolean;
  can_auto_publish: boolean;
  merged: StorySnapshotFields;
  field_decisions: FieldMergeDecision[];
  title_conflict?: FieldConflict;
  body_merge: ThreeWayMergeResult;
  summary: string;
}

export interface PlanImpactReq {
  base_version_id?: string | null;
  target_version_id?: string | null;
  updated_body_md?: string | null;
}

type RequirementChangeKind = 'added' | 'modified' | 'removed';

interface RequirementChange {
  id: string;
  section: string;
  kind: RequirementChangeKind;
  before?: string;
  after?: string;
  changed_terms: string[];
}

type TaskReviewStatus = 'unchanged' | 'impacted' | 'needs_replan';

interface TaskImpact {
  task_index: number;
  title: string;
  line_index: number;
  progress_status: string;
  review_status: TaskReviewStatus;
  preserve_approval: boolean;
  matched_change_ids: string[];
  reasons: string[];
}

interface TestImpact {
  id: string;
  title: string;
  category: string;
  current_status: string;
  review_status: TaskReviewStatus;
  preserve_approval: boolean;
  matched_change_ids: string[];
  reasons: string[];
}

interface DesignImpact {
  id: string;
  name: string;
  kind: string;
  review_status: TaskReviewStatus;
  preserve_approval: boolean;
  matched_change_ids: string[];
  reasons: string[];
}

interface PlanImpactSummary {
  requirement_changes: number;
  unchanged_tasks: number;
  impacted_tasks: number;
  needs_replan_tasks: number;
  preserved_task_approvals: number;
  affected_tests: number;
  preserved_test_approvals: number;
  affected_designs: number;
  preserved_design_approvals: number;
  unmapped_added_requirements: number;
}

export interface PlanImpactReport {
  has_changes: boolean;
  changes: RequirementChange[];
  tasks: TaskImpact[];
  tests: TestImpact[];
  designs: DesignImpact[];
  unmapped_added_requirements: string[];
  summary: PlanImpactSummary;
}

export interface ConfirmAssumptionReq {
  criterion_id: string;
  criterion_text?: string | null;
  decision_note: string;
  confirmed?: boolean;
}

type ProvenanceKind = 'supported_requirement' | 'agent_assumption';

type ConfirmationState = 'grounded' | 'pending_confirmation' | 'confirmed_by_owner' | 'rejected';

type SourceRefKind =
  | 'story_section'
  | 'answered_question'
  | 'story_note'
  | 'attachment'
  | 'owner_decision'
  | 'analysis_finding';

interface SourceRef {
  kind: SourceRefKind;
  ref_id: string;
  label: string;
  excerpt?: string;
}

interface OwnerDecision {
  criterion_id: string;
  criterion_text?: string;
  decided_by: string;
  decision_note: string;
  confirmed: boolean;
}

interface ClassifiedCriterion {
  id: string;
  text: string;
  mandatory: boolean;
  classification: ProvenanceKind;
  confirmation: ConfirmationState;
  source_refs: SourceRef[];
  rationale?: string;
  owner_decision?: OwnerDecision;
}

interface ProvenanceSummary {
  total: number;
  supported_count: number;
  assumption_count: number;
  confirmed_assumption_count: number;
  unconfirmed_mandatory_count: number;
}

export interface ProvenanceReport {
  items: ClassifiedCriterion[];
  ready_to_start: boolean;
  blocking_assumption_ids: string[];
  summary: ProvenanceSummary;
}

// Story analysis and draft checks

interface SourceDocumentRef {
  kind: string;
  reference: string;
  accessible: boolean;
  http_status?: number | null;
  error_reason?: string | null;
}

export interface StoryIntelligenceReq {
  local_draft_md?: string | null;
  remote_revision_md?: string | null;
  remote_status?: string | null;
  reviewed_body_md?: string | null;
  reviewed_label?: string | null;
  links?: JiraLink[];
  transitions?: IssuePreflightTransition[];
  glossary_terms?: string[];
  release_notes_md?: string | null;
  custom_redaction_terms?: string[];
  source_refs?: SourceDocumentRef[];
}

interface MutuallyExclusivePair {
  id: string;
  example_a_id: string;
  example_a_text: string;
  example_a_source: string;
  example_b_id: string;
  example_b_text: string;
  example_b_source: string;
  conflict_axis: string;
  shared_subject_tokens: string[];
  explanation: string;
}

interface TermOccurrence {
  story_key: string;
  excerpt: string;
}

interface UndefinedDomainTerm {
  term: string;
  story_count: number;
  occurrence_count: number;
  occurrences: TermOccurrence[];
  suggested_action: string;
}

interface SplitUnitSuggestion {
  id: string;
  title: string;
  outcome_summary: string;
  criteria_ids: string[];
  rationale: string;
  estimated_share_pct: number;
}

interface DeliverySplitReport {
  should_split: boolean;
  total_outcomes: number;
  independent_cluster_count: number;
  suggestions: SplitUnitSuggestion[];
  preserved_local_md: string;
  external_update_sent: false;
}

interface MissingNegativeCase {
  id: string;
  category: string;
  requirement_ref: string;
  suggested_title: string;
  expected_rejection: string;
  priority: string;
}

interface NegativeTestGapReport {
  existing_case_count: number;
  existing_negative_count: number;
  missing_count: number;
  missing_cases: MissingNegativeCase[];
  external_update_sent: false;
}

type LimitBoundKind = 'max' | 'min' | 'range';

interface NumericLimitConflict {
  id: string;
  bound_kind: LimitBoundKind;
  limit_value: number;
  upper_value?: number;
  unit: string;
  limit_line: string;
  observed_value: number;
  observed_unit: string;
  example_line: string;
  explanation: string;
}

type RequirementLifecycleState = 'active' | 'completed' | 'withdrawn' | 'deferred';

interface ClassifiedRequirement {
  id: string;
  text: string;
  state: RequirementLifecycleState;
  source: string;
  reason: string;
}

interface RequirementLifecycleReport {
  active: ClassifiedRequirement[];
  completed: ClassifiedRequirement[];
  withdrawn: ClassifiedRequirement[];
  deferred: ClassifiedRequirement[];
  completion_pct_of_active_scope: number;
  misclassified_warnings: string[];
  external_update_sent: false;
}

interface AnswerQuestionLink {
  question_id: string;
  question_text: string;
  answer_source_id: string;
  answer_source_kind: string;
  answer_author: string;
  answer_timestamp: string;
  answer_excerpt: string;
  match_reason: string;
  confidence: string;
  local_answer_preserved: boolean;
}

interface DiscoveryAnswerLinkReport {
  total_questions: number;
  linked_count: number;
  unresolved_question_ids: string[];
  links: AnswerQuestionLink[];
  external_update_sent: false;
}

type QuestionOwnerGroup = 'product' | 'design' | 'engineering';

interface OwnedOpenQuestion {
  id: string;
  text: string;
  owner: QuestionOwnerGroup;
  owner_reason: string;
  category?: string;
  status: string;
}

interface GroupedOpenQuestions {
  total_open: number;
  product: OwnedOpenQuestion[];
  design: OwnedOpenQuestion[];
  engineering: OwnedOpenQuestion[];
  external_update_sent: false;
}

type SectionChangeKind =
  | 'unchanged'
  | 'modified_locally'
  | 'modified_remotely'
  | 'modified_both'
  | 'added_locally'
  | 'added_remotely'
  | 'removed';

interface SectionReviewDelta {
  heading: string;
  status: SectionChangeKind;
  needs_re_review: boolean;
  reviewed_excerpt: string;
  local_excerpt: string;
  remote_excerpt?: string;
}

interface StakeholderReviewDiffReport {
  reviewed_label: string;
  total_sections: number;
  changed_section_count: number;
  unchanged_section_count: number;
  sections: SectionReviewDelta[];
  preserved_local_md: string;
  external_update_sent: false;
}

interface DiscussionPoint {
  id: string;
  topic: string;
  summary: string;
  participants: string[];
  message_ids: string[];
  stances?: string[];
}

interface DiscussionSummaryReport {
  message_count: number;
  agreed: DiscussionPoint[];
  contested: DiscussionPoint[];
  open_points: DiscussionPoint[];
  external_update_sent: false;
}

interface RedactionSpan {
  kind: string;
  placeholder: string;
  count: number;
  section: string;
}

export interface RedactedDiscoveryPreview {
  redacted_markdown: string;
  total_redactions: number;
  redactions: RedactionSpan[];
  original_draft_preserved: boolean;
  external_update_sent: false;
}

interface ExternalTeamDependency {
  ticket_key: string;
  team_prefix: string;
  relation: string;
  summary: string;
  status: string;
  resolved: boolean;
  is_other_team: boolean;
  source: string;
  blocking: boolean;
}

interface ExternalDependenciesReport {
  own_project_prefix: string;
  total_dependencies: number;
  unresolved_other_team_count: number;
  resolved_count: number;
  has_unresolved_external_blockers: boolean;
  dependencies: ExternalTeamDependency[];
  external_update_sent: false;
}

interface StatusTransitionRule {
  local_stage: string;
  remote_statuses: string[];
  preferred_transition: string;
}

interface StatusTransitionResolution {
  local_stage: string;
  remote_status: string;
  mapped_local_for_remote: string | null;
  in_sync: boolean;
  drift_detected: boolean;
  suggested_transition_id: string | null;
  suggested_transition_name: string | null;
  suggested_to_status: string | null;
  available_mappings: StatusTransitionRule[];
  external_update_sent: false;
}

type AttachmentDriftStatus =
  | 'unchanged'
  | 'replaced_since_analysis'
  | 'added_since_analysis'
  | 'removed_since_analysis';

interface AttachmentDriftItem {
  filename: string;
  status: AttachmentDriftStatus;
  analyzed_id?: string;
  current_id?: string;
  analyzed_revision?: string;
  current_revision?: string;
  detail: string;
}

interface ReplacedAttachmentsReport {
  latest_analysis_at?: string;
  replaced_count: number;
  added_count: number;
  removed_count: number;
  analysis_stale: boolean;
  items: AttachmentDriftItem[];
  external_update_sent: false;
}

interface SourceAccessGap {
  kind: string;
  reference: string;
  status: string;
  reason: string;
  impact_on_analysis: string;
  remediation: string;
}

interface SourceAccessPreflight {
  total_sources: number;
  accessible_count: number;
  gap_count: number;
  ready_with_full_context: boolean;
  gaps: SourceAccessGap[];
  external_update_sent: false;
}

interface ScopeEstimateDriver {
  change_kind: string;
  requirement_id: string;
  summary: string;
}

interface ScopeEstimateComparison {
  unit: string;
  baseline_estimate: number;
  revised_estimate: number;
  delta: number;
  delta_pct: number;
  direction: string;
  risk_level: string;
  added_requirements: number;
  removed_requirements: number;
  drivers: ScopeEstimateDriver[];
  external_update_sent: false;
}

interface ReleaseNoteOutcomeLink {
  release_note: string;
  issue_key: string;
  outcome_id: string;
  outcome_text: string;
  match_reason: string;
}

export interface ReleaseNotesTraceabilityReport {
  story_key: string;
  links: ReleaseNoteOutcomeLink[];
  unlinked_notes: string[];
  undocumented_outcomes: string[];
  withdrawn_leaks: string[];
  delivered_outcome_coverage_pct: number;
  external_update_sent: false;
}

interface AdminSetupStep {
  source: string;
  category: string;
  description: string;
}

interface AdminSetupReadinessReport {
  waiting_only_on_admin_setup: boolean;
  admin_setup_steps: AdminSetupStep[];
  non_admin_blockers: string[];
  summary: string;
  external_update_sent: false;
}

export interface StoryIntelligenceReport {
  story_id: string;
  story_key: string;
  mutually_exclusive_examples: MutuallyExclusivePair[];
  undefined_domain_terms: UndefinedDomainTerm[];
  delivery_splits: DeliverySplitReport;
  negative_test_gaps: NegativeTestGapReport;
  numeric_limit_conflicts: NumericLimitConflict[];
  requirement_lifecycle: RequirementLifecycleReport;
  discovery_answer_links: DiscoveryAnswerLinkReport;
  grouped_open_questions: GroupedOpenQuestions;
  stakeholder_review_diff: StakeholderReviewDiffReport;
  discussion_summary: DiscussionSummaryReport;
  redacted_preview: RedactedDiscoveryPreview;
  external_dependencies: ExternalDependenciesReport;
  formatting_loss: FormattingLossPreview;
  status_transition_mapping: StatusTransitionResolution;
  replaced_attachments: ReplacedAttachmentsReport;
  source_access_preflight: SourceAccessPreflight;
  scope_estimate_comparison: ScopeEstimateComparison;
  release_notes_traceability?: ReleaseNotesTraceabilityReport;
  admin_setup_readiness: AdminSetupReadinessReport;
  external_update_sent: false;
}

export interface FormatPreviewReq {
  markdown?: string | null;
  remote_revision_md?: string | null;
}

export interface RedactedPreviewReq {
  draft_md?: string | null;
  custom_terms?: string[];
}

export interface TerminologyCheckReq {
  candidate_rewrite_md: string;
  original_draft_md?: string | null;
  explicit_terms?: string[];
}

interface TerminologyDrift {
  user_term: string;
  drifted_term: string;
  occurrences: number;
  restored: boolean;
}

export interface TerminologyPreservationResult {
  protected_terms: string[];
  drift_count: number;
  drifts: TerminologyDrift[];
  preserved_rewrite_md: string;
  original_draft_md: string;
  external_update_sent: false;
}

export interface ReleaseNotesTraceReq {
  release_notes_md: string;
  local_draft_md?: string | null;
  remote_revision_md?: string | null;
}

// Artifact review

export interface StoryAttachmentVersionRef {
  link_id: Id;
  story_id: Id;
  artifact_id: Id;
  policy: string;
  referenced_version_id: Id | null;
  referenced_seq: number | null;
  head_version_id: Id | null;
  head_seq: number | null;
  approved_version_id: Id | null;
  approved_seq: number | null;
  is_behind_head: boolean;
  prior_versions_accessible: number[];
  summary: string;
}

export interface ApprovalReadinessQuery {
  version_id?: Id;
}

interface CarriedFeedbackThread {
  comment_id: Id;
  author_name: string;
  body_preview: string;
  origin_version_id: Id | null;
  origin_version_seq: number | null;
  reply_count: number;
  carried_from_prior_version: boolean;
  has_pin: boolean;
}

export interface ApprovalReadinessReport {
  artifact_id: Id;
  target_version_id: Id | null;
  target_version_seq: number | null;
  open_thread_count: number;
  carried_over_count: number;
  resolved_thread_count: number;
  can_approve_cleanly: boolean;
  unresolved_threads: CarriedFeedbackThread[];
  summary: string;
}

export interface MirrorDivergenceReq {
  working_content: string;
  source_content?: string | null;
}

export interface MirrorDivergenceReport {
  artifact_id: Id;
  is_mirror: boolean;
  is_adopted: boolean;
  source_kind: string | null;
  source_id: Id | null;
  diverges_from_source: boolean;
  working_sha256: string;
  source_sha256: string;
  changed_lines: number;
  severity: 'none' | 'warning' | 'blocking';
  warning: string | null;
  recommended_action: 'in_sync' | 'save_normally' | 'review_before_save' | 'adopt_or_cancel';
}

export type * from './design-operations';
