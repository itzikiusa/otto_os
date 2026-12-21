// Wire types for docs/contracts/context-operations.md. The local preview
// helpers use camelCase and omit some fields returned by the HTTP handlers.

import type { NewMemory } from './memory';

// Workspace context inspection

export interface CompareProvidersReq {
  left_provider: string;
  right_provider: string;
  cwd?: string | null;
}

export interface SideBySideOrderPreview {
  workspace_id: string;
  left: ProviderInstructionOrder;
  right: ProviderInstructionOrder;
  differences: OrderDifference[];
}

export interface ProviderInstructionOrder {
  workspace_id: string;
  cwd: string;
  provider: string;
  skipped: boolean;
  delivery_mode: string;
  instructions_file?: string;
  context_version: number;
  items: InstructionOrderItem[];
  total_tokens: number;
  total_lines: number;
  bundle_hash: string;
}

export interface InstructionOrderItem {
  index: number;
  section_id: string;
  title: string;
  category: string;
  origin: string;
  scope: string;
  delivery_channel: string;
  optional: boolean;
  included: boolean;
  line_count: number;
  byte_count: number;
  estimated_tokens: number;
  stale: boolean;
  stale_reason?: string;
}

export interface OrderDifference {
  section_id: string;
  left_index: number | null;
  right_index: number | null;
  detail: string;
}

export interface AuditContextReq {
  provider?: string | null;
  providers?: string[];
  cwd?: string | null;
  vault_root?: string | null;
  budget_tokens?: number | null;
  min_user_request_tokens?: number | null;
  named_codex_account?: boolean;
  agy_pty_mode?: boolean;
}

export interface AuditContextResp {
  token_breakdown: ContextTokenBreakdown;
  vault_references: VaultReferenceAudit[];
  reference_contributions: ReferenceContribution[];
  duplicate_skill_rules: DuplicateSkillRuleReport;
  provider_skips: ProviderSkipDiagnostic[];
  ignored_files: IgnoredFilesReport;
  bundle_comparison: BundleComparison;
}

export interface ContextTokenBreakdown {
  workspace_id: string;
  provider: string;
  total_tokens: number;
  budget_tokens: number;
  over_budget_tokens: number;
  sections: SectionTokenUsage[];
}

export interface SectionTokenUsage {
  section_id: string;
  label: string;
  category: string;
  bytes: number;
  lines: number;
  estimated_tokens: number;
  share_pct: number;
  optional: boolean;
  truncated: boolean;
}

export type ReferenceAuditStatus =
  | 'present'
  | 'missing_vault_doc'
  | 'missing_workspace_file'
  | 'external_url'
  | 'invalid_path';

export interface VaultReferenceAudit {
  workspace_id: string;
  reference: string;
  is_vault_ref: boolean;
  vault_doc_name?: string;
  resolved_path?: string;
  status: ReferenceAuditStatus;
  detail: string;
}

export type ReferenceContributionMode = 'path_only' | 'inlined_excerpt' | 'full_body';

export interface ReferenceContribution {
  workspace_id: string;
  reference: string;
  mode: ReferenceContributionMode;
  path_only: boolean;
  inlined_bytes: number;
  reason: string;
}

export interface DuplicateSkillRuleReport {
  skills_scanned: string[];
  duplicates: DuplicateSkillRule[];
  total_redundant_tokens: number;
}

export interface DuplicateSkillRule {
  normalized_rule: string;
  display_rule: string;
  occurrences: SkillRuleOccurrence[];
  redundant_tokens: number;
}

export interface SkillRuleOccurrence {
  skill_name: string;
  source_path: string;
  line: number;
  raw_text: string;
}

export interface ProviderSkipDiagnostic {
  workspace_id: string;
  provider: string;
  skipped_entirely: boolean;
  skipped_items: SkippedContextItem[];
  delivery_mechanism: string;
  recommendation: string;
}

export interface SkippedContextItem {
  item_kind: string;
  label: string;
  reason: string;
}

export interface IgnoredFilesReport {
  workspace_id: string;
  scanned_files: number;
  ignored: IgnoredContextFile[];
}

export interface IgnoredContextFile {
  workspace_id: string;
  path: string;
  reason: ExclusionReason;
  detail: string;
  matched_rule?: string;
  byte_size?: number;
}

export type ExclusionReason =
  | 'git_ignored'
  | 'otto_ignored'
  | 'secret_pattern'
  | 'binary_file'
  | 'size_limit'
  | 'symlink'
  | 'outside_workspace'
  | 'hidden_vcs_dir';

export interface BundleComparison {
  workspace_id: string;
  provider: string;
  has_previous_launch: boolean;
  changed: boolean;
  stale_since_launch: boolean;
  from_hash?: string;
  to_hash: string;
  from_version?: number;
  to_version: number;
  added_sections: string[];
  removed_sections: string[];
  modified_sections: BundleSectionDiff[];
  added_lines: number;
  removed_lines: number;
}

export interface BundleSectionDiff {
  heading: string;
  before_tokens: number;
  after_tokens: number;
  before_lines: number;
  after_lines: number;
}

export interface RepeatedInjectionCostInput {
  /** Required in JSON. The handler uses the workspace ID from the path. */
  workspace_id: string;
  file_path: string;
  byte_size: number;
  content_sample?: string | null;
  turns_per_session: number;
  sessions_per_week: number;
  input_price_per_million_usd: number;
  cache_read_multiplier: number;
  cache_hit_rate: number;
}

