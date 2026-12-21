// Vault v3 API — file-backed markdown vaults (the docs home).
// Mirrors docs/contracts/api.md "Vault v3" + crates/otto-vault/src/http.rs.

import { api, postBlob } from './client';
import type {
  OkfReport,
  Vault,
  VaultBacklink,
  VaultBacklinkPage,
  VaultDirListing,
  VaultDocsRun,
  VaultDocsReviewSkill,
  VaultGraphPayload,
  VaultNote,
  VaultNoteMeta,
  VaultRenameResult,
  VaultAttachment,
  VaultSearchHit,
  VaultSearchIndexStatus,
  VaultSearchPage,
  VaultSearchReq,
  VaultStatus,
  VaultSwitchHit,
  VaultTagCount,
  VaultTrashEntry,
  VaultRevision,
  VaultRevisionDetail,
} from './types';

const enc = encodeURIComponent;
const base = (ws: string) => `/workspaces/${enc(ws)}/vault/vaults`;

export function listVaults(ws: string) {
  return api.get<Vault[]>(base(ws));
}

export function createVault(ws: string, body: { name: string; root_path?: string; okf?: boolean }) {
  return api.post<Vault>(base(ws), body);
}

export function patchVault(ws: string, id: number, body: { name?: string; okf?: boolean }) {
  return api.patch<Vault>(`${base(ws)}/${id}`, body);
}

export function deleteVault(ws: string, id: number) {
  return api.del<void>(`${base(ws)}/${id}`);
}

export function rescanVault(ws: string, id: number) {
  return api.post<VaultStatus>(`${base(ws)}/${id}/rescan`, {});
}

export function vaultStatus(ws: string, id: number) {
  return api.get<VaultStatus>(`${base(ws)}/${id}/status`);
}

export function vaultDir(ws: string, id: number, path: string) {
  return api.get<VaultDirListing>(`${base(ws)}/${id}/dir?path=${enc(path)}`);
}

export function vaultNote(ws: string, id: number, path: string) {
  return api.get<VaultNote>(`${base(ws)}/${id}/note?path=${enc(path)}`);
}

export function writeVaultNote(
  ws: string,
  id: number,
  // `autosave`: an editor autosave — its history revision may coalesce with
  // the note's open one (5-min window) instead of minting a new revision.
  body: { path: string; content: string; if_hash?: string; autosave?: boolean },
) {
  return api.put<VaultNoteMeta>(`${base(ws)}/${id}/note`, body);
}

export function deleteVaultNote(ws: string, id: number, path: string) {
  return api.del<void>(`${base(ws)}/${id}/note?path=${enc(path)}`);
}

export function renameVaultPath(ws: string, id: number, from: string, to: string) {
  return api.post<VaultRenameResult>(`${base(ws)}/${id}/rename`, { from, to });
}

export function createVaultFolder(ws: string, id: number, path: string) {
  return api.post<void>(`${base(ws)}/${id}/folder`, { path });
}

/** One page of backlinks (100) from `offset`, with the total. A pre-paging
 *  daemon answers the bare array (see `toBacklinkPage`). */
export function vaultBacklinks(ws: string, id: number, path: string, offset = 0) {
  return api.get<VaultBacklinkPage | VaultBacklink[]>(`${base(ws)}/${id}/backlinks?path=${enc(path)}&offset=${offset}&with_total=true`);
}

export function vaultSearch(ws: string, id: number, req: VaultSearchReq) {
  return api.post<VaultSearchHit[]>(`${base(ws)}/${id}/search`, req);
}

/** Search with the index completeness (`index` while the index is rebuilding). */
export function vaultSearchPage(ws: string, id: number, req: VaultSearchReq) {
  return api.post<VaultSearchPage>(`${base(ws)}/${id}/search`, { ...req, with_index: true });
}

