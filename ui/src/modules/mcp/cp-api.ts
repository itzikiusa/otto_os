import { api } from '../../lib/api/client';
import type {
  CreateMcpAutoApproveReq,
  Id,
  McpAutoApproveList,
  McpAutoApproveRule,
  McpSessionAttach,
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

export interface McpApprovalPage {
  rows: import('../../lib/api/types').McpApproval[];
  next_offset: number;
  has_more: boolean;
}

export const mcpCpExtraApi = {
  /** A workspace's members — names for the approval "requested/decided by" labels. */
  members: (wsId: Id) => api.get<MemberEntry[]>(`/workspaces/${encodeURIComponent(wsId)}/members`),
  approvalsPaged: async (opts: { status?: string; limit?: number; offset?: number } = {}): Promise<McpApprovalPage> => {
    const params = new URLSearchParams({ paged: 'true' });
    if (opts.status) params.set('status', opts.status);
    if (opts.limit != null) params.set('limit', String(opts.limit));
    if (opts.offset != null) params.set('offset', String(opts.offset));
    const res = await api.get<McpApprovalPage | import('../../lib/api/types').McpApproval[]>(`/mcp/approvals?${params.toString()}`);
    if (Array.isArray(res)) {
      return { rows: res, next_offset: (opts.offset ?? 0) + res.length, has_more: false };
    }
    return res;
  },
  rotateToken: (id: Id) => api.post<RotateMcpTokenResp>(`/mcp/tokens/${id}/rotate`),
  sessionAttach: (wsId: Id) =>
    api.get<McpSessionAttach>(`/workspaces/${wsId}/mcp/session-attach`),
  setSessionAttach: (wsId: Id, body: UpdateMcpSessionAttachReq) =>
    api.patch<McpSessionAttach>(`/workspaces/${wsId}/mcp/session-attach`, body),
  gatewayTools: (wsId: Id) =>
    api.get<{ tools: McpGatewayToolRow[] }>(
      `/mcp/gateway/tools?workspace_id=${encodeURIComponent(wsId)}`,
    ),
  // Auto-approve rules: mutating otto.* tools that skip the per-call approval.
  autoApproveRules: () => api.get<McpAutoApproveList>(`/mcp/auto-approve`),
  createAutoApprove: (body: CreateMcpAutoApproveReq) =>
    api.post<McpAutoApproveRule>(`/mcp/auto-approve`, body),
  updateAutoApprove: (id: Id, body: UpdateMcpAutoApproveReq) =>
    api.patch<McpAutoApproveRule>(`/mcp/auto-approve/${encodeURIComponent(id)}`, body),
  deleteAutoApprove: (id: Id) => api.del<void>(`/mcp/auto-approve/${encodeURIComponent(id)}`),
};