export interface RepeatedInjectionCostEstimate {
  workspace_id: string;
  file_path: string;
  tokens_per_injection: number;
  uncached_tokens_per_session: number;
  effective_billed_tokens_per_session: number;
  estimated_session_cost_usd: number;
  estimated_weekly_cost_usd: number;
  estimated_monthly_cost_usd: number;
  uncached_weekly_cost_usd: number;
  severity: CostSeverity;
  recommendation: string;
}

export type CostSeverity = 'low' | 'moderate' | 'high' | 'critical';

export interface DriftCheckReq {
  parent: AgentContextFingerprint;
  child: AgentContextFingerprint;
}

export interface AgentContextFingerprint {
  agent_id: string;
  parent_agent_id?: string | null;
  workspace_id: string;
  cwd: string;
  provider: string;
  context_version: number;
  bundle_hash: string;
  soul?: string | null;
  skills?: string[];
  decisions_hash: string;
  memory_ids?: string[];
  /** RFC 3339 timestamp. */
  captured_at: string;
}

export interface ContextDriftReport {
  workspace_id: string;
  parent_agent_id: string;
  child_agent_id: string;
  drifted: boolean;
  cross_workspace_mismatch: boolean;
  version_lag: number;
  severity: DriftSeverity;
  differences: ContextDriftItem[];
  recommended_action: string;
}

export interface ContextDriftItem {
  field: string;
  parent_value: string;
  child_value: string;
  detail: string;
}

export type DriftSeverity = 'none' | 'minor' | 'major' | 'cross_project_violation';

// Memory curation. Individual writes and scratch listings return Memory and
// Memory[] from ./memory. Provenance is encoded in Memory.provenance_json.

export interface NominateCanonicalReq {
  rationale: string;
  /** Includes the nominator. Defaults to 2 with a minimum of 1. */
  required_endorsements?: number;
}

export interface CanonicalNomination {
  status: CanonicalStatus;
  nominated_by: string;
  nominated_at: string;
  rationale: string;
  endorsed_by: string[];
  required_endorsements: number;
  promoted_at?: string;
  revoked_by?: string;
}

export type CanonicalStatus = 'nominated' | 'canonical' | 'revoked';

export interface MarkTemporaryReq {
  until_release: string;
  reason?: string | null;
}

export interface TemporaryDecisionPolicy {
  until_release: string;
  marked_by: string;
  marked_at: string;
  reason?: string;
  status: TemporaryDecisionStatus;
  expired_by_release?: string;
  expired_at?: string;
}

export type TemporaryDecisionStatus = 'active' | 'expired_on_release';

export interface ReleaseExpireReq {
  landed_release: string;
}

export interface ReleaseExpiryReport {
  workspace_id: string;
  landed_release: string;
  expired: ExpiredTemporaryDecision[];
}

export interface ExpiredTemporaryDecision {
  memory_id: string;
  title: string;
  until_release: string;
  landed_release: string;
}

export interface PrivateScratchReq {
  title: string;
  body: string;
  tags?: string[];
}

export interface ProposeTaskMemoryReq {
  memory: NewMemory;
  task_id: string;
  task_title: string;
  session_id?: string | null;
  task_url?: string | null;
}

export interface SourceTaskProvenance {
  task_id: string;
  task_title: string;
  workspace_id: string;
  session_id?: string;
  url?: string;
  recorded_by: string;
  recorded_at: string;
}

export interface TranscriptCorrectionReq {
  target_memory_id?: string | null;
  proposed_title: string;
  proposed_body: string;
  rationale: string;
  transcript_ref: TranscriptExcerptRef;
  kind?: string;
  tags?: string[];
}

export interface TranscriptExcerptRef {
  session_id: string;
  turn_index: number;
  message_id?: string | null;
  speaker: string;
  quote: string;
}

export interface TranscriptCorrectionProposal {
  proposal_id: string;
  workspace_id: string;
  target_memory_id?: string;
  reviewer_id: string;
  rationale: string;
  transcript_ref: TranscriptExcerptRef;
  status: CorrectionStatus;
  proposed_at: string;
  reviewed_by?: string;
  reviewed_at?: string;
}

export type CorrectionStatus = 'pending' | 'accepted' | 'rejected';

export interface DecisionHistoryEntry {
  memory_id: string;
  title: string;
  body: string;
  version: number;
  state: string;
  created_by: string;
  created_at: string;
  updated_at: string;
  source_ref?: string;
  canonical: boolean;
  temporary_until_release?: string;
}

export interface RecallRehearsalReq {
  prompt?: string;
  /** The handler always substitutes the authenticated user ID. */
  viewer?: string | null;
  language?: string | null;
  repository?: string | null;
  /** Zero or omitted defaults to 1,500 tokens. */
  token_budget?: number;
  /** Zero or omitted defaults to 10. Maximum 100. */
  k?: number;
  include_stale?: boolean;
  cwd?: string | null;
  landed_releases?: string[];
}

export interface RecallRehearsalResult {
  workspace_id: string;
  prompt: string;
  extracted_terms: string[];
  selected: RehearsedMemoryHit[];
  skipped: RehearsedMemoryHit[];
  total_tokens_used: number;
  token_budget: number;
  rendered_preview_md: string;
}

export interface RehearsedMemoryHit {
  memory_id: string;
  workspace_id: string;
  title: string;
  kind: string;
  score: number;
  estimated_tokens: number;
  included_in_budget: boolean;
  excluded_reason?: string;
  stale: boolean;
  canonical: boolean;
  explanation: RecallExplanation;
}

export interface RecallExplanation {
  query_terms: string[];
  matched_terms: MatchedTermDetail[];
  unmatched_terms: string[];
  coverage_ratio: number;
  boost_factors: string[];
  summary: string;
}

export interface MatchedTermDetail {
  term: string;
  matched_in: string[];
  weight: number;
  snippet?: string;
}
