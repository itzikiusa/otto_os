// Cross-client sync for the shell-owned lists (lib/resourceSync.ts): the
// sidebar's workspace list and the Git store's repositories. Started once by
// the events client (lib/events.svelte.ts `start`); page-owned lists register
// their own `syncResource` / `useResourceSync`.
import { api, ApiError, getToken } from './api/client';
import type { WorkspaceWithRole } from './api/types';
import { appLive } from './live';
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
  // The lists also leave out a repository whose folder is gone, so ask about
  // each missing one before closing anything.
  const missing = await Promise.all(git.unlistedRepoIds().map(async (id) => ((await repoRemoved(id)) ? id : null)));
  let closed = 0;
  for (const id of missing) {
    if (!id) continue;
    if (git.openRepoIds.includes(id)) closed++;
    git.dropRepo(id);
  }
  if (closed) toasts.info('Repository removed', 'A repository you had open was removed from Otto or is no longer shared with you.');
}

/** Is this repository gone for this person? Any other failure keeps it. */
async function repoRemoved(id: string): Promise<boolean> {
  try {
    await api.bg.get(`/repos/${encodeURIComponent(id)}/status`);
    return false;
  } catch (e) {
    return e instanceof ApiError && (e.status === 404 || e.status === 403);
  }
}

let started = false;

/** Register the shell lists (idempotent). */
export function startShellResourceSync(): void {
  if (started || typeof window === 'undefined') return;
  started = true;
  syncResource({ kinds: ['workspace'], refetch: () => refreshWorkspaceList().catch(() => {}) });
  // The Git page lists every workspace's repositories, so once that list is
  // held a cue from any workspace counts.
  syncResource({ kinds: ['repo'], workspaceId: () => (git.allReposLoaded ? null : ws.currentId), refetch: () => refreshRepos().catch(() => {}) });
  // Repo changes sent while the socket was down are gone, and a restarted
  // daemon watches nothing until it is asked again.
  appLive.onResync(() => git.resyncLive());
}
