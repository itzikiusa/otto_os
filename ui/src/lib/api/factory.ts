// Factory REST client (Factory slice 1 contract). Live changes arrive as
// `factory_item_updated` events (lib/stores/factory.svelte.ts refetches on
// them); these calls are the reads and the actions.
import { api } from './client';
import type {
  CreateFactoryItemReq,
  FactoryControlReq,
  FactoryDiffResp,
  FactoryDirectionReq,
  FactoryGateReq,
  FactoryItemDetail,
  FactoryItemSummary,
  FactoryPatchReq,
  FactoryPrPreview,
  FactoryPullRequestReq,
} from './types';

const enc = encodeURIComponent;
const item = (id: string): string => `/factory/items/${enc(id)}`;

export function listFactoryItems(
  workspaceId: string,
  q: { state?: 'active' | 'done' | 'all'; limit?: number } = {},
  signal?: AbortSignal,
): Promise<{ items: FactoryItemSummary[] }> {
  const p = new URLSearchParams();
  if (q.state) p.set('state', q.state);
  if (q.limit) p.set('limit', String(q.limit));
  const qs = p.toString();
  return api.get(`/workspaces/${enc(workspaceId)}/factory/items${qs ? `?${qs}` : ''}`, signal);
}
export function createFactoryItem(workspaceId: string, req: CreateFactoryItemReq): Promise<FactoryItemDetail> {
  return api.post(`/workspaces/${enc(workspaceId)}/factory/items`, req);
}
export function getFactoryItem(id: string, signal?: AbortSignal): Promise<FactoryItemDetail> {
  return api.get(item(id), signal);
}
export function patchFactoryItem(id: string, req: FactoryPatchReq): Promise<FactoryItemDetail> {
  return api.patch(item(id), req);
}
export function controlFactoryItem(id: string, req: FactoryControlReq): Promise<FactoryItemDetail> {
  return api.post(`${item(id)}/control`, req);
}
/** 409 when the gate is already closed. */
export function resolveFactoryGate(id: string, gateId: string, req: FactoryGateReq): Promise<FactoryItemDetail> {
  return api.post(`${item(id)}/gates/${enc(gateId)}`, req);
}
export function directFactoryItem(id: string, req: FactoryDirectionReq): Promise<FactoryItemDetail> {
  return api.post(`${item(id)}/directions`, req);
}
/** The changed files; with `path`, also that file's unified `patch`. */
export function getFactoryDiff(id: string, path?: string, signal?: AbortSignal): Promise<FactoryDiffResp> {
  return api.get(`${item(id)}/diff${path ? `?path=${enc(path)}` : ''}`, signal);
}
export function previewFactoryPr(id: string, signal?: AbortSignal): Promise<FactoryPrPreview> {
  return api.get(`${item(id)}/pull-request/preview`, signal);
}
export function openFactoryPr(id: string, req: FactoryPullRequestReq): Promise<FactoryItemDetail> {
  return api.post(`${item(id)}/pull-request`, req);
}
/** Only when the item is done / stopped / failed; archives it (never the flow run, branch or PR). */
export function deleteFactoryItem(id: string): Promise<{ deleted: true }> {
  return api.del(item(id));
}
