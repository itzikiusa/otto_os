import { api } from '../../lib/api/client';
import type {
  CreateMcpAutoApproveReq,
  Id,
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
};
