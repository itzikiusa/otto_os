// MCP server APIs. Two surfaces share this module:
//
//  - `mcpApi` (legacy): per-workspace MCP-server *config* CRUD. Enabled servers
//    are merged into a workspace's `.mcp.json` when an agent session spawns.
//    Nothing is auto-enabled — `enabled` defaults off and is flipped per server.
//  - `mcpCpApi` (control plane): the governed registry — health, discovery,
//    per-tool permissions, allowlists, policy-as-code, approvals, audit, stats,
//    the governed tool tester, and the outward Otto-as-MCP-server admin. New
//    names (cp-prefixed) so the legacy config CRUD above is never disturbed.

import { api } from './client';
import type {
  CreateMcpControlServerReq,
  CreateMcpPolicyReq,
  CreateMcpServerReq,
  CreateMcpTokenReq,
  CreateMcpTokenResp,
  DecideMcpApprovalReq,
  EvaluateMcpReq,
  Id,
  ImportMcpPoliciesReq,
  ImportMcpPoliciesResp,
  McpApproval,
  McpApprovalCount,
  McpAuditPage,
  McpAuditQuery,
  McpAllowlistEntry,
  McpCallLogRow,
  McpEvaluatePreview,
  McpInvokeReq,
  McpInvokeResp,
  McpOttoServerStatus,
  McpTokenInfo,
  McpPolicy,
  McpPolicyExport,
  McpProfile,
  McpProfileList,
  McpProfileReq,
  McpServer,
  McpOAuthStatus,
  McpServerDetail,
  McpServerWithTools,
  McpToolStats,
  McpToolView,
  PatchMcpToolReq,
  SetMcpAllowlistReq,
  UpdateMcpControlServerReq,
  UpdateMcpOttoServerReq,
  UpdateMcpPolicyReq,
  UpdateMcpServerReq,
} from './types';

export const mcpApi = {
  list: (wsId: Id) => api.get<McpServer[]>(`/workspaces/${wsId}/mcp-servers`),
  create: (wsId: Id, body: CreateMcpServerReq) =>
    api.post<McpServer>(`/workspaces/${wsId}/mcp-servers`, body),
  update: (id: Id, body: UpdateMcpServerReq) =>
    api.patch<McpServer>(`/mcp-servers/${id}`, body),
  remove: (id: Id) => api.del<void>(`/mcp-servers/${id}`),
};

/** Build a `?key=value` query string from defined fields only. */
function qs(params: Record<string, string | number | undefined | null>): string {
  const parts: string[] = [];
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null && v !== '') {
      parts.push(`${encodeURIComponent(k)}=${encodeURIComponent(String(v))}`);
    }
  }
  return parts.length ? `?${parts.join('&')}` : '';
}

/** The governed MCP Control Plane surface (registry → tools → governance). */
let _paP: Promise<McpApproval[]> | null = null;
let _paC: { at: number; rows: McpApproval[] } | null = null;
function fetchPendingApprovals(opts: { signal?: AbortSignal; force?: boolean } = {}): Promise<McpApproval[]> {
  if (!opts.force && _paC && Date.now() - _paC.at < 2_000) return Promise.resolve(_paC.rows);
  if (!opts.force && _paP) return _paP;
  const p = api.get<McpApproval[]>('/mcp/approvals?status=pending', opts.signal).then((r) => ((_paC = { at: Date.now(), rows: r ?? [] }).rows)).finally(() => { if (_paP === p) _paP = null; });
  return (_paP = p);
}
const invalidatePendingApprovals = (): void => { _paC = null; };

