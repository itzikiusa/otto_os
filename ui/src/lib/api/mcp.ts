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
import { appLive } from '../live';
import { approvalFeed } from '../stores/approvalFeed.svelte';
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

const enc = encodeURIComponent;

export const mcpApi = {
  list: (wsId: Id) => api.get<McpServer[]>(`/workspaces/${enc(wsId)}/mcp-servers`),
  create: (wsId: Id, body: CreateMcpServerReq) =>
    api.post<McpServer>(`/workspaces/${enc(wsId)}/mcp-servers`, body),
  update: (id: Id, body: UpdateMcpServerReq) =>
    api.patch<McpServer>(`/mcp-servers/${enc(id)}`, body),
  remove: (id: Id) => api.del<void>(`/mcp-servers/${enc(id)}`),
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
let pendingRead: { promise: Promise<McpApproval[]>; signal?: AbortSignal } | null = null;
let pendingCache: { at: number; rows: McpApproval[] } | null = null;

// The phone has no Navigator watcher. Invalidate at the source before any
// debounced live query runs, even if the initial (empty) read just finished.
function invalidatePendingApprovals(): void {
  pendingRead = null;
  pendingCache = null;
}
appLive.on(['mcp_approval_changed'], event => {
  invalidatePendingApprovals();
  if (typeof event?.approval_id === 'string' && ['approved', 'denied', 'expired', 'cancelled', 'consumed'].includes(String(event.status))) {
    approvalFeed.settle(event.approval_id);
  }
});
appLive.onResync(invalidatePendingApprovals);

function fetchPendingApprovals(opts: { signal?: AbortSignal; force?: boolean } = {}): Promise<McpApproval[]> {
  const owner = approvalFeed.user;
  if (opts.force || owner !== approvalFeed.owner) invalidatePendingApprovals();
  approvalFeed.own(owner);
  if (pendingCache && Date.now() - pendingCache.at < 2_000) return Promise.resolve(pendingCache.rows);
  if (pendingRead && !pendingRead.signal?.aborted) return pendingRead.promise;
  // Share this generation here. The generic GET coalescer could join a
  // pre-event request that cannot yet contain the new approval.
  const promise = api.get<McpApproval[]>('/mcp/approvals?status=pending', opts.signal, { noDedupe: true })
    .then((rows) => {
      if (owner !== approvalFeed.user) return [];
      if (pendingRead?.promise !== promise) return pendingCache?.rows ?? [];
      pendingCache = { at: Date.now(), rows: approvalFeed.publish(rows ?? []) };
      return pendingCache.rows;
    })
    .finally(() => { if (pendingRead?.promise === promise) pendingRead = null; });
  pendingRead = { promise, signal: opts.signal };
  return promise;
}

export const mcpCpApi = {
  attention: approvalFeed,
  // --- registry / health / discovery ---
  cpList: (wsId: Id) => api.get<McpServerDetail[]>(`/workspaces/${enc(wsId)}/mcp/servers`),
  cpCreate: (wsId: Id, body: CreateMcpControlServerReq) =>
    api.post<McpServerDetail>(`/workspaces/${enc(wsId)}/mcp/servers`, body),
  cpGet: (id: Id) => api.get<McpServerWithTools>(`/mcp/servers/${enc(id)}`),
  cpUpdate: (id: Id, body: UpdateMcpControlServerReq) =>
    api.patch<McpServerDetail>(`/mcp/servers/${enc(id)}`, body),
  cpDelete: (id: Id) => api.del<void>(`/mcp/servers/${enc(id)}`),
  cpHealth: (id: Id) => api.post<McpServerDetail>(`/mcp/servers/${enc(id)}/health`),
  cpDiscover: (id: Id) => api.post<McpToolView[]>(`/mcp/servers/${enc(id)}/discover`),
  // --- OAuth sign-in of a remote server (tokens stay in the Keychain) ---
  cpOAuthStart: (id: Id, body: { client_id?: string; client_secret?: string }) =>
    api.post<{ authorization_url: string; authorization_host: string; server: string; server_host: string | null }>(`/mcp/servers/${enc(id)}/oauth/start`, body),
  cpOAuthStatus: (id: Id) => api.get<McpOAuthStatus>(`/mcp/servers/${enc(id)}/oauth`),
  cpOAuthSignOut: (id: Id) => api.del<void>(`/mcp/servers/${enc(id)}/oauth`),

  // --- tools + per-tool permission + the governed invoke (tester / gateway) ---
  cpTools: (id: Id) => api.get<McpToolView[]>(`/mcp/servers/${enc(id)}/tools`),
  cpPatchTool: (toolId: Id, body: PatchMcpToolReq) =>
    api.patch<McpToolView>(`/mcp/tools/${enc(toolId)}`, body),
  cpInvoke: (serverId: Id, name: string, body: McpInvokeReq) =>
    api.post<McpInvokeResp>(
      `/mcp/servers/${enc(serverId)}/tools/${encodeURIComponent(name)}/invoke`,
      body,
    ),

  // --- allowlists ---
  cpAllowlist: (wsId: Id) =>
    api.get<McpAllowlistEntry[]>(`/workspaces/${enc(wsId)}/mcp/allowlist`),
  cpSetAllowlist: (wsId: Id, body: SetMcpAllowlistReq) =>
    api.put<void>(`/workspaces/${enc(wsId)}/mcp/allowlist`, body),

  // --- policy-as-code ---
  cpPolicies: (wsId?: Id) =>
    api.get<McpPolicy[]>(`/mcp/policies${qs({ workspace_id: wsId })}`),
  cpCreatePolicy: (body: CreateMcpPolicyReq) => api.post<McpPolicy>(`/mcp/policies`, body),
  cpUpdatePolicy: (id: Id, body: UpdateMcpPolicyReq) =>
    api.patch<McpPolicy>(`/mcp/policies/${enc(id)}`, body),
  cpDeletePolicy: (id: Id) => api.del<void>(`/mcp/policies/${enc(id)}`),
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
    const owner = approvalFeed.user;
    approvalFeed.own(owner);
    if (approvalFeed.busy[id]) throw new Error('A decision is already in progress.');
    approvalFeed.busy[id] = body.approved ? 'approve' : 'deny';
    try {
      const res = await api.post<McpApproval>(`/mcp/approvals/${enc(id)}/decide`, body);
      if (owner === approvalFeed.user) {
        invalidatePendingApprovals();
        approvalFeed.settle(id);
      }
      return res;
    } catch (error) {
      // The daemon rejects an expired or already decided request with 409.
      // Its live event can arrive later, or be missed while reconnecting.
      if (owner === approvalFeed.user && (error as { status?: number })?.status === 409) {
        invalidatePendingApprovals();
        approvalFeed.settle(id);
      }
      throw error;
    } finally {
      if (approvalFeed.owner === owner) delete approvalFeed.busy[id];
    }
  },

  // --- audit + stats ---
  cpAudit: async (q: McpAuditQuery = {}): Promise<McpAuditPage> => {
    const res = await api.get<McpAuditPage | McpCallLogRow[]>(
      `/mcp/audit${qs({
        rule_id: q.rule_id,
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
    const page = Array.isArray(res)
      ? { rows: res, next_offset: (q.offset ?? 0) + (q.limit ?? 200), has_more: res.length > 0 }
      : res;
    // Older daemons ignore rule_id. Never label another rule's rows as this one.
    return q.rule_id ? { ...page, rows: page.rows.filter((r) =>
      r.decision === 'auto_approved' && r.decision_reason?.endsWith(`[rule ${q.rule_id}]`)) } : page;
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
  revoke: (id: Id) => api.del<void>(`/mcp/tokens/${enc(id)}`),
};
