// Thin wrappers over the EXISTING workspace memory routes (docs/contracts/api.md
// "Memory layer" + "Vault governance"). No new endpoints.
import { api } from '../../../lib/api/client';
import type { Memory, MemoryHit, MemoryPatch, NewMemory } from '../../../lib/api/types/memory';

export interface ApiMatchedTermDetail {
  term: string;
  matched_in: string[];
  weight: number;
  snippet?: string | null;
}

export interface ApiRecallExplanation {
  query_terms: string[];
  matched_terms: ApiMatchedTermDetail[];
  unmatched_terms: string[];
  coverage_ratio: number;
  boost_factors: string[];
  summary: string;
}

export interface ApiRehearsedMemoryHit {
  memory_id: string;
  workspace_id: string;
  title: string;
  kind: string;
  score: number;
  estimated_tokens: number;
  included_in_budget: boolean;
  excluded_reason?: string | null;
  stale: boolean;
  canonical: boolean;
  explanation: ApiRecallExplanation;
}

export interface ApiRecallRehearsalReq {
  prompt: string;
  token_budget?: number;
  k?: number;
  language?: string;
  repository?: string;
  include_stale?: boolean;
}

export interface ApiRecallRehearsalResult {
  workspace_id: string;
  prompt: string;
  extracted_terms: string[];
  selected: ApiRehearsedMemoryHit[];
  skipped: ApiRehearsedMemoryHit[];
  total_tokens_used: number;
  token_budget: number;
  rendered_preview_md: string;
}

const w = (ws: string) => '/workspaces/' + encodeURIComponent(ws);
const m = (id: string) => encodeURIComponent(id);
export const memoryReviewApi = {
  list: (ws: string, includeInactive = false) => api.get<Memory[]>(w(ws) + '/memories?limit=200' + (includeInactive ? '&include_inactive=true' : '')),
  search: (ws: string, text: string) => api.post<MemoryHit[]>(w(ws) + '/memory/search', { text, k: 50 }),
  rehearse: (ws: string, body: ApiRecallRehearsalReq) => api.post<ApiRecallRehearsalResult>(w(ws) + '/memory/rehearse', body),
  create: (ws: string, body: NewMemory) => api.post<Memory>(w(ws) + '/memories', body),
  patch: (ws: string, id: string, body: MemoryPatch) => api.patch<Memory>(w(ws) + '/memories/' + m(id), body),
  setState: (ws: string, id: string, state: Memory['state']) => api.post<Memory>(w(ws) + '/memory/' + m(id) + '/state', { state }),
  forget: (ws: string, id: string) => api.post<{ undo_token: string }>(w(ws) + '/memory/' + m(id) + '/forget', {}),
  undo: (ws: string, id: string, undo_token: string) => api.post<Memory>(w(ws) + '/memory/' + m(id) + '/forget/undo', { undo_token }),
};
