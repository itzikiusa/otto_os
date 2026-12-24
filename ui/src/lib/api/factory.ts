// Factory REST client (Factory slice 1 contract). Live changes arrive as
// `factory_item_updated` events (lib/stores/factory.svelte.ts refetches on
// them); these calls are the reads and the actions.
import { api } from './client';
import type {
  AddFactoryRepositoryReq,
  BranchInfo,
  CreateFactoryItemReq,
  FactoryControlReq,
  FactoryDiffResp,
  FactoryDirectionReq,
  FactoryEarlierRun,
  FactoryGateReq,
  FactoryItemDetail,
  FactoryItemSummary,
  FactoryPatchReq,
  FactoryPreview,
  FactoryPreviewReq,
  FactoryPrPreview,
  FactoryPullRequestReq,
  FactoryReposResp,
  FactorySettings,
  FactorySettingsResp,
} from './types';

const enc = encodeURIComponent;
const inWs = (wid: string, rest: string): string => `/workspaces/${enc(wid)}/factory/${rest}`;
const item = (id: string): string => `/factory/items/${enc(id)}`;

export function listFactoryItems(
  workspaceId: string,
  q: { state?: 'active' | 'done' | 'all'; limit?: number } = {},
  signal?: AbortSignal,
): Promise<{
  items: FactoryItemSummary[];
  /** Slots taken = `working` + `waiting_for_you`. */
  running?: number;
  max_running?: number;
  working?: number;
  waiting_for_you?: number;
}> {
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
/** One more repository for the item's open run; the lead gives it its tasks. */
export function addFactoryRepository(id: string, req: AddFactoryRepositoryReq): Promise<FactoryItemDetail> {
  return api.post(`${item(id)}/repositories`, req);
}
const ofFile = (path?: string, task?: string | null): string => {
  const p = new URLSearchParams();
  if (path) p.set('path', path);
  if (task) p.set('task', task);
  const qs = p.toString();
  return qs ? `?${qs}` : '';
};
/** The changed files; with `path`, also that file's unified `patch`. With
 *  `task`, one being built: its unfinished changes instead of the branch's. */
export function getFactoryDiff(id: string, path?: string, signal?: AbortSignal, task?: string | null): Promise<FactoryDiffResp> {
  return api.get(`${item(id)}/diff${ofFile(path, task)}`, signal);
}
/** Where one mockup or picture of the changes is served (fetch it with the
 *  session's auth). HTML and SVG come as plain text: show them sandboxed. */
export function factoryFilePath(id: string, path: string, task?: string | null): string {
  return `${item(id)}/file${ofFile(path, task)}`;
}
/** `repo`: the repository's folder in a run that changed several. */
export function previewFactoryPr(id: string, repo = '', signal?: AbortSignal): Promise<FactoryPrPreview> {
  return api.get(`${item(id)}/pull-request/preview${repo ? `?repo=${enc(repo)}` : ''}`, signal);
}
export function openFactoryPr(id: string, req: FactoryPullRequestReq): Promise<FactoryItemDetail> {
  return api.post(`${item(id)}/pull-request`, req);
}
/** Only when the item is done / stopped / failed; archives it (never the flow run, branch or PR). */
export function deleteFactoryItem(id: string): Promise<{ deleted: true }> {
  return api.del(item(id));
}

/** Repositories registered here, in the other workspaces the person can open,
 *  and found on this Mac. `q` is matched on the daemon, before `limit`. */
export function listFactoryRepos(workspaceId: string, q: { q?: string; limit?: number } = {}, signal?: AbortSignal): Promise<FactoryReposResp> {
  const p = new URLSearchParams();
  if (q.q) p.set('q', q.q);
  if (q.limit) p.set('limit', String(q.limit));
  const qs = p.toString();
  return api.get(inWs(workspaceId, `repos${qs ? `?${qs}` : ''}`), signal);
}
/** The branches of the repository that holds `path`, registered or not. */
export function listFactoryBranches(workspaceId: string, path: string, signal?: AbortSignal): Promise<BranchInfo[]> {
  return api.get(inWs(workspaceId, `branches?path=${encodeURIComponent(path)}`), signal);
}
/** What a create would run. Creates nothing. */
export function previewFactoryItem(workspaceId: string, req: FactoryPreviewReq, signal?: AbortSignal): Promise<FactoryPreview> {
  return api.post(inWs(workspaceId, 'preview'), { request: '', ...req }, signal);
}
export function getFactorySettings(workspaceId: string, signal?: AbortSignal): Promise<FactorySettingsResp> {
  return api.get(inWs(workspaceId, 'settings'), signal);
}
export function putFactorySettings(workspaceId: string, settings: FactorySettings): Promise<FactorySettingsResp> {
  return api.put(inWs(workspaceId, 'settings'), settings);
}
/** Flow runs with no Factory item (started from Threads before), newest first. */
export function listEarlierRuns(workspaceId: string, signal?: AbortSignal): Promise<{ runs: FactoryEarlierRun[] }> {
  return api.get(inWs(workspaceId, 'runs'), signal);
}
