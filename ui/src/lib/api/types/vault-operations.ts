// Contract mirror for docs/contracts/vault-operations.md.
// Request and response types follow otto-vault/src/{http,types}.rs.
import type { VaultNoteMeta } from './vault';

export interface VaultPathQuery {
  path: string;
}

export interface VaultOptionalPathQuery {
  path?: string;
}

export interface VaultOrphansQuery {
  days?: number;
}

export interface VaultRecordReadReq {
  path: string;
  at?: string | null;
}

export interface VaultOkfImpactReq {
  changed_paths?: string[];
  changed_symbols?: string[];
}

export interface VaultBulkWriteReq {
  writes: VaultBulkNoteWrite[];
}

export interface VaultOkfSourceClaim {
  resource: string;
  title?: string;
  id?: string;
  author?: string;
  last_modified?: string;
  section?: string;
  claim?: string;
  revision?: string;
}

export interface VaultOkfVerification {
  by: string;
  at: string;
  scope?: string;
}

export interface VaultImpactedClaim {
  heading?: string;
  paragraph_index: number;
  start_line: number;
  end_line: number;
  excerpt: string;
  matched_paths: string[];
  matched_sources: string[];
  needs_review: boolean;
  reason: string;
}

export interface VaultImpactedDoc {
  path: string;
  title: string;
  okf_type?: string;
  matched_paths: string[];
  matched_sources: VaultOkfSourceClaim[];
  verified: VaultOkfVerification[];
  latest_verified_at?: string;
  affected_claims: VaultImpactedClaim[];
  unaffected_verified_sections?: string[];
}

export interface VaultImpactReport {
  changed_paths: string[];
  changed_symbols?: string[];
  checked_notes: number;
  impacted_docs: VaultImpactedDoc[];
  unaffected_verified_notes: number;
}

export interface VaultBulkNoteWrite {
  path: string;
  content: string;
  /** Original SHA-256, or empty for creation. Otto derives a missing hash from base_content when supplied. */
  base_hash?: string | null;
  /** An existing note with different contents and no base hash or text queues a conflict. */
  base_content?: string | null;
  author?: string | null;
}

export type VaultBulkWriteStatus = 'applied' | 'merged' | 'conflict_queued' | 'unchanged';

export interface VaultBulkWriteOutcome {
  path: string;
  status: VaultBulkWriteStatus;
  disk_hash: string;
  external_hash?: string;
  incoming_hash: string;
  preserved_external_sections?: string[];
  applied_incoming_sections?: string[];
  conflicting_sections?: string[];
  conflict_id?: string;
  snapshot_id?: string;
}

export interface VaultBulkWriteBatchResult {
  applied: number;
  merged: number;
  conflicts: number;
  unchanged: number;
  outcomes: VaultBulkWriteOutcome[];
}

export interface VaultConflictEntry {
  id: string;
  path: string;
  created_at: string;
  author: string;
  base_hash?: string;
  external_hash: string;
  incoming_hash: string;
  conflicting_sections?: string[];
  merged_independent_sections?: string[];
  resolved: boolean;
  resolved_at?: string;
}

export interface VaultConflictDetail extends VaultConflictEntry {
  base?: string;
  external: string;
  incoming: string;
}

export type VaultResolveConflictReq =
  | { choice: 'external' | 'incoming'; if_hash: string; content?: string | null }
  | { choice: 'custom'; if_hash: string; content: string };

export type VaultKnowledgeSource = 'vault' | 'memory' | 'design';

export type VaultKnowledgeStatus = 'current' | 'superseded';

export interface VaultKnowledgeSearchReq {
  query?: string;
  vault_id?: number | null;
  sources?: VaultKnowledgeSource[];
  include_superseded?: boolean | null;
  limit?: number;
}

export interface VaultKnowledgeHit {
  source: VaultKnowledgeSource;
  uri: string;
  id: string;
  vault_id?: number;
  title: string;
  snippet: string;
  status: VaultKnowledgeStatus;
  superseded_by?: string;
  supersedes?: string[];
  updated_at: string;
  score: number;
}

export interface VaultKnowledgeSearchResp {
  hits: VaultKnowledgeHit[];
  searched_sources: VaultKnowledgeSource[];
  restricted_sources?: VaultKnowledgeSource[];
}

export interface VaultMovePreviewReq {
  from: string;
  to: string;
}

export interface VaultAffectedBacklinkPreview {
  source_path: string;
  source_title: string;
  raw_target: string;
  current_resolved: string | null;
  proposed_target: string;
  new_resolved: string | null;
  kind: string;
  missing_target: boolean;
  context: string;
}

export interface VaultFolderMovePreview {
  from: string;
  to: string;
  is_dir: boolean;
  moved_notes: [string, string][];
  affected_backlinks: VaultAffectedBacklinkPreview[];
  internal_rewrites: VaultAffectedBacklinkPreview[];
  missing_targets: string[];
}

