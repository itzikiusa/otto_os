// Cross-client sync for the shell-owned lists (lib/resourceSync.ts): the
// sidebar's workspace list and the Git store's repositories. Started once by
// the events client (lib/events.svelte.ts `start`); page-owned lists register
// their own `syncResource` / `useResourceSync`.
import { api, getToken } from './api/client';
import type { WorkspaceWithRole } from './api/types';
import { ws } from './stores/workspace.svelte';
import { git } from './stores/git.svelte';
import { SCRATCH_WORKSPACE_ID } from './stores/sessionScope';
import { toasts } from './toast.svelte';
import { syncResource } from './resourceSync';

/** Re-read `/workspaces` after another client created, renamed, archived or
 *  changed the members of a workspace. With "All workspaces" on, the sessions of
 *  one that is new here come along. When the open workspace is gone (archived
 *  elsewhere, or this person was removed from it) the sidebar moves to the
 *  first remaining one and says so once. */
export async function refreshWorkspaceList(): Promise<void> {
  if (!ws.listSettled) return; // the boot load has it
  const token = getToken();
  const list = await api.get<WorkspaceWithRole[]>('/workspaces');
  if (token !== getToken()) return;
  ws.workspaces = list;
  void ws.refreshOtherSessions();
  const cur = ws.currentId;
  if (!cur || cur === SCRATCH_WORKSPACE_ID || list.some((w) => w.id === cur)) return;
  const next = list[0];
  if (next) await ws.select(next.id);
  toasts.info('Workspace closed', 'The workspace you had open was archived or is no longer shared with you.');
}

/** Re-read the repositories the Git store holds (this workspace's and, when
 *  loaded, every workspace's). A repo tab whose repository was removed
 *  elsewhere closes, with one calm note. */
export async function refreshRepos(): Promise<void> {
  const wid = git.reposLoadedFor;
  const reads: Promise<void>[] = [];
  if (wid) reads.push(git.loadRepos(wid, true, ws.workspaceById.get(wid)?.root_path, { fetchPrimaryStatus: false }));
  if (git.allReposLoaded) reads.push(git.loadAllRepos(true));
  await Promise.all(reads);
  if (!git.allReposLoaded || git.allReposError || git.allRepos.length === 0) return;
  const known = new Set(git.allRepos.map((r) => r.id));
  const gone = git.openRepoIds.filter((id) => !known.has(id));
  for (const id of gone) git.closeRepoTab(id);
  if (gone.length) toasts.info('Repository removed', 'A repository you had open was removed from Otto on another device.');
}

let started = false;

/** Register the shell lists (idempotent). */
export function startShellResourceSync(): void {
  if (started || typeof window === 'undefined') return;
  started = true;
  syncResource({ kinds: ['workspace'], refetch: () => refreshWorkspaceList().catch(() => {}) });
  syncResource({ kinds: ['repo'], workspaceId: () => ws.currentId, refetch: () => refreshRepos().catch(() => {}) });
}
