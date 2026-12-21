// Wire types for docs/contracts/mcp-operations.md.

// Client identity and verification evidence

export type McpClientTransport = 'local_stdio' | 'direct_http' | 'paired_remote';

export type McpClientVerificationStatus =
  | 'verified'
  | 'partial'
  | 'stale'
  | 'failed'
  | 'unverified';

export interface McpClientRepair {
  code: string;
  title: string;
  steps: string[];
  command?: string | null;
}

export interface McpClientVerificationRecord {
  client_id: string;
  client_name: string;
  client_version?: string | null;
  transport: McpClientTransport;
  peer_label?: string | null;
  status: McpClientVerificationStatus;
  protocol_version?: string | null;
  daemon_version_seen?: string | null;
  daemon_version_matches: boolean;
  handshake_verified: boolean;
  catalog_verified: boolean;
  catalog_tool_count?: number | null;
  read_verified: boolean;
  read_tool_name?: string | null;
  last_probe_latency_ms?: number | null;
  handshake_at?: string | null;
  catalog_verified_at?: string | null;
  read_verified_at?: string | null;
  last_error?: string | null;
  repair?: McpClientRepair | null;
}

export interface McpClientUpgradeSummary {
  daemon_version: string;
  daemon_boot_id: string;
  upgraded_at: string;
  total: number;
  verified: number;
  partial: number;
  stale: number;
  failed: number;
  unverified: number;
  all_verified: boolean;
  clients: McpClientVerificationRecord[];
}

export interface McpVerifyClientReq {
  client_name?: string | null;
  client_version?: string | null;
  transport?: string | null;
  peer_label?: string | null;
  handshake_ok?: boolean | null;
  protocol_version?: string | null;
  catalog_ok?: boolean | null;
  catalog_tool_count?: number | null;
  read_ok?: boolean | null;
  read_tool_name?: string | null;
  latency_ms?: number | null;
  error?: string | null;
}

// Tool capability review

export type McpCapabilityChangeSeverity = 'expansion' | 'changed' | 'restriction';

export interface McpCapabilityChange {
  kind: string;
  field: string;
  severity: McpCapabilityChangeSeverity;
  summary: string;
  before?: unknown;
  after?: unknown;
}

export interface McpCapabilityDiff {
  tool_name: string;
  old_hash: string;
  new_hash: string;
  has_expansion: boolean;
  standing_permissions_suspended: boolean;
  summary: string;
  changes: McpCapabilityChange[];
}

export interface McpServerCapabilityDiffsResp {
  server_id: string;
  pending_count: number;
  diffs: Record<string, McpCapabilityDiff>;
}

export interface McpToolCapabilityDiffResp {
  tool_id: string;
  server_id: string;
  tool_name: string;
  capability_hash: string;
  baseline_hash: string | null;
  standing_permissions_suspended: boolean;
  diff: McpCapabilityDiff | null;
}

// Catalog visibility, migration and validation

export interface McpVisibilityFactor {
  stage: string;
  passed: boolean;
  summary: string;
}

export interface McpWorkspaceVisibilityExplanation {
  server_id: string;
  server_name: string;
  tool_name: string;
  home_workspace_id: string;
  target_workspace_id: string;
  visible: boolean;
  can_invoke: boolean;
  executed: boolean;
  decision: 'visible' | 'refused';
  summary: string;
  blocking_stage?: string | null;
  factors: McpVisibilityFactor[];
}

export interface McpCatalogToolEntry {
  name: string;
  description?: string | null;
  input_schema?: unknown;
  enabled?: boolean;
  require_approval?: boolean;
  denied_by_policy?: boolean;
}

export type McpMigrationToolStatus =
  | 'matched'
  | 'governance_restricted'
  | 'schema_diverged'
  | 'only_in_direct'
  | 'only_in_governed';

export interface McpMigrationToolComparison {
  tool_name: string;
  status: McpMigrationToolStatus;
  direct_present: boolean;
  governed_present: boolean;
  governed_invokable: boolean;
  schema_matches: boolean;
  summary: string;
}

export interface McpCatalogMigrationComparison {
  server_name: string;
  readiness: 'ready' | 'needs_review' | 'blocked';
  direct_count: number;
  governed_count: number;
  matched_count: number;
  restricted_count: number;
  diverged_count: number;
  missing_in_governed: number;
  added_in_governed: number;
  entries: McpMigrationToolComparison[];
}