export interface VaultAmbiguousCandidate {
  path: string;
  project: string;
  qualified_wikilink: string;
  rank_score: number;
  reason: string;
}

export interface VaultAmbiguousWikilink {
  src_path: string;
  raw_target: string;
  anchor: string | null;
  alias: string | null;
  candidates: VaultAmbiguousCandidate[];
}

export interface VaultQualifyWikilinkReq {
  path: string;
  raw_target: string;
  chosen_path: string;
  /** Accepted on the wire. The current link rewriter ignores this flag. */
  preserve_alias?: boolean;
  if_hash?: string | null;
}

export interface VaultQualifyWikilinkResp {
  path: string;
  qualified_target: string;
  resolved_path: string | null;
  missing_target: boolean;
  hash: string;
  links_rewritten: number;
}

export interface VaultOrphanReadershipEntry {
  path: string;
  title: string;
  total_reads: number;
  recent_reads: number;
  last_read_at?: string;
  archive_caution: boolean;
  recommendation: string;
}

export type VaultVerificationStatus =
  | 'human_verified'
  | 'machine_verified'
  | 'changed_since_verified'
  | 'stale'
  | 'unverified';

export type VaultSearchScope = 'all' | 'headings' | 'code' | 'prose';

export interface VaultScopedSearchReq {
  query?: string;
  scope?: VaultSearchScope;
  verification?: string | null;
  path_prefix?: string | null;
  limit?: number;
}

export interface VaultScopedSearchHit {
  path: string;
  title: string;
  scope: VaultSearchScope;
  line: number;
  heading?: string;
  code_lang?: string;
  snippet: string;
  verification: VaultVerificationStatus;
}

export type VaultAttributionLevel = 'inline' | 'section' | 'document' | 'unattributed';

export interface VaultParagraphProvenance {
  paragraph_index: number;
  heading?: string;
  start_line: number;
  end_line: number;
  excerpt: string;
  source_resource?: string;
  source_revision?: string;
  generated_by?: string;
  generated_at?: string;
  level: VaultAttributionLevel;
}

export interface VaultConfigKeyAuditReq {
  deleted_keys?: string[];
  replacements?: Record<string, string>;
  path_prefix?: string | null;
}

export interface VaultDeletedConfigFinding {
  path: string;
  heading?: string;
  line: number;
  key: string;
  replacement?: string;
  excerpt: string;
  in_code_block: boolean;
}

export interface VaultConfigKeyAuditReport {
  checked_notes: number;
  findings: VaultDeletedConfigFinding[];
}

export interface VaultApiDocDiffReq {
  before_path?: string | null;
  after_path?: string | null;
  before_content?: string | null;
  after_content?: string | null;
}

export type VaultApiFieldChangeKind =
  | 'added'
  | 'removed'
  | 'type_changed'
  | 'required_changed'
  | 'description_changed';

export interface VaultApiFieldChange {
  scope: string;
  field: string;
  kind: VaultApiFieldChangeKind;
  breaking: boolean;
  before_type?: string;
  after_type?: string;
  before_required?: boolean;
  after_required?: boolean;
  before_description?: string;
  after_description?: string;
}

export interface VaultApiDocDiffReport {
  breaking_count: number;
  non_breaking_count: number;
  changes: VaultApiFieldChange[];
}

export interface VaultRepeatedSectionOccurrence {
  path: string;
  heading: string;
  start_line: number;
  end_line: number;
}

export interface VaultSharedExtractionSuggestion {
  fingerprint: string;
  heading: string;
  suggested_shared_path: string;
  suggested_embed: string;
  occurrences: VaultRepeatedSectionOccurrence[];
  saved_lines: number;
  preview: string;
}

export interface VaultValidateExportAssetsReq {
  paths: string[];
}

export interface VaultAssetLinkCheck {
  source_path: string;
  line: number;
  raw_link: string;
  resolved_path?: string;
  exists: boolean;
  error?: string;
}

export interface VaultExportAssetValidationReport {
  export_ready: boolean;
  checked_notes: number;
  resolved_assets: VaultAssetLinkCheck[];
  broken_assets: VaultAssetLinkCheck[];
}

export interface VaultTemplateUpgradeReq {
  path: string;
  new_template: string;
  if_hash?: string | null;
  /** Defaults to false, which writes the upgrade. */
  dry_run?: boolean;
}

export interface VaultPreservedAnnotation {
  id: string;
  section?: string;
  content: string;
  placement: string;
}

export interface VaultTemplateUpgradeResp {
  path: string;
  upgraded_content: string;
  preserved_annotations: VaultPreservedAnnotation[];
  applied: boolean;
  hash?: string;
}

export interface VaultFrontmatterRepairReq {
  path: string;
  /** Used only for preview. Apply recomputes from disk. */
  content_override?: string | null;
  if_hash?: string | null;
}

