// Contract mirror of docs/contracts/runtime-actions.md.
import type { RuntimeAccessMode, RuntimePromptReq, RuntimeProvider } from './agent-runtime';

// Provider switches, handoff and current session state
export type RuntimeSwitchCheckReq = Partial<Omit<RuntimePromptReq, 'submission_id' | 'depends_on'>>;

export interface RuntimeSwitchPreviewReq {
  provider?: string | null;
  account_id?: string | null;
  model?: string | null;
  effort?: string | null;
  incoming_text?: string;
  transfer?: RuntimeSwitchTransferOptions;
}

export interface RuntimeSwitchTransferOptions {
  excluded_turn_numbers?: number[];
  excluded_turn_ids?: string[];
  reattach_image_ids?: string[];
  confirmed_effort?: string | null;
}

export interface RuntimeSwitchPreviewResp {
  handoff: RuntimeAccountHandoffPreview;
  control_check: RuntimeProviderSwitchCheck;
  billing_flag: RuntimeFallbackBillingFlag;
  workspace_pin_decision?: RuntimeWorkspaceAccountDecision;
}

export interface RuntimeAccountHandoffPreview {
  source_account: RuntimeAccountIdentity;
  destination_account: RuntimeAccountIdentity;
  destination_model?: string;
  can_transfer: boolean;
  blocked_reason?: string;
  accounts_distinct: boolean;
  payload_text: string;
  tokenizer_estimate: RuntimeTokenizerEstimate;
  budget_report: RuntimeHandoffBudgetReport;
  available_images: RuntimeTurnImageRef[];
  reattached_images: RuntimeReattachedImageRef[];
  blocked_image_reattachments: RuntimeBlockedImageReattach[];
  excluded_turn_previews: RuntimeOmittedTurnPreview[];
  omitted_turn_previews: RuntimeOmittedTurnPreview[];
  isolation_notice: string;
}

export interface RuntimeAccountIdentity {
  provider: string;
  account_id?: string;
  label: string;
  profile_home?: string;
  available: boolean;
  unavailable_reason?: string;
}

export interface RuntimeTokenizerEstimate {
  tokenizer: RuntimeDestinationTokenizer;
  tokenizer_name: string;
  exact_match: boolean;
  is_estimate: boolean;
  tokens: number;
  fallback_tokens: number;
  char_count: number;
  byte_count: number;
}

export type RuntimeDestinationTokenizer =
  | 'open_ai_o200k'
  | 'open_ai_cl100k'
  | 'anthropic_claude'
  | 'gemini_sentence_piece'
  | 'generic_fallback';

export interface RuntimeHandoffBudgetReport {
  allowance: RuntimeDestinationAllowance;
  framing_tokens: number;
  pinned_reserved_tokens: number;
  pinned_required_tokens: number;
  mandatory_pinned_required_tokens: number;
  plan_tokens: number;
  transcript_tokens: number;
  total_tokens: number;
  remaining_tokens: number;
  pinned_kept: number;
  pinned_omitted: number;
  mandatory_pinned_omitted: number;
  plan_omitted: boolean;
  turns_kept: number;
  turns_omitted: number;
  turns_excluded: number;
  truncated: boolean;
  paused_for_overflow: boolean;
  overflow_tokens: number;
  tokenizer_name: string;
  tokenizer_exact: boolean;
  destination_estimated_tokens: number;
  target_supports_vision: boolean;
  omitted_pinned: RuntimeOmittedPinnedDecision[];
  omitted_turn_previews: RuntimeOmittedTurnPreview[];
  excluded_turn_previews?: RuntimeOmittedTurnPreview[];
  available_images?: RuntimeTurnImageRef[];
  reattached_images?: RuntimeReattachedImageRef[];
  blocked_image_reattachments?: RuntimeBlockedImageReattach[];
}

export interface RuntimeDestinationAllowance {
  context_window_tokens: number;
  headroom_tokens: number;
  incoming_prompt_tokens: number;
  handoff_tokens: number;
}

export interface RuntimeOmittedPinnedDecision {
  id?: string;
  text: string;
  source?: string;
  mandatory: boolean;
  estimated_tokens: number;
}

export interface RuntimeOmittedTurnPreview {
  turn_number: number;
  provider: string;
  estimated_tokens: number;
  summary: string;
  files_changed: number;
}

export interface RuntimeTurnImageRef {
  attachment_id: string;
  turn_id: string;
  turn_number: number;
  mime: string;
  name?: string;
}

