// Wire types for docs/contracts/context-actions.md. Times are RFC 3339 strings.
import type { AgentContextFingerprint } from './context-operations';
import type { Memory } from './memory';

export interface ThreadOptInEntry {
  id: string;
  title: string;
  provider: string;
  updated_at: string;
  eligible: boolean;
  private: boolean;
  opted_in: boolean;
}
export interface SetThreadOptInReq {
  opted_in: boolean;
}

// Launch responses always serialize the two lists, even if empty.
export interface ContextLaunchSnapshot extends AgentContextFingerprint {
  parent_agent_id?: string;
  soul?: string;
  skills: string[];
  memory_ids: string[];
}

export interface RequestBudgetReservation {
  context_window_tokens: number;
  min_user_request_tokens: number;
  response_headroom_tokens: number;
}

export interface RequestBudgetReq {
  /** Missing or null clears the workspace override. */
  request_budget?: RequestBudgetReservation | null;
}

export interface RequestBudgetResp {
  request_budget: RequestBudgetReservation | null;
}

export interface CheckConflictsReq {
  cwd?: string | null;
  extra_context_md?: string | null;
}

export type InstructionScope =
  | 'global_soul'
  | 'global_context'
  | 'workspace_extra'
  | 'workspace_goal'
  | 'workspace_decisions'
  | 'workspace_memory'
  | 'repo_rules'
  | 'repo_file'
  | 'skill'
  | 'session_extra';

export interface InstructionOrigin {
  scope: InstructionScope;
  label: string;
  source_path: string;
  /** One-based line in the source. */
  line: number;
  excerpt: string;
}

export type ConflictSeverity = 'blocking' | 'warning';

export interface InstructionConflict {
  id: string;
  topic: string;
  severity: ConflictSeverity;
  summary: string;
  origin_a: InstructionOrigin;
  origin_b: InstructionOrigin;
  resolution_prompt: string;
}

export interface ConflictReport {
  conflicts: InstructionConflict[];
  sources_inspected: string[];
}

export interface CheckConflictsResp {
  report: ConflictReport;
  owner_prompt: string;
  has_blocking: boolean;
  resolutions_applied: number;
}

export interface ConflictResolution {
  conflict_id: string;
  chosen_source_path: string;
  resolved_by: string;
  note?: string | null;
}

export interface ResolveConflictsReq {
  resolutions: ConflictResolution[];
}

export interface ResolveConflictsResp {
  saved: number;
  resolutions: ConflictResolution[];
}

export interface ReadReferenceReq {
  reference: string;
  cwd?: string | null;
  vault_root?: string | null;
}

export type ReferenceReadStatus = 'fresh' | 'stale_content_changed' | 'missing_now' | 'never_read';

export interface ReferenceReadRecord {
  workspace_id: string;
  reference: string;
  resolved_path: string;
  last_read_at: string;
  content_hash: string;
  byte_size: number;
  status: ReferenceReadStatus;
  current_hash?: string;
}

export interface ReadReferenceResp {
  record: ReferenceReadRecord;
  content: string;
}

export interface DecisionSnapshot {
  workspace_id: string;
  context_version: number;
  decisions_md: string;
  repo_rules_md: string;
  extra_context_md: string;
  goal_md: string;
  fingerprint: string;
  captured_at: string;
}

export type RuleChangeKind = 'added' | 'removed' | 'modified';

export interface RuleDiffLine {
  kind: RuleChangeKind;
  before?: string;
  after?: string;
}

export interface SectionDelta {
  field: string;
  label: string;
  changes: RuleDiffLine[];
}

export type UpdateConsentState =
  | { status: 'pending_review' }
  | { status: 'approved'; approved_by: string; approved_at: string; applied_turn?: number }
  | { status: 'deferred'; deferred_by: string; deferred_at: string; reason?: string };

export interface DecisionDeltaPacket {
  packet_id: string;
  session_id: string;
  workspace_id: string;
  from_version: number;
  to_version: number;
  from_fingerprint: string;
  to_fingerprint: string;
  sections: SectionDelta[];
  consent: UpdateConsentState;
  review_summary_md: string;
  agent_update_md: string;
  created_at: string;
}

export interface AppliedDecisionVersion {
  turn_number: number;
  context_version: number;
  fingerprint: string;
  packet_id?: string;
  approved_by?: string;
  applied_at: string;
}

export interface DecisionDeltaCheckResp {
  pending: DecisionDeltaPacket | null;
  active_snapshot: DecisionSnapshot | null;
  history: AppliedDecisionVersion[];
}

export interface DecisionPacketActionReq {
  packet_id: string;
  /** Used only when deferring. */
  reason?: string | null;
}

export interface DeliverDecisionTurnReq {
  turn_number: number;
}

export interface AppliedTurnUpdate {
  packet: DecisionDeltaPacket;
  version_record: AppliedDecisionVersion;
}

export type TurnDecisionOutcome =
  | { outcome: 'unchanged'; active_version: number; active_fingerprint: string }
  | { outcome: 'needs_owner_consent'; packet: DecisionDeltaPacket }
  | { outcome: 'delivered'; update: AppliedTurnUpdate };

export interface OmitNextTurnReq {
  sections: string[];
}

export interface OneTurnOmission {
  session_id: string;
  workspace_id: string;
  omitted_sections: string[];
  scheduled_by: string;
  scheduled_at: string;
  consumed: boolean;
  consumed_at?: string;
}

export interface OmitNextTurnResp {
  omission: OneTurnOmission;
  rejected: string[];
}

export interface RenderTurnContextReq {
  provider?: string | null;
  cwd?: string | null;
}

export interface PreparedTurnContext {
  workspace_id: string;
  session_id: string;
  provider: string;
  instructions_md: string;
  omitted_sections: string[];
  applied_omission: boolean;
}

export interface CodeRefSnapshot {
  path: string;
  content_hash: string;
  symbols?: string[];
  endpoints?: string[];
}

export interface ReleaseQuarantineReq {
  code_refs?: CodeRefSnapshot[] | null;
}

export type QuarantinedMemoriesResp = Memory[];
export type ReleaseQuarantineResp = Memory;
export type RejectTranscriptCorrectionResp = Memory;

export type InvalidationKind = 'file_deleted' | 'file_hash_changed' | 'symbol_missing' | 'endpoint_missing';

export interface InvalidationReason {
  kind: InvalidationKind;
  path: string;
  symbol?: string;
  expected_hash?: string;
  actual_hash?: string;
  detail: string;
}

export interface QuarantinedMemory {
  memory_id: string;
  title: string;
  reasons: InvalidationReason[];
}

export interface QuarantineReport {
  checked: number;
  fresh: number;
  already_quarantined: number;
  quarantined: QuarantinedMemory[];
}