/** Rebuild (background; poll `vaultStatus().search_index`) or optimize the full-text index. */
export function vaultSearchIndex(ws: string, id: number, action: 'rebuild' | 'optimize') {
  return api.post<VaultSearchIndexStatus>(`${base(ws)}/${id}/search-index`, { action });
}

/** Save pasted/dropped bytes as a new attachment; returns the embed to insert. */
export function uploadVaultAttachment(ws: string, id: number, note: string | null, name: string, file: Blob) {
  const q = new URLSearchParams({ name });
  if (note) q.set('note', note);
  return postBlob<VaultAttachment>(`${base(ws)}/${id}/attachment?${q.toString()}`, file, file.type || 'application/octet-stream');
}

export function vaultSwitcher(ws: string, id: number, q: string) {
  return api.get<VaultSwitchHit[]>(`${base(ws)}/${id}/switcher?q=${enc(q)}`);
}

export function vaultTags(ws: string, id: number) {
  return api.get<VaultTagCount[]>(`${base(ws)}/${id}/tags`);
}

export interface VaultGraphQuery {
  mode?: 'full' | 'local';
  path?: string;
  depth?: number;
  tags?: boolean;
  orphans?: boolean;
  reserved?: boolean;
  ghosts?: boolean;
  edge_budget?: number;
}

export function vaultGraph(ws: string, id: number, q: VaultGraphQuery = {}) {
  const params = new URLSearchParams();
  for (const [k, v] of Object.entries(q)) {
    if (v !== undefined && v !== null) params.set(k, String(v));
  }
  const qs = params.toString();
  return api.get<VaultGraphPayload>(`${base(ws)}/${id}/graph${qs ? `?${qs}` : ''}`);
}

export function okfValidate(ws: string, id: number) {
  return api.post<OkfReport>(`${base(ws)}/${id}/okf/validate`, {});
}

export function okfIndexes(ws: string, id: number) {
  return api.post<{ written: number }>(`${base(ws)}/${id}/okf/indexes`, {});
}

/** URL of an attachment (needs the bearer — use with authedBlobUrl). */
export function assetPath(ws: string, id: number, path: string) {
  return `${base(ws)}/${id}/asset?path=${enc(path)}`;
}

// -- Docs agents — multi-writer documentation runs + per-note refine ---------

export interface VaultDocsRunReq {
  prompt: string;
  target_dir?: string; // vault-relative folder ("" = root)
  agents: { provider: string; model?: string }[]; // 1..=4
  summarizer?: { provider?: string; model?: string };
  /** Library skills injected into every writer + summarizer (≤4; prepared
   *  prompts pass e.g. `vault-repo-docs`; okf-authoring auto-adds on OKF). */
  skills?: string[];
  review?: {
    reviewers: {
      provider: string;
      model?: string;
      skill?: VaultDocsReviewSkill;
      focus?: string;
    }[];
    max_iterations?: number;
  };
}

export function runDocsAgents(ws: string, id: number, body: VaultDocsRunReq) {
  return api.post<VaultDocsRun>(`${base(ws)}/${id}/docs-agents/run`, body);
}

/** NOT ws-scoped — the run carries its ws and is checked server-side. */
export function docsRun(runId: string) {
  return api.get<VaultDocsRun>(`/vault/docs-agents/runs/${enc(runId)}`);
}

/** The vault's persisted runs (docs + refine), newest-first — live runs carry
 *  their fresher in-memory snapshot. Survives daemon restarts (history). */
export function listDocsRuns(ws: string, id: number, limit = 50) {
  return api.get<VaultDocsRun[]>(`${base(ws)}/${id}/docs-agents/runs?limit=${limit}`);
}

export function cancelDocsRun(runId: string) {
  return api.post<void>(`/vault/docs-agents/runs/${enc(runId)}/cancel`, {});
}

/** User disposition for a done_with_findings run: `ok` (accepted as-is) or
 *  `fixed` (findings addressed) — flips the run to `done` durably. */
export function resolveDocsRun(runId: string, outcome: 'ok' | 'fixed') {
  return api.post<VaultDocsRun>(`/vault/docs-agents/runs/${enc(runId)}/resolve`, { outcome });
}

