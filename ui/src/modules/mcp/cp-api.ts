import { api } from '../../lib/api/client';
import type {
  CreateMcpAutoApproveReq,
  Id,
  McpCertRotationPreviewReq,
  McpCompareCatalogsReq,
  McpTransportHealthResp,
  McpUiDrivenPanesResp,
  PatchMcpToolReq,
  McpFindToolsReq,
  McpFindToolsResp,
  McpApproval,
  McpApprovalCursor,
  McpApprovalPage,
  McpAutoApproveList,
  McpAutoApproveRule,
  McpSessionAttach,
  McpSlackPreview,
  MemberEntry,
  RotateMcpTokenResp,
  UpdateMcpAutoApproveReq,
  UpdateMcpSessionAttachReq,
} from '../../lib/api/types';

import type {
  McpClientUpgradeSummary,
  McpClientVerificationRecord,
} from './clientVerification';
import type {
  ServerCapabilityDiffsResp,
  ToolCapabilityDiffResp,
} from './toolCapabilityDiff';
import type {
  AliasConflictReport,
  CatalogMigrationComparison,
  CatalogRefreshQueueSnapshot,
  CatalogToolEntry,
  SavedArgsValidationReport,
  ServerSchemaProvenanceState,
  TurnBoundaryDecision,
  WorkspaceVisibilityExplanation,
} from './catalogOps';
import type {
  AuthzFailureSummary,
  CallLatencyBreakdown,
  DiscoveryVsInvocationCostSummary,
  ScrubbedSupportExport,
  ToolTailLatencyRow,
} from './diagnostics';
import type {
  CertRotationImpactPreview,
  ConnectivityDiagnosis,
  ConnectivitySignal,
  ControlPlaneSettingSpec,
  ExternalClientEntry,
  ExternalClientInventoryResp,
  StaleSessionReport,
} from './sessionControl';
import type {
  AgentUiActivityGroup,
  HumanSelectionState,
  PaneFocusIntent,
  ReclaimAllResult,
} from './agentUiControl';

export interface McpGatewayToolRow {
  name: string;
  description?: string | null;
  server_id?: string;
  server_name?: string;
  tool?: string;
}