export interface RuntimeReattachedImageRef {
  attachment_id: string;
  turn_id: string;
  turn_number: number;
  mime: string;
  name?: string;
}

export interface RuntimeBlockedImageReattach {
  attachment_id: string;
  turn_id: string;
  turn_number: number;
  mime: string;
  name?: string;
  reason: string;
}

export type RuntimeProviderSwitchCheck =
  | {
      status: 'compatible';
      from_provider: string;
      to_provider: string;
      checked_requirements: RuntimeControlRequirement[];
    }
  | ({ status: 'interrupted' } & RuntimeProviderSwitchConflict);

export interface RuntimeControlRequirement {
  control: RuntimeControlKind;
  required_level: string;
  source: string;
  reason: string;
}

export type RuntimeControlKind =
  | 'sandbox_confinement'
  | 'approval_trust_mode'
  | 'read_only_enforcement'
  | 'tool_mcp_allowlist'
  | 'network_guard'
  | 'structured_questions'
  | 'model_effort_lock';

export interface RuntimeProviderSwitchConflict {
  code: string;
  from_provider: string;
  to_provider: string;
  summary: string;
  unmet_controls: RuntimeUnmetControl[];
  suggested_adapters?: string[];
  effort_proposal?: RuntimeEffortMappingProposal;
  preserved_conversation: RuntimePreservedConversationState;
}

export interface RuntimeUnmetControl {
  control: RuntimeControlKind;
  required_level: string;
  destination_support: RuntimeControlSupport;
  source: string;
  explanation: string;
}

export type RuntimeControlSupport = 'unsupported' | 'partial' | 'full';

export interface RuntimeEffortMappingProposal {
  requested_effort: string;
  target_provider: string;
  target_account_id?: string;
  target_model?: string;
  supported_efforts: string[];
  suggested_effort?: string;
  direction: RuntimeEffortMappingDirection;
  requires_confirmation: boolean;
  confirmed_effort?: string;
  explanation: string;
}

export type RuntimeEffortMappingDirection = 'exact' | 'downgrade' | 'upgrade';

export interface RuntimePreservedConversationState {
  session_id: string;
  provider: RuntimeProvider;
  provider_slug: string;
  native_thread_id?: string;
  last_turn_id?: string;
  last_turn_ordinal: number;
  last_sequence: number;
  resumable: boolean;
}

export interface RuntimeFallbackBillingFlag {
  primary_label: string;
  fallback_label: string;
  crosses_billing_boundary: boolean;
  severity: RuntimeBillingBoundarySeverity;
  fallback_available: boolean;
  from_billing: RuntimeBillingArrangement;
  to_billing: RuntimeBillingArrangement;
  explanation: string;
}

export type RuntimeBillingBoundarySeverity = 'same_billing' | 'notice' | 'requires_confirmation';

export type RuntimeBillingArrangement =
  | { kind: 'subscription'; plan_name: string }
  | { kind: 'api_pay_per_token'; billing_org: string }
  | { kind: 'enterprise_contract'; tenant: string }
  | { kind: 'local_free' }
  | { kind: 'unknown' };

export interface RuntimeWorkspaceAccountDecision {
  workspace_id: string;
  provider: string;
  account_id?: string;
  label: string;
  verdict: RuntimeAccountPinVerdict;
  selectable: boolean;
  reason: string;
}

export type RuntimeAccountPinVerdict =
  | 'approved'
  | 'unapproved_blocked'
  | 'unapproved_warning'
  | 'provider_unavailable';

export interface RuntimeAccountLineageTrace {
  session_id: string;
  resumed_native_thread_id?: string;
  current_provider: string;
  current_account_id?: string;
  current_account_label: string;
  segments: RuntimeAccountHistorySegment[];
  hops: RuntimeAccountHop[];
  distinct_accounts: string[];
  has_account_changes: boolean;
  summary: string;
}

export interface RuntimeAccountHistorySegment {
  segment_index: number;
  provider: string;
  account_id?: string;
  account_label: string;
  isolation_key: string;
  model?: string;
  turn_ids: string[];
  turn_count: number;
  entered_via?: RuntimeAccountHopKind;
}

export type RuntimeAccountHopKind =
  | 'account_switch'
  | 'provider_switch'
  | 'provider_and_account_switch'
  | 'resume_recovery'
  | 'fresh_clear';