export interface McpServerHandshakeProvenance {
  server_info_name: string;
  server_info_version: string;
  protocol_version: string;
  transport: string;
  captured_at: string;
}

export interface McpToolSchemaProvenance {
  server_id: string;
  server_name: string;
  tool_name: string;
  server_info_name: string;
  server_version: string;
  protocol_version: string;
  transport: string;
  schema_hash: string;
  captured_at: string;
  retained_historical?: boolean;
}

export interface McpServerSchemaProvenanceState {
  latest_handshake?: McpServerHandshakeProvenance | null;
  tools: Record<string, McpToolSchemaProvenance>;
}

export interface McpSavedArgIssue {
  path: string;
  code: string;
  expected: string;
  actual: string;
  message: string;
}

export interface McpSavedArgsValidationReport {
  tool_name: string;
  server_version?: string | null;
  valid: boolean;
  executed: boolean;
  decision: 'allowed' | 'refused';
  summary: string;
  issues: McpSavedArgIssue[];
}

export interface McpCatalogWorkspaceQuery {
  workspace_id?: string;
}

export interface McpCompareCatalogsReq {
  workspace_id?: string | null;
  direct_tools?: McpCatalogToolEntry[];
}

export interface McpValidateArgsReq {
  arguments?: unknown;
}

// Alias conflicts and refresh scheduling

export type McpAliasConflictKind = 'duplicate_target_different_alias' | 'duplicate_alias_different_target';

export interface McpServerAliasConflict {
  kind: McpAliasConflictKind;
  canonical_key: string;
  server_ids: string[];
  aliases: string[];
  summary: string;
  remediation: string;
}

export interface McpAliasConflictReport {
  has_conflicts: boolean;
  checked_servers: number;
  conflicts: McpServerAliasConflict[];
}

export type McpCatalogRefreshStatus = 'queued_for_turn_boundary' | 'ready_to_apply' | 'applied' | 'failed' | 'refused_mid_turn';

export interface McpQueuedCatalogRefresh {
  id: string;
  server_id: string;
  server_name: string;
  tool_name?: string | null;
  reason: string;
  requested_by: string;
  requested_at: string;
  status: McpCatalogRefreshStatus;
  blocking_sessions: string[];
  applied_at?: string | null;
  error?: string | null;
}

export interface McpCatalogRefreshQueueSnapshot {
  active_turns: string[];
  pending_count: number;
  applied_count: number;
  items: McpQueuedCatalogRefresh[];
}

export interface McpTurnBoundaryDecision {
  item_id?: string | null;
  server_id: string;
  tool_name?: string | null;
  decision: McpCatalogRefreshStatus;
  executed: boolean;
  blocking_sessions: string[];
  summary: string;
}

export interface McpQueueRefreshReq {
  server_id: string;
  tool_name?: string | null;
  reason?: string | null;
  force_immediate?: boolean;
}

export interface McpTurnBoundaryReq {
  session_id: string;
  action: 'begin' | 'end';
  turn_id?: string | null;
}

export type McpTurnBoundaryResp = {
  session_id: string;
  snapshot: McpCatalogRefreshQueueSnapshot;
} & (
  | { action: 'begin' }
  | { action: 'end'; released: McpQueuedCatalogRefresh[] }
);

// Call diagnostics and support exports

export interface McpCallLatencyBreakdown {
  call_id: string;
  server_id?: string | null;
  server_name?: string | null;
  tool: string;
  decision: string;
  executed: boolean;
  approval_wait_ms: number;
  queue_wait_ms: number;
  execution_ms: number;
  total_ms: number;
  recorded_at: string;
}

export interface McpPolicyFailureBucket {
  rule_key: string;
  rule_name: string;
  category: string;
  failure_count: number;
  executed_count: number;
  affected_tools: string[];
  sample_reason: string;
  last_seen_at?: string | null;
}

export interface McpAuthzFailureSummary {
  total_denied: number;
  total_allowed: number;
  total_executed_on_denial: number;
  buckets: McpPolicyFailureBucket[];
}

export interface McpServerCostRow {
  server_name: string;
  discovery_calls: number;
  discovery_bytes: number;
  discovery_est_tokens: number;
  invocation_calls: number;
  invocation_bytes: number;
  invocation_est_tokens: number;
  refused_calls: number;
  discovery_share_pct: number;
}

