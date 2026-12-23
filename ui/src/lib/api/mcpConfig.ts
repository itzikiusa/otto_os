import { api } from './client';
import type { CreateMcpServerReq, Id, McpServer, UpdateMcpServerReq } from './types';

const enc = encodeURIComponent;

/**
 * Per-workspace MCP-server *config* CRUD (legacy). Enabled servers are merged
 * into a workspace's `.mcp.json` when an agent session spawns. Nothing is
 * auto-enabled — `enabled` defaults off and is flipped per server. Apart from
 * ./mcp, which the shell loads for its approvals.
 */
export const mcpApi = {
  list: (wsId: Id) => api.get<McpServer[]>(`/workspaces/${enc(wsId)}/mcp-servers`),
  create: (wsId: Id, body: CreateMcpServerReq) =>
    api.post<McpServer>(`/workspaces/${enc(wsId)}/mcp-servers`, body),
  update: (id: Id, body: UpdateMcpServerReq) =>
    api.patch<McpServer>(`/mcp-servers/${enc(id)}`, body),
  remove: (id: Id) => api.del<void>(`/mcp-servers/${enc(id)}`),
};