export interface RuntimeAccountHop {
  hop_index: number;
  boundary_item_id: string;
  ordinal: number;
  kind: RuntimeAccountHopKind;
  from_isolation_key: string;
  from_account_label: string;
  to_isolation_key: string;
  to_account_label: string;
  turns_handed_over: number;
  turns_omitted: number;
}

export interface RuntimeReasoningAckRecord {
  provider: string;
  account_id?: string;
  turn_id: string;
  requested_level?: string;
  acknowledged_level?: string;
  status: RuntimeReasoningAckStatus;
  acknowledged_at_ms?: number;
  summary: string;
}

export type RuntimeReasoningAckStatus =
  | 'not_requested'
  | 'pending_acknowledgement'
  | 'acknowledged'
  | 'overridden_by_provider'
  | 'dropped_unsupported'
  | 'rejected';

export interface RuntimeInPlaceSessionState {
  session_id: string;
  provider: string;
  account_id?: string;
  native_thread_id?: string;
  provider_available: boolean;
  supports_live_model_switch: boolean;
  supports_live_effort_switch: boolean;
  supported_models: string[];
  supported_efforts: string[];
  active_model?: string;
  active_effort?: string;
  process_generation: number;
  pending_change?: RuntimePendingInPlaceChange;
}

export interface RuntimePendingInPlaceChange {
  request_id: string;
  previous_model?: string;
  previous_effort?: string;
  requested_model?: string;
  requested_effort?: string;
}

export interface RuntimeFallbackBillingReq {
  target_provider: string;
  target_account_id?: string | null;
}

// Tool availability, adapter rehearsals and model selection

export interface RuntimeCompareToolsReq {
  requirements: RuntimeSubagentToolRequirements;
  candidates?: RuntimeCompareToolsCandidate[];
}

export interface RuntimeSubagentToolRequirements {
  required_tools?: string[];
  optional_tools?: string[];
  requires_mcp?: boolean;
  requires_shell?: boolean;
  requires_file_edit?: boolean;
  requires_web?: boolean;
}

export interface RuntimeCompareToolsCandidate {
  provider: RuntimeProvider;
  provider_slug?: string | null;
  account_id?: string | null;
}

export interface RuntimeSubagentToolComparisonReport {
  candidates: RuntimeSubagentToolCandidateReport[];
  recommended_provider?: string;
  recommended_account_id?: string;
}

export interface RuntimeSubagentToolCandidateReport {
  provider: string;
  account_id?: string;
  label: string;
  available: boolean;
  compatible: boolean;
  missing_required: string[];
  missing_optional: string[];
  summary: string;
}

export interface RuntimeActiveAdapterRecord {
  provider: RuntimeProvider;
  version: string;
  capabilities: RuntimeProviderCapabilities;
  activated_at: string;
  previous_version?: string;
  receipt?: RuntimeRehearsalReceipt;
}

export interface RuntimeProviderCapabilities {
  provider: RuntimeProvider;
  adapter_id: string;
  sandbox_confinement: RuntimeControlSupport;
  approval_modes: RuntimeAccessMode[];
  interactive_approval_gating: RuntimeControlSupport;
  read_only_enforcement: RuntimeControlSupport;
  plan_mode: boolean;
  tool_mcp_allowlist: RuntimeControlSupport;
  mcp_delivery: RuntimeMcpDeliverySupport;
  network_guard: RuntimeControlSupport;
  structured_questions: RuntimeControlSupport;
  supported_efforts: string[];
  supported_model_prefixes?: string[];
}

export type RuntimeMcpDeliverySupport = 'launcher' | 'protocol' | 'none';

export interface RuntimeRehearsalReceipt {
  receipt_id: string;
  provider: RuntimeProvider;
  candidate_version: string;
  previous_version?: string;
  passed_fixtures: string[];
  verified_capabilities: RuntimeCapabilityId[];
  rehearsed_at: string;
}

export type RuntimeCapabilityId =
  | 'handshake_init'
  | 'streaming_turn_delta'
  | 'tool_call_approval'
  | 'interactive_questions'
  | 'cancellation'
  | 'error_usage_framing';

export interface RuntimeRehearseCliReq {
  provider: RuntimeProvider;
  candidate_version: string;
  executable_path: string;
  probe_live_binary?: boolean;
  activate?: boolean;
}

export interface RuntimeRehearsalReport {
  provider: RuntimeProvider;
  candidate_version: string;
  retained_active_version?: string;
  outcome: RuntimeRehearsalOutcome;
  failed_fixtures?: string[];
  failed_capabilities?: RuntimeCapabilityId[];
  passed_fixtures?: string[];
  results: RuntimeFixtureResult[];
  summary: string;
  receipt?: RuntimeRehearsalReceipt;
}