export interface McpDiscoveryVsInvocationCostSummary {
  total_discovery_calls: number;
  total_discovery_bytes: number;
  total_discovery_est_tokens: number;
  total_invocation_calls: number;
  total_invocation_bytes: number;
  total_invocation_est_tokens: number;
  total_refused_calls: number;
  discovery_share_pct: number;
  by_server: McpServerCostRow[];
}

export interface McpScrubbedSupportExport {
  format_version: number;
  exported_at: string;
  call_id: string;
  tool: string;
  server_name?: string | null;
  decision: string;
  executed: boolean;
  ok: boolean;
  decision_reason?: string | null;
  error?: string | null;
  latency_ms?: number | null;
  args_keys: string[];
  args_scrubbed: unknown;
  redaction_count: number;
  stripped_fields: string[];
}

export interface McpToolTailLatencyRow {
  server_id?: string | null;
  server_name?: string | null;
  tool: string;
  request_volume: number;
  executed_count: number;
  refused_count: number;
  error_count: number;
  avg_latency_ms: number;
  p50_latency_ms: number;
  p95_latency_ms: number;
  p99_latency_ms: number;
  max_latency_ms: number;
}

export interface McpLatencyQuery {
  server_id?: string;
  tool?: string;
}

export interface McpLatencyResp {
  rows: McpCallLatencyBreakdown[];
}

export interface McpTailLatencyResp {
  rows: McpToolTailLatencyRow[];
}

// Session configuration and external clients

export type McpSettingReloadScope = 'immediate' | 'new_client_session' | 'daemon_restart';

export interface McpControlPlaneSettingSpec {
  key: string;
  label: string;
  scope: McpSettingReloadScope;
  summary: string;
  affects_policy_enforcement: boolean;
}

export interface McpConfigRevisionChange {
  revision: number;
  changed_at: string;
  setting_key: string;
  summary: string;
  requires_new_session: boolean;
}

export interface McpActiveSessionRecord {
  session_id: string;
  client_name: string;
  transport: McpClientTransport;
  workspace_id?: string | null;
  connection_id?: string | null;
  config_revision: number;
  started_at: string;
  last_seen_at: string;
}

/** POST /mcp/sessions/{id}/retire. The local helper echoes its process UUID
 * in X-Otto-Client-Instance-Id. No other session data is returned. */
export interface McpRetireSessionResp {
  session_id: string;
  retired: boolean;
}

export interface McpStaleSessionEntry {
  session: McpActiveSessionRecord;
  revisions_behind: number;
  missed_changes: McpConfigRevisionChange[];
  requires_restart: boolean;
}

export interface McpStaleSessionReport {
  current_revision: number;
  active_sessions_total: number;
  stale_count: number;
  tracking_status?: 'tracked' | 'no_active_sessions' | 'unavailable' | string;
  stale_sessions: McpStaleSessionEntry[];
}

export interface McpTransportHealthBucket {
  transport: McpClientTransport;
  total_calls: number;
  executed_calls: number;
  succeeded_calls: number;
  failed_calls: number;
  refused_calls: number;
  success_rate_pct: number;
  p95_latency_ms: number;
  health_status: 'healthy' | 'degraded' | 'failing' | 'idle';
  tools_observed: string[];
  recent_errors: string[];
}

export interface McpConnectivitySignal {
  transport: McpClientTransport;
  tool_name: string;
  daemon_health_ok: boolean;
  helper_lease_id?: string | null;
  helper_alive?: boolean | null;
  helper_exit_code?: number | null;
  helper_signal?: string | null;
  error_message?: string | null;
  policy_denied?: boolean;
}

export type McpConnectivityCause = 'healthy' | 'helper_exited' | 'helper_state_unknown' | 'daemon_unreachable' | 'policy_refused';

export interface McpConnectivityDiagnosis {
  cause: McpConnectivityCause;
  tool_name: string;
  executed: boolean;
  title: string;
  explanation: string;
  next_steps: string[];
}

export interface McpPairedCertClientImpact {
  client_id: string;
  client_name: string;
  peer_label: string;
  transport: McpClientTransport;
  impact: 'will_disconnect' | 'grace_overlap' | 'offline_will_fail_reconnect' | 'unaffected_local';
  active_sessions: number;
  peer_online?: boolean;
  action_required: string;
}

