// Thin wrappers over the EXISTING workspace memory routes (docs/contracts/api.md
// "Memory layer" + "Vault governance"). No new endpoints.
import { api } from '../../../lib/api/client';
import type { Memory, MemoryHit, MemoryPatch, NewMemory } from '../../../lib/api/types/memory';

const w = (ws: string) => '/workspaces/' + encodeURIComponent(ws);
const m = (id: string) => encodeURIComponent(id);
export const memoryReviewApi = {
  list: (ws: string, includeInactive = false) => api.get<Memory[]>(w(ws) + '/memories?limit=200' + (includeInactive ? '&include_inactive=true' : '')),
  search: (ws: string, text: string) => api.post<MemoryHit[]>(w(ws) + '/memory/search', { text, k: 50 }),
  create: (ws: string, body: NewMemory) => api.post<Memory>(w(ws) + '/memories', body),
  patch: (ws: string, id: string, body: MemoryPatch) => api.patch<Memory>(w(ws) + '/memories/' + m(id), body),
  setState: (ws: string, id: string, state: Memory['state']) => api.post<Memory>(w(ws) + '/memory/' + m(id) + '/state', { state }),
  forget: (ws: string, id: string) => api.post<{ undo_token: string }>(w(ws) + '/memory/' + m(id) + '/forget', {}),
  undo: (ws: string, id: string, undo_token: string) => api.post<Memory>(w(ws) + '/memory/' + m(id) + '/forget/undo', { undo_token }),
};