export interface VaultFrontmatterRepairChange {
  field: string;
  action: string;
  before?: string;
  after: string;
  reason: string;
}

export interface VaultFrontmatterRepairPreview {
  path: string;
  needs_repair: boolean;
  changes: VaultFrontmatterRepairChange[];
  repaired_content: string;
  body_intact: boolean;
}

export interface VaultGraphSnapshotInput {
  nodes: string[];
  edges: [string, string][];
}

export interface VaultMoveClusterImpactReq {
  from: string;
  to: string;
  rewrite_links?: boolean;
  /** Compare this pre-move graph with the current indexed graph after a rescan. */
  previous_snapshot?: VaultGraphSnapshotInput | null;
}

export interface VaultDisconnectedClusterReport {
  from: string;
  to: string;
  components_before: number;
  components_after: number;
  newly_disconnected_clusters: string[][];
  broken_edges: [string, string][];
}

export type VaultRelationshipKind = 'wiki' | 'md' | 'embed' | 'supersedes' | 'incident' | 'source' | 'tag';

export interface VaultGraphExpandReq {
  focus_path: string;
  depth?: number;
  relationships?: VaultRelationshipKind[];
}

export interface VaultTypedGraphEdge {
  from: string;
  to: string;
  relationship: VaultRelationshipKind;
  resolved: boolean;
}

export interface VaultGraphExpandResp {
  focus_path: string;
  depth: number;
  allowed_relationships: VaultRelationshipKind[];
  nodes: string[];
  edges: VaultTypedGraphEdge[];
}

export interface VaultPackageCoverageReq {
  repo_root: string;
}

export interface VaultPackageCoverageItem {
  package_name: string;
  package_path: string;
  ecosystem: string;
  total_files: number;
  documented_files: number;
  coverage_pct: number;
  linked_notes: string[];
  verified_notes: number;
  undocumented_files: string[];
}

export interface VaultPackageCoverageReport {
  repo_root: string;
  packages: VaultPackageCoverageItem[];
  overall_coverage_pct: number;
}

export interface VaultClassifyFilesReq {
  repo_root: string;
  paths: string[];
}

export type VaultFileSymbolScanOutcome =
  | 'parsed_with_symbols'
  | 'parsed_no_symbols'
  | 'unsupported_parser'
  | 'read_failed';

export interface VaultFileSymbolClassification {
  path: string;
  outcome: VaultFileSymbolScanOutcome;
  language?: string;
  symbols?: string[];
  reason: string;
}

export interface VaultScanExclusionExplanation {
  path: string;
  excluded: boolean;
  metadata_only: boolean;
  rule_code: string;
  explanation: string;
  remediation: string;
}

export interface VaultReviewerDisagreement {
  id: string;
  path: string;
  section?: string;
  reviewers: string[];
  summary: string;
  source: string;
  resolved: boolean;
}

export interface VaultDocumentDisagreements {
  path: string;
  title: string;
  open_count: number;
  items: VaultReviewerDisagreement[];
}

export interface VaultRetrySectionReq {
  path: string;
  /** Unique heading or full path. Use an occurrence suffix such as #2 only without section_index. */
  heading: string;
  /** Zero-based index across the note's headings. When set, heading may be empty. */
  section_index?: number | null;
  replacement_body: string;
  if_hash?: string | null;
}

export interface VaultRetrySectionResp {
  path: string;
  heading: string;
  hash: string;
  untouched_sections: string[];
  section_replaced: boolean;
}

export interface VaultSupersedeDecisionReq {
  archived_path: string;
  replacement_path: string;
  reason?: string | null;
  if_hash?: string | null;
}

export interface VaultSupersedeDecisionResp {
  archived_path: string;
  replacement_path: string;
  archived_hash: string;
  replacement_hash: string;
  replacement_exists: boolean;
}

export interface VaultLinkIncidentStepReq {
  incident_path: string;
  runbook_path: string;
  step_heading: string;
  incident_id?: string | null;
  summary?: string | null;
}

export interface VaultRunbookStepIncident {
  incident_path: string;
  incident_id: string;
  runbook_path: string;
  step_heading: string;
  summary: string;
  step_exists: boolean;
  missing_target?: string;
}

export interface VaultOfflineBundleReq {
  paths: string[];
  include_linked_depth?: number;
  title?: string | null;
}

export interface VaultOfflineBundleDoc {
  path: string;
  title: string;
  anchor_id: string;
  verification: VaultVerificationStatus;
}

export interface VaultOfflineProcedureBundle {
  title: string;
  generated_at: string;
  documents: VaultOfflineBundleDoc[];
  missing_targets: string[];
  asset_validation: VaultExportAssetValidationReport;
  markdown: string;
  printable_html: string;
}

/** The two guarded operations return the ordinary note metadata. */
export type VaultResolveConflictResp = VaultNoteMeta;
export type VaultFrontmatterRepairResp = VaultNoteMeta;