export interface McpCertRotationImpactPreview {
  executed: boolean;
  decision: 'preview' | 'refused_unconfirmed' | 'unknown_target' | 'unknown_fingerprint';
  current_fingerprint: string;
  next_fingerprint: string;
  fingerprint_known?: boolean;
  target_peer?: string | null;
  grace_window_secs: number;
  affected_paired_clients: number;
  unaffected_local_clients: number;
  will_disconnect_immediately: number;
  offline_paired_clients?: number;
  clients: McpPairedCertClientImpact[];
  summary: string;
}

export interface McpExternalClientEntry {
  client_id: string;
  client_name: string;
  config_path: string;
  transport: McpClientTransport;
  configured_revision: number;
  current_revision: number;
  needs_manual_update: boolean;
  pending_updates: string[];
  last_confirmed_at?: string | null;
}

export interface McpExternalClientInventoryResp {
  current_revision: number;
  clients: McpExternalClientEntry[];
}

export interface McpSettingsSessionImpactResp {
  settings: McpControlPlaneSettingSpec[];
}

export interface McpObservedHelperStatus {
  owner_id: string;
  helper_lease_id: string;
  transport: McpClientTransport;
  client_name: string;
  alive: boolean;
  exit_code?: number;
  signal?: string;
  error_message?: string;
  observed_at: string;
}

export interface McpTransportHealthResp {
  transports: McpTransportHealthBucket[];
  helpers?: McpObservedHelperStatus[];
}

export interface McpCertRotationPreviewReq {
  target_peer?: string | null;
  current_fingerprint?: string;
  next_fingerprint: string;
  grace_window_secs?: number;
  confirmed?: boolean;
}

export interface McpUpsertExternalClientReq {
  client_id: string;
  client_name: string;
  config_path: string;
  transport?: string | null;
  configured_revision?: number | null;
  pending_updates?: string[];
}

// Agent UI control

export interface McpAgentUiActionRecord {
  id: string;
  session_id: string;
  agent_name: string;
  turn_id: string;
  tool_name: string;
  target_pane: string;
  target_route: string;
  action_summary: string;
  decision: 'allowed' | 'refused_policy' | 'suspended_human_selection' | 'reclaimed_by_user' | string;
  executed: boolean;
  timestamp: string;
}

export interface McpAgentUiActivityGroup {
  group_key: string;
  session_id: string;
  agent_name: string;
  turn_id: string;
  panes: string[];
  total_actions: number;
  allowed_actions: number;
  refused_actions: number;
  headline: string;
  started_at: string;
  last_at: string;
  actions: McpAgentUiActionRecord[];
}

export interface McpPaneFocusIntent {
  intent_id: string;
  session_id: string;
  agent_name: string;
  tool_name: string;
  target_pane: string;
  placement?: string | null;
  target_route: string;
  action_summary: string;
  will_switch_focus: boolean;
  decision: string;
  executed: boolean;
  reason: string;
  announced_at: string;
}

export interface McpHumanSelectionState {
  has_active_selection: boolean;
  selection_pane?: string | null;
  selection_length: number;
  updated_at?: string | null;
}

export interface McpDrivenPaneEntry {
  pane_key: string;
  session_id: string;
  agent_name: string;
  last_tool: string;
  placement?: string | null;
  target_route: string;
  acquired_at: string;
}

export interface McpReclaimAllResult {
  reclaimed_count: number;
  reclaimed_panes: string[];
  revoked_sessions: string[];
  actor: string;
  shortcut: string;
  reclaimed_at: string;
  summary: string;
}

export interface McpUiActivityTrailResp {
  groups: McpAgentUiActivityGroup[];
}

export interface McpUiDrivenPanesResp {
  panes: McpDrivenPaneEntry[];
  pending_intent?: McpPaneFocusIntent | null;
  selection?: McpHumanSelectionState | null;
}

export interface McpUiFocusIntentReq {
  session_id: string;
  agent_name: string;
  turn_id?: string | null;
  tool_name: string;
  target_route: string;
  action_summary?: string | null;
  switches_focus?: boolean;
  policy_allowed?: boolean;
}

export interface McpSelectionStateReq {
  has_active_selection: boolean;
  selection_pane?: string | null;
  selection_length?: number;
}