export const mcpCpExtraApi = {
  findTools: (body: McpFindToolsReq) =>
    api.post<McpFindToolsResp>('/mcp/otto-server/search', body),
  /** A workspace's members — names for the approval "requested/decided by" labels. */
  members: (wsId: Id) => api.get<MemberEntry[]>(`/workspaces/${encodeURIComponent(wsId)}/members`),
  approvalsPaged: async (
    opts: { status?: string; limit?: number; offset?: number; cursor?: McpApprovalCursor | null } = {},
  ): Promise<McpApprovalPage> => {
    const params = new URLSearchParams({ paged: 'true' });
    if (opts.status) params.set('status', opts.status);
    if (opts.limit != null) params.set('limit', String(opts.limit));
    if (opts.cursor) {
      params.set('before_created_at', opts.cursor.before_created_at);
      params.set('before_id', opts.cursor.before_id);
    } else if (opts.offset != null) params.set('offset', String(opts.offset));
    const res = await api.get<McpApprovalPage | McpApproval[]>(`/mcp/approvals?${params.toString()}`);
    if (Array.isArray(res)) {
      return { rows: res, next_offset: (opts.offset ?? 0) + res.length, has_more: false };
    }
    return res;
  },
  rotateToken: (id: Id) => api.post<RotateMcpTokenResp>(`/mcp/tokens/${encodeURIComponent(id)}/rotate`),
  sessionAttach: (wsId: Id) =>
    api.get<McpSessionAttach>(`/workspaces/${encodeURIComponent(wsId)}/mcp/session-attach`),
  setSessionAttach: (wsId: Id, body: UpdateMcpSessionAttachReq) =>
    api.patch<McpSessionAttach>(`/workspaces/${encodeURIComponent(wsId)}/mcp/session-attach`, body),
  gatewayTools: (wsId: Id) =>
    api.get<{ tools: McpGatewayToolRow[] }>(
      `/mcp/gateway/tools?workspace_id=${encodeURIComponent(wsId)}`,
    ),
  // Auto-approve rules: mutating otto.* tools that skip the per-call approval.
  autoApproveRules: () => api.get<McpAutoApproveList>(`/mcp/auto-approve`),
  previewSlack: (tool: string, args: Record<string, unknown>, sessionId?: string) =>
    api.post<McpSlackPreview>('/mcp/auto-approve/slack-preview', { tool, arguments: args, session_id: sessionId }),
  createAutoApprove: (body: CreateMcpAutoApproveReq) =>
    api.post<McpAutoApproveRule>(`/mcp/auto-approve`, body),
  updateAutoApprove: (id: Id, body: UpdateMcpAutoApproveReq) =>
    api.patch<McpAutoApproveRule>(`/mcp/auto-approve/${encodeURIComponent(id)}`, body),
  deleteAutoApprove: (id: Id) => api.del<void>(`/mcp/auto-approve/${encodeURIComponent(id)}`),
  // OT-24.01: independent per-client post-upgrade verification
  clientVerifications: () => api.get<McpClientUpgradeSummary>('/mcp/clients/verification'),
  verifyClient: (clientId: string, body?: Record<string, unknown>) =>
    api.post<McpClientVerificationRecord>(
      `/mcp/clients/${encodeURIComponent(clientId)}/verify`,
      body ?? {},
    ),
  verifyAllClients: () => api.post<McpClientUpgradeSummary>('/mcp/clients/verify-all', {}),
  // OT-24.02: structured capability diffs & hash-bound acknowledgement
  serverCapabilityDiffs: (serverId: Id) =>
    api.get<ServerCapabilityDiffsResp>(
      `/mcp/servers/${encodeURIComponent(serverId)}/capability-diffs`,
    ),
  toolCapabilityDiff: (toolId: Id) =>
    api.get<ToolCapabilityDiffResp>(
      `/mcp/tools/${encodeURIComponent(toolId)}/capability-diff`,
    ),
  acknowledgeTool: (toolId: Id, expectedCapabilityHash?: string | null) =>
    api.patch<import('../../lib/api/types').McpToolView>(
      `/mcp/tools/${encodeURIComponent(toolId)}`,
      (expectedCapabilityHash
        ? { acknowledge: true, expected_capability_hash: expectedCapabilityHash }
        : { acknowledge: true }) satisfies PatchMcpToolReq,
    ),
  // Pass 5: Catalog ops (OT-24.04..07, OT-24.13, OT-24.28)
  toolVisibility: (serverId: Id, toolName: string, wsId?: Id | null) =>
    api.get<WorkspaceVisibilityExplanation>(
      `/mcp/servers/${encodeURIComponent(serverId)}/tools/${encodeURIComponent(toolName)}/visibility${wsId ? `?workspace_id=${encodeURIComponent(wsId)}` : ''}`,
    ),
  compareCatalogs: (serverId: Id, directTools: CatalogToolEntry[], wsId?: Id | null) =>
    api.post<CatalogMigrationComparison>(
      `/mcp/servers/${encodeURIComponent(serverId)}/catalog-compare`,
      { direct_tools: directTools, ...(wsId ? { workspace_id: wsId } : {}) } satisfies McpCompareCatalogsReq,
    ),
  schemaProvenance: (serverId: Id) =>
    api.get<ServerSchemaProvenanceState>(
      `/mcp/servers/${encodeURIComponent(serverId)}/schema-provenance`,
    ),
  validateSavedArgs: (serverId: Id, toolName: string, args: unknown) =>
    api.post<SavedArgsValidationReport>(
      `/mcp/servers/${encodeURIComponent(serverId)}/tools/${encodeURIComponent(toolName)}/validate-args`,
      { arguments: args },
    ),
  aliasConflicts: (wsId?: Id | null) =>
    api.get<AliasConflictReport>(
      `/mcp/servers/alias-conflicts${wsId ? `?workspace_id=${encodeURIComponent(wsId)}` : ''}`,
    ),
  refreshQueue: () => api.get<CatalogRefreshQueueSnapshot>('/mcp/catalog/refresh-queue'),
  queueRefresh: (body: { server_id: string; tool_name?: string; reason?: string; force_immediate?: boolean }) =>
    api.post<TurnBoundaryDecision>('/mcp/catalog/refresh-queue', body),
  notifyTurnBoundary: (sessionId: string, action: 'begin' | 'end', turnId?: string) =>
    api.post<{ action: string; session_id: string; snapshot: CatalogRefreshQueueSnapshot }>(
      '/mcp/catalog/refresh-queue/boundary',
      { session_id: sessionId, action, ...(turnId ? { turn_id: turnId } : {}) },
    ),
  // Pass 5: Diagnostics & telemetry (OT-24.08, OT-24.15, OT-24.24, OT-24.25, OT-24.29)
  latencyBreakdown: (opts?: { server_id?: string; tool?: string }) => {
    const p = new URLSearchParams();
    if (opts?.server_id) p.set('server_id', opts.server_id);
    if (opts?.tool) p.set('tool', opts.tool);
    const qs = p.toString();
    return api.get<{ rows: CallLatencyBreakdown[] }>(`/mcp/diagnostics/latency${qs ? `?${qs}` : ''}`);
  },
  authzFailures: () => api.get<AuthzFailureSummary>('/mcp/diagnostics/authz-failures'),
  discoveryVsInvokeCosts: () =>
    api.get<DiscoveryVsInvocationCostSummary>('/mcp/diagnostics/costs'),
  tailLatency: () => api.get<{ rows: ToolTailLatencyRow[] }>('/mcp/diagnostics/tail-latency'),
  supportExportForCall: (callId: Id) =>
    api.get<ScrubbedSupportExport>(`/mcp/audit/${encodeURIComponent(callId)}/support-export`),
  // Pass 5: Session & client control (OT-24.12, OT-24.14, OT-24.20..23)
  settingsSessionImpact: () =>
    api.get<{ settings: ControlPlaneSettingSpec[] }>('/mcp/settings/session-impact'),
  staleSessions: () => api.get<StaleSessionReport>('/mcp/sessions/stale-revisions'),
  transportHealth: () => api.get<McpTransportHealthResp>('/mcp/clients/transport-health'),
  daemonHealthOk: async (): Promise<boolean> => {
    try {
      await api.get<unknown>('/health');
      return true;
    } catch {
      return false;
    }
  },
  diagnoseConnectivity: (sig: ConnectivitySignal) =>
    api.post<ConnectivityDiagnosis>('/mcp/clients/diagnose-connectivity', sig),
  previewCertRotation: (body: McpCertRotationPreviewReq) => api.post<CertRotationImpactPreview>('/mcp/clients/cert-rotation-preview', body),
  externalClientInventory: () =>
    api.get<ExternalClientInventoryResp>('/mcp/clients/external-inventory'),
  upsertExternalClient: (body: {
    client_id: string;
    client_name: string;
    config_path: string;
    transport?: string;
    configured_revision?: number;
    pending_updates?: string[];
  }) => api.post<ExternalClientEntry>('/mcp/clients/external-inventory', body),
  ackExternalClient: (clientId: string) =>
    api.post<ExternalClientEntry>(
      `/mcp/clients/external-inventory/${encodeURIComponent(clientId)}/ack`,
      {},
    ),
  // Pass 5: Agent UI control safety & reclaim-all (OT-24.16..19)
  uiActivityTrail: () => api.get<{ groups: AgentUiActivityGroup[] }>('/mcp/ui-control/activity-trail'),
  uiFocusIntent: (body: {
    session_id: string;
    agent_name: string;
    turn_id?: string;
    tool_name: string;
    target_route: string;
    action_summary?: string;
    switches_focus?: boolean;
    policy_allowed?: boolean;
  }) => api.post<PaneFocusIntent>('/mcp/ui-control/focus-intent', body),
  uiSelectionState: () => api.get<HumanSelectionState>('/mcp/ui-control/selection-state'),
  setUiSelectionState: (body: {
    has_active_selection: boolean;
    selection_pane?: string | null;
    selection_length: number;
  }) => api.post<HumanSelectionState>('/mcp/ui-control/selection-state', body),
  uiDrivenPanes: () => api.get<McpUiDrivenPanesResp>('/mcp/ui-control/driven-panes'),
  reclaimAllPanes: () => api.post<ReclaimAllResult>('/mcp/ui-control/reclaim-all', {}),
};