/** Continue an INTERRUPTED docs run (a restart parks it): finished writers'
 *  drafts are reused, only unfinished writers re-run, then the summarizer. */
export function resumeDocsRun(runId: string) {
  return api.post<VaultDocsRun>(`/vault/docs-agents/runs/${enc(runId)}/resume`, {});
}

/** Explicit "Discard" for a finished run's `_drafts/docs-run-<id8>/` folder:
 *  soft-moved into the vault's `.trash/` (recoverable, never deleted). */
export function discardDocsRunDrafts(runId: string) {
  return api.post<VaultDocsRun>(`/vault/docs-agents/runs/${enc(runId)}/discard-drafts`, {});
}

/** History cleanup — deletes one TERMINAL run's durable row (409 while active). */
export function deleteDocsRun(runId: string) {
  return api.del<void>(`/vault/docs-agents/runs/${enc(runId)}`);
}

/** LIVE-run retry of one stuck writer (kills its session; a fresh one spawns). */
export function retryDocsAgent(runId: string, index: number) {
  return api.post<void>(`/vault/docs-agents/runs/${enc(runId)}/agents/${index}/retry`, {});
}

export function retryDocsSummarizer(runId: string) {
  return api.post<void>(`/vault/docs-agents/runs/${enc(runId)}/summarizer/retry`, {});
}

export function retryDocsReviewer(runId: string, iteration: number, index: number) {
  return api.post<void>(
    `/vault/docs-agents/runs/${enc(runId)}/review/rounds/${iteration}/reviewers/${index}/retry`,
    {},
  );
}

export function retryDocsRevision(runId: string, iteration: number) {
  return api.post<void>(
    `/vault/docs-agents/runs/${enc(runId)}/review/rounds/${iteration}/revision/retry`,
    {},
  );
}

/** LONG request — one turn per authenticated user/workspace/note; concurrent turns return 409. */
export function refineNote(
  ws: string,
  id: number,
  body: { path: string; prompt: string; provider?: string; model?: string },
) {
  return api.post<{ session_id: string; reply: string }>(
    `${base(ws)}/${id}/docs-agents/refine`,
    body,
  );
}

/** Poll the authenticated user's workspace/note binding after POSTing refine. */
export function refineSession(ws: string, id: number, path: string) {
  return api.get<{ session_id: string | null; running: boolean }>(
    `${base(ws)}/${id}/docs-agents/refine-session?path=${enc(path)}`,
  );
}

/** Detach only the caller's workspace/note binding; the next Send starts a fresh agent. */
export function resetRefineSession(ws: string, id: number, path: string) {
  return api.del<{ session_id: string | null; running: boolean }>(
    `${base(ws)}/${id}/docs-agents/refine-session?path=${enc(path)}`,
  );
}

// Recovery: reads are Viewer-gated; every restore requires Editor.
export function vaultTrash(ws: string, id: number) {
  return api.get<VaultTrashEntry[]>(`${base(ws)}/${id}/trash`);
}
export function restoreVaultTrash(ws: string, id: number, entry: string, destination?: string) {
  return api.post<{path: string}>(`${base(ws)}/${id}/trash/${enc(entry)}/restore`, {destination});
}
export function vaultHistory(ws: string, id: number, path = '', before?: string) {
  return api.get<VaultRevision[]>(`${base(ws)}/${id}/history?path=${enc(path)}${before ? `&before=${enc(before)}` : ''}`);
}
export function vaultRevision(ws: string, id: number, entry: string) {
  return api.get<VaultRevisionDetail>(`${base(ws)}/${id}/history/${enc(entry)}`);
}
export function restoreVaultRevision(ws: string, id: number, entry: string, version: 'before' | 'after', if_hash: string) {
  return api.post<void>(`${base(ws)}/${id}/history/${enc(entry)}/restore`, {version, if_hash});
}
