// Pass 5 Story Intelligence & Preflight types (OT-32.04 .. OT-32.25).
// Mirrors crates/otto-product/src/{story_quality,discovery_intel,delivery_intel}.rs
// and crates/otto-issues/src/preflight.rs.

export interface MutuallyExclusivePair {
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

export interface LinkedStoryDoc {
  key: string;
  title: string;
  body_md: string;
}

export interface TermOccurrence {
  story_key: string;
  excerpt: string;
}

export interface UndefinedDomainTerm {
  term: string;
  story_count: number;
  occurrence_count: number;
  occurrences: TermOccurrence[];
  suggested_action: string;
}

export interface SplitUnitSuggestion {
  id: string;
  title: string;
  outcome_summary: string;
  criteria_ids: string[];
  rationale: string;
  estimated_share_pct: number;
}

export interface DeliverySplitReport {
  should_split: boolean;
  total_outcomes: number;
  independent_cluster_count: number;
  suggestions: SplitUnitSuggestion[];
  preserved_local_md: string;
  external_update_sent: boolean;
}

export interface MissingNegativeCase {
  id: string;
  category: string;
  requirement_ref: string;
  suggested_title: string;
  expected_rejection: string;
  priority: string;
}

export interface NegativeTestGapReport {
  existing_case_count: number;
  existing_negative_count: number;
  missing_count: number;
  missing_cases: MissingNegativeCase[];
  external_update_sent: boolean;
}

export type LimitBoundKind = 'max' | 'min' | 'range';

export interface NumericLimitConflict {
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

export interface TerminologyDrift {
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
  external_update_sent: boolean;
}

export type RequirementLifecycleState = 'active' | 'completed' | 'withdrawn' | 'deferred';

export interface ClassifiedRequirement {
  id: string;
  text: string;
  state: RequirementLifecycleState;
  source: string;
  reason: string;
}

export interface RequirementLifecycleReport {
  active: ClassifiedRequirement[];
  completed: ClassifiedRequirement[];
  withdrawn: ClassifiedRequirement[];
  deferred: ClassifiedRequirement[];
  completion_pct_of_active_scope: number;
  misclassified_warnings: string[];
  external_update_sent: boolean;
}

export interface QuestionSnapshot {
  id: string;
  text: string;
  rationale?: string | null;
  category?: string | null;
  status: string;
  answer?: string | null;
}

export interface DiscoveryMessage {
  id: string;
  source_kind: string;
  author: string;
  created_at: string;
  body: string;
}

export interface AnswerQuestionLink {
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

export interface DiscoveryAnswerLinkReport {
  total_questions: number;
  linked_count: number;
  unresolved_question_ids: string[];
  links: AnswerQuestionLink[];
  external_update_sent: boolean;
}

export type QuestionOwnerGroup = 'product' | 'design' | 'engineering';

export interface OwnedOpenQuestion {
  id: string;
  text: string;
  owner: QuestionOwnerGroup;
  owner_reason: string;
  category?: string | null;
  status: string;
}

export interface GroupedOpenQuestions {
  total_open: number;
  product: OwnedOpenQuestion[];
  design: OwnedOpenQuestion[];
  engineering: OwnedOpenQuestion[];
  external_update_sent: boolean;
}

export type SectionChangeKind =
  | 'unchanged'
  | 'modified_locally'
  | 'modified_remotely'
  | 'modified_both'
  | 'added_locally'
  | 'added_remotely'
  | 'removed';

export interface SectionReviewDelta {
  heading: string;
  status: SectionChangeKind;
  needs_re_review: boolean;
  reviewed_excerpt: string;
  local_excerpt: string;
  remote_excerpt?: string;
}

export interface StakeholderReviewDiffReport {
  reviewed_label: string;
  total_sections: number;
  changed_section_count: number;
  unchanged_section_count: number;
  sections: SectionReviewDelta[];
  preserved_local_md: string;
  external_update_sent: boolean;
}

export interface DiscussionPoint {
  id: string;
  topic: string;
  summary: string;
  participants: string[];
  message_ids: string[];
  stances: string[];
}

export interface DiscussionSummaryReport {
  message_count: number;
  agreed: DiscussionPoint[];
  contested: DiscussionPoint[];
  open_points: DiscussionPoint[];
  external_update_sent: boolean;
}

export interface RedactionSpan {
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
  external_update_sent: boolean;
}

export type FormattingLossSeverity = 'degraded' | 'dropped' | 'cosmetic';

export interface FormattingLossItem {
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
  external_update_sent: boolean;
}

export interface StatusTransitionRule {
  local_stage: string;
  remote_statuses: string[];
  preferred_transition: string;
}

export interface TransitionFieldOption {
  id: string;
  label: string;
}

export interface TransitionField {
  key: string;
  name: string;
  required: boolean;
  schema_type: string;
  items?: string | null;
  allowed_values?: TransitionFieldOption[];
  has_default_value?: boolean;
}

export interface TransitionDescriptor {
  id: string;
  name: string;
  to_status: string;
  required_fields?: TransitionField[];
}

export interface StatusTransitionResolution {
  local_stage: string;
  remote_status: string;
  mapped_local_for_remote: string | null;
  in_sync: boolean;
  drift_detected: boolean;
  suggested_transition_id: string | null;
  suggested_transition_name: string | null;
  suggested_to_status: string | null;
  available_mappings: StatusTransitionRule[];
  external_update_sent: boolean;
}

export interface TransitionFieldIssue {
  key: string;
  name: string;
  schema_type: string;
  reason: string;
  allowed_values: string[];
}

export interface TransitionPreflightResult {
  transition_id: string;
  transition_name: string;
  to_status: string;
  ready_to_submit: boolean;
  required_fields: TransitionField[];
  missing_fields: TransitionFieldIssue[];
  invalid_fields: TransitionFieldIssue[];
  satisfied_field_keys: string[];
  external_update_sent: boolean;
}

export interface IssueLinkRef {
  rel: string;
  key: string;
  summary: string;
  status: string;
  issue_type: string;
}

export interface ExternalTeamDependency {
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

export interface ExternalDependenciesReport {
  own_project_prefix: string;
  total_dependencies: number;
  unresolved_other_team_count: number;
  resolved_count: number;
  has_unresolved_external_blockers: boolean;
  dependencies: ExternalTeamDependency[];
  external_update_sent: boolean;
}

export interface AttachmentSnapshot {
  id: string;
  filename: string;
  sha256?: string | null;
  size_bytes: number;
  updated_at: string;
  revision_label?: string | null;
}

export type AttachmentDriftStatus =
  | 'unchanged'
  | 'replaced_since_analysis'
  | 'added_since_analysis'
  | 'removed_since_analysis';

export interface AttachmentDriftItem {
  filename: string;
  status: AttachmentDriftStatus;
  analyzed_id?: string;
  current_id?: string;
  analyzed_revision?: string;
  current_revision?: string;
  detail: string;
}

export interface ReplacedAttachmentsReport {
  latest_analysis_at?: string;
  replaced_count: number;
  added_count: number;
  removed_count: number;
  analysis_stale: boolean;
  items: AttachmentDriftItem[];
  external_update_sent: boolean;
}

export interface MockupRevisionSnapshot {
  name: string;
  revision: string;
  sha256: string;
  elements: string[];
  notes: string;
}

export interface AffectedMockupCriterion {
  criterion_id: string;
  criterion_text: string;
  matched_terms: string[];
  review_required: boolean;
}

export interface MockupRevisionComparison {
  mockup_name: string;
  base_revision: string;
  latest_revision: string;
  changed: boolean;
  added_elements: string[];
  removed_elements: string[];
  notes_changed: boolean;
  affected_criteria: AffectedMockupCriterion[];
  unaffected_criteria_count: number;
  external_update_sent: boolean;
}

export interface SourceDocumentRef {
  kind: string;
  reference: string;
  accessible: boolean;
  checked?: boolean;
  http_status?: number;
  error_reason?: string;
}

export interface SourceAccessGap {
  kind: string;
  reference: string;
  status: string;
  reason: string;
  impact_on_analysis: string;
  remediation: string;
}

export interface SourceAccessPreflight {
  total_sources: number;
  accessible_count: number;
  gap_count: number;
  ready_with_full_context: boolean;
  gaps: SourceAccessGap[];
  external_update_sent: boolean;
}

export interface ScopeEstimateDriver {
  change_kind: string;
  requirement_id: string;
  summary: string;
}

export interface ScopeEstimateComparison {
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
  external_update_sent: boolean;
}

export interface ReleaseNoteOutcomeLink {
  release_note: string;
  issue_key: string;
  outcome_id: string;
  outcome_text: string;
  match_reason: string;
}

export interface ReleaseNotesTraceabilityReport {
  story_key: string;
  links: ReleaseNoteOutcomeLink[];
  tentative_links?: ReleaseNoteOutcomeLink[];
  unlinked_notes: string[];
  undocumented_outcomes: string[];
  withdrawn_leaks: string[];
  delivered_outcome_coverage_pct: number;
  external_update_sent: boolean;
}

export interface AdminSetupStep {
  source: string;
  category: string;
  description: string;
}

export interface AdminSetupReadinessReport {
  waiting_only_on_admin_setup: boolean;
  admin_setup_steps: AdminSetupStep[];
  non_admin_blockers: string[];
  summary: string;
  external_update_sent: boolean;
}