export type RuntimeRehearsalOutcome = 'activated' | 'rejected' | 'passed_dry_run';

export interface RuntimeFixtureResult {
  fixture_id: string;
  capability: RuntimeCapabilityId;
  required: boolean;
  passed: boolean;
  mismatches?: RuntimeContractMismatch[];
  observed_events: number;
  observed_writes: number;
}

export interface RuntimeContractMismatch {
  step_index: number;
  fixture_id: string;
  capability: RuntimeCapabilityId;
  mismatch_kind: RuntimeMismatchKind;
  expected: string;
  observed: string;
  explanation: string;
}

export type RuntimeMismatchKind =
  | 'missing_or_malformed_prompt_id'
  | 'reserved_question_id_collision'
  | 'unsupported_option_schema'
  | 'unexpected_wire_shape'
  | 'dropped_required_control_field'
  | 'missing_expected_event'
  | 'driver_error'
  | 'fatal_protocol_error'
  | 'write_contract_violation'
  | 'invalid_json_payload'
  | 'no_fixtures_configured';

export interface RuntimeAdapterExecutableReport {
  provider: string;
  adapter_id: string;
  account_id?: string;
  requested_program: string;
  resolved_path?: string;
  resolution_source: RuntimeExecutableResolutionSource;
  available: boolean;
  error?: string;
}

export type RuntimeExecutableResolutionSource =
  | 'explicit_absolute_path'
  | 'path_lookup'
  | 'missing';

export interface RuntimeProviderLatencySummary {
  isolation_key: string;
  provider: string;
  account_id?: string;
  label: string;
  available: boolean;
  useful_sample_count: number;
  error_sample_count: number;
  median_ms?: number;
  p90_ms?: number;
  min_ms?: number;
  max_ms?: number;
  last_ms?: number;
}

export interface RuntimeSuggestModelsReq {
  required_modalities: RuntimeModelModality[];
  min_context_window?: number;
  preferred_tier: RuntimeModelTier;
  catalog: RuntimeCatalogModelDescriptor[];
  excluded_model_id?: string | null;
}

export type RuntimeModelModality =
  | 'text'
  | 'vision'
  | 'code'
  | 'tool_calling'
  | 'structured_json'
  | 'reasoning'
  | 'audio'
  | 'long_context';

export type RuntimeModelTier = 'fast' | 'balanced' | 'frontier';

export interface RuntimeCatalogModelDescriptor {
  provider: string;
  account_id?: string | null;
  model_id: string;
  display_name: string;
  modalities: RuntimeModelModality[];
  context_window: number;
  tier: RuntimeModelTier;
  provider_available: boolean;
}

export interface RuntimeEquivalentModelReport {
  required_modalities: RuntimeModelModality[];
  min_context_window: number;
  suggestions: RuntimeEquivalentModelSuggestion[];
  disqualified: RuntimeDisqualifiedModelCandidate[];
}

export interface RuntimeEquivalentModelSuggestion {
  provider: string;
  account_id?: string;
  model_id: string;
  display_name: string;
  tier: RuntimeModelTier;
  context_window: number;
  matched_modalities: RuntimeModelModality[];
  extra_modalities: RuntimeModelModality[];
  reason: string;
}

export interface RuntimeDisqualifiedModelCandidate {
  provider: string;
  account_id?: string;
  model_id: string;
  reason: string;
}

// Quotas, accounts and workspace settings

export interface RuntimeQuotasQuery {
  stale_after_ms?: number | null;
}

export interface RuntimeAccountQuotaComparisonRow {
  isolation_key: string;
  provider: string;
  account_id?: string;
  label: string;
  freshness: RuntimeQuotaFreshness;
  remaining_pct?: number;
  last_successful_at_ms?: number;
  last_probe_error?: string;
  reading_summary: string;
}

export type RuntimeQuotaFreshness = 'fresh' | 'stale' | 'provider_unavailable' | 'never_read';

export interface RuntimeRecordQuotaProbeReq {
  provider: string;
  account_id?: string | null;
  label: string;
  provider_available?: boolean;
  remaining_pct?: number | null;
  used_units?: number | null;
  limit_units?: number | null;
  resets_at_ms?: number | null;
  error?: string | null;
}