export const mcpCpApi = {
  // --- registry / health / discovery ---
  cpList: (wsId: Id) => api.get<McpServerDetail[]>(`/workspaces/${wsId}/mcp/servers`),
  cpCreate: (wsId: Id, body: CreateMcpControlServerReq) =>
    api.post<McpServerDetail>(`/workspaces/${wsId}/mcp/servers`, body),
  cpGet: (id: Id) => api.get<McpServerWithTools>(`/mcp/servers/${id}`),
  cpUpdate: (id: Id, body: UpdateMcpControlServerReq) =>
    api.patch<McpServerDetail>(`/mcp/servers/${id}`, body),
  cpDelete: (id: Id) => api.del<void>(`/mcp/servers/${id}`),
  cpHealth: (id: Id) => api.post<McpServerDetail>(`/mcp/servers/${id}/health`),
  cpDiscover: (id: Id) => api.post<McpToolView[]>(`/mcp/servers/${id}/discover`),
  // --- OAuth sign-in of a remote server (tokens stay in the Keychain) ---
  cpOAuthStart: (id: Id, body: { client_id?: string; client_secret?: string }) =>
    api.post<{ authorization_url: string; authorization_host: string; server: string; server_host: string | null }>(`/mcp/servers/${id}/oauth/start`, body),
  cpOAuthStatus: (id: Id) => api.get<McpOAuthStatus>(`/mcp/servers/${id}/oauth`),
  cpOAuthSignOut: (id: Id) => api.del<void>(`/mcp/servers/${id}/oauth`),

  // --- tools + per-tool permission + the governed invoke (tester / gateway) ---
  cpTools: (id: Id) => api.get<McpToolView[]>(`/mcp/servers/${id}/tools`),
  cpPatchTool: (toolId: Id, body: PatchMcpToolReq) =>
    api.patch<McpToolView>(`/mcp/tools/${toolId}`, body),
  cpInvoke: (serverId: Id, name: string, body: McpInvokeReq) =>
    api.post<McpInvokeResp>(
      `/mcp/servers/${serverId}/tools/${encodeURIComponent(name)}/invoke`,
      body,
    ),

  // --- allowlists ---
  cpAllowlist: (wsId: Id) =>
    api.get<McpAllowlistEntry[]>(`/workspaces/${wsId}/mcp/allowlist`),
  cpSetAllowlist: (wsId: Id, body: SetMcpAllowlistReq) =>
    api.put<void>(`/workspaces/${wsId}/mcp/allowlist`, body),

  // --- policy-as-code ---
  cpPolicies: (wsId?: Id) =>
    api.get<McpPolicy[]>(`/mcp/policies${qs({ workspace_id: wsId })}`),
  cpCreatePolicy: (body: CreateMcpPolicyReq) => api.post<McpPolicy>(`/mcp/policies`, body),
  cpUpdatePolicy: (id: Id, body: UpdateMcpPolicyReq) =>
    api.patch<McpPolicy>(`/mcp/policies/${id}`, body),
  cpDeletePolicy: (id: Id) => api.del<void>(`/mcp/policies/${id}`),
  cpExportPolicies: () => api.get<McpPolicyExport>(`/mcp/policies/export`),
  cpImportPolicies: (body: ImportMcpPoliciesReq) =>
    api.post<ImportMcpPoliciesResp>(`/mcp/policies/import`, body),
  cpEvaluate: (body: EvaluateMcpReq) =>
    api.post<McpEvaluatePreview>(`/mcp/policies/evaluate`, body),

  // --- approvals ---
  cpApprovals: (status?: string) =>
    api.get<McpApproval[]>(`/mcp/approvals${qs({ status })}`),
  /** Shared coalesced fetch for `GET /mcp/approvals?status=pending` so shell
   *  triage, Home Today, and Threads MCP-ask cards share one request during
   *  boot and resync bursts instead of firing duplicate GETs. */
  cpPendingApprovals: (opts: { signal?: AbortSignal; force?: boolean } = {}): Promise<McpApproval[]> =>
    fetchPendingApprovals(opts),
  invalidatePendingApprovals,
  /** Badge count only (no rows): same visibility as `cpApprovals`. */
  cpApprovalsCount: (status?: string) =>
    api.get<McpApprovalCount>(`/mcp/approvals/count${qs({ status })}`),
  cpDecide: async (id: Id, body: DecideMcpApprovalReq): Promise<McpApproval> => {
    const res = await api.post<McpApproval>(`/mcp/approvals/${id}/decide`, body);
    invalidatePendingApprovals();
    return res;
  },

  // --- audit + stats ---
  cpAudit: async (q: McpAuditQuery = {}): Promise<McpAuditPage> => {
    const res = await api.get<McpAuditPage | McpCallLogRow[]>(
      `/mcp/audit${qs({
        server_id: q.server_id,
        tool: q.tool,
        decision: q.decision,
        limit: q.limit,
        offset: q.offset,
        paged: 'true',
      })}`,
    );
    // An older daemon ignores `paged` and returns the bare array: the best it
    // allows is "a non-empty page may have more".
    if (Array.isArray(res)) {
      return { rows: res, next_offset: (q.offset ?? 0) + (q.limit ?? 200), has_more: res.length > 0 };
    }
    return res;
  },
  cpStats: () => api.get<McpToolStats[]>(`/mcp/stats`),

  // --- outward Otto-as-MCP-server admin ---
  cpOttoServer: () => api.get<McpOttoServerStatus>(`/mcp/otto-server`),
  cpUpdateOttoServer: (body: UpdateMcpOttoServerReq) =>
    api.patch<McpOttoServerStatus>(`/mcp/otto-server`, body),

  // --- MCP profiles (named tool sets per session / connection) ---
  cpProfiles: () => api.get<McpProfileList>(`/mcp/profiles`),
  cpCreateProfile: (body: McpProfileReq) => api.post<McpProfile>(`/mcp/profiles`, body),
  cpUpdateProfile: (id: Id, body: McpProfileReq) =>
    api.patch<McpProfile>(`/mcp/profiles/${encodeURIComponent(id)}`, body),
  cpDeleteProfile: (id: Id) => api.del<void>(`/mcp/profiles/${encodeURIComponent(id)}`),
  cpSetDefaultProfile: (id: Id) =>
    api.post<McpProfile>(`/mcp/profiles/${encodeURIComponent(id)}/default`),
};

/**
 * Multiple scoped MCP tokens (the per-user / per-token access layer). Admin-only
 * (mcp:admin). The raw secret is returned exactly once on create.
 */
export const mcpTokensApi = {
  list: () => api.get<{ tokens: McpTokenInfo[] }>(`/mcp/tokens`),
  create: (body: CreateMcpTokenReq) => api.post<CreateMcpTokenResp>(`/mcp/tokens`, body),
  revoke: (id: Id) => api.del<void>(`/mcp/tokens/${id}`),
};
