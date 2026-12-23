import { api } from './client';
import type { CreateMcpTokenReq, CreateMcpTokenResp, Id, McpTokenInfo } from './types';

/**
 * Multiple scoped MCP tokens (the per-user / per-token access layer). Admin-only
 * (mcp:admin). The raw secret is returned exactly once on create. Apart from
 * ./mcp, which the shell loads for its approvals.
 */
export const mcpTokensApi = {
  list: () => api.get<{ tokens: McpTokenInfo[] }>(`/mcp/tokens`),
  create: (body: CreateMcpTokenReq) => api.post<CreateMcpTokenResp>(`/mcp/tokens`, body),
  revoke: (id: Id) => api.del<void>(`/mcp/tokens/${encodeURIComponent(id)}`),
};