export interface RuntimeAccountQuotaSnapshot {
  provider: string;
  account_id?: string;
  label: string;
  provider_available: boolean;
  remaining_pct?: number;
  used_units?: number;
  limit_units?: number;
  resets_at_ms?: number;
  last_successful_at_ms?: number;
  last_probe_attempted_at_ms?: number;
  last_probe_error?: string;
}

export interface RuntimeWorkspaceAccountPinPolicy {
  workspace_id: string;
  approved_account_ids: string[];
  allow_default_cli: boolean;
  enforce_strict: boolean;
}

export type RuntimeSetWorkspaceAccountPinsReq = Partial<RuntimeWorkspaceAccountPinPolicy> & {
  workspace_id: string;
};

export interface RuntimeAccountImpactReq {
  provider: string;
  action: RuntimeProfileChangeAction;
}

export type RuntimeProfileChangeAction =
  | { action: 'rename'; new_display_name: string }
  | { action: 'retire' };

export interface RuntimeProfileChangeImpactReport {
  provider: string;
  account_id: string;
  stable_alias: string;
  action: RuntimeProfileChangeAction;
  affected_jobs: RuntimeAffectedJobEntry[];
  unaffected_job_count: number;
  blocks_immediate_retirement: boolean;
}

export interface RuntimeAffectedJobEntry {
  job_id: string;
  title: string;
  kind: RuntimeJobKind;
  workspace_id: string;
  severity: RuntimeJobImpactSeverity;
  explanation: string;
}

export type RuntimeJobKind = 'scheduled_task' | 'queued_prompt' | 'goal_loop' | 'background_run';

export type RuntimeJobImpactSeverity =
  | 'display_label_updated_alias_stable'
  | 'requires_migration_before_retire';

export interface RuntimeRetireAccountReq {
  target_account_id: string;
}

export interface RuntimeAccountRetirementReceipt {
  retired_account_id: string;
  provider: string;
  migrated_to_account_id: string | null;
  migrated_jobs: RuntimeJobMigrationRecord[];
  retired_at_ms: number;
  history_preserved: boolean;
}

export interface RuntimeJobMigrationRecord {
  job_id: string;
  from_account_id: string;
  to_account_id: string;
  to_alias: string;
}

export interface RuntimeRenameAccountReq {
  display_name: string;
}

export interface RuntimeAliasRenameResult {
  account_id: string;
  stable_alias: string;
  previous_display_name: string;
  new_display_name: string;
  alias_unchanged: boolean;
}

export interface RuntimeProviderAccountAliasRecord {
  account_id: string;
  provider: string;
  stable_alias: string;
  display_name: string;
  previous_display_names: string[];
  updated_at_ms: number;
}

export interface RuntimeProviderQuery {
  provider: string;
}

export interface RuntimeNativeLoginFailureRecord {
  failure_id: string;
  provider: string;
  account_id: string;
  account_label: string;
  profile_home_dir: string;
  env_var_name: string;
  cli_executable: string;
  exit_code?: number;
  sanitized_error: string;
  category: RuntimeLoginFailureCategory;
  occurred_at_ms: number;
  remediation: string;
}

export type RuntimeLoginFailureCategory =
  | 'expired_token'
  | 'keyring_locked'
  | 'enterprise_routing_conflict'
  | 'cli_missing'
  | 'browser_callback_timeout'
  | 'network_error'
  | 'unknown';

export type RuntimeGetLoginFailureResp = RuntimeNativeLoginFailureRecord | null;

export interface RuntimeRecordLoginFailureReq {
  provider: string;
  account_label?: string | null;
  profile_home_dir: string;
  cli_executable: string;
  exit_code?: number | null;
  raw_stderr: string;
}

export interface RuntimeSetBillingReq {
  provider: string;
  billing: RuntimeBillingArrangement;
}

export interface RuntimeOkResp {
  ok: boolean;
}

export interface RuntimeProfileOverrideReport {
  workspace_id: string;
  provider: string;
  account_id: string;
  account_label: string;
  profile_home: string;
  override_count: number;
  entries: RuntimeProfileSettingOverride[];
}

export interface RuntimeProfileSettingOverride {
  key: string;
  workspace_default?: string;
  native_profile_value?: string;
  effective_value: string;
  overridden_by_profile: boolean;
  source_file: string;
  explanation: string;
}

export interface RuntimeSetAccountSettingsReq {
  provider: string;
  profile_home?: string;
  source_file?: string;
  workspace_defaults?: Record<string, string> | null;
  profile_settings?: Record<string, string> | null;
}

export type * from './terminal-actions';
