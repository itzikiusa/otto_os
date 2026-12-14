import { api } from './client';
import type { RuntimeMcpReloadResp } from './types';

export function reloadRuntimeMcp(id: string): Promise<RuntimeMcpReloadResp> {
  return api.post<RuntimeMcpReloadResp>(`/runtime-sessions/${encodeURIComponent(id)}/mcp/reload`);
}
