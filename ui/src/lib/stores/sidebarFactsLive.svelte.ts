// "3 to pull" beside Git and "2 open" beside Connections, right after the start
// and in every workspace, without opening either page. Loaded after first paint
// (shell/installShell.svelte.ts). It reads what those pages would read first and
// writes it where they keep it: the repositories of this workspace with the
// local status of the first few (no fetch from the remote), and, only when this
// device left database tabs open, the connection list that says which still
// exist. From then on the pages' own events keep both.
import { untrack } from 'svelte';
import { mapLimit } from '../poll';
import { auth } from './auth.svelte';
import { connectionList } from './connectionList.svelte';
import { isDbKind } from './database/model';
import { git } from './git.svelte';
import { workbenchOpenState } from './workbenchOpenState.svelte';
import { ws } from './workspace.svelte';

/** A status walks the working tree: enough for the repositories in daily use. */
const MAX_REPOS = 12;
const AT_ONCE = 2;

export function installSidebarFacts(): () => void {
  return $effect.root(() => {
    $effect(() => {
      const id = ws.currentId;
      if (auth.phase !== 'ready' || !id || !ws.listSettled || !auth.can('git', 'view')) return;
      const root = ws.current?.root_path;
      untrack(() => void git.loadRepos(id, false, root, { fetchPrimaryStatus: false }));
    });
    $effect(() => {
      if (auth.phase !== 'ready' || !auth.can('git', 'view')) return;
      const unread = git.repos.slice(0, MAX_REPOS).map((r) => r.id);
      let left = false;
      untrack(() => void mapLimit(unread.filter((id) => !(id in git.statusById)), AT_ONCE, async (id) => {
        // Another workspace, or a page read it meanwhile.
        if (!left && !(id in git.statusById)) await git.refreshStatus(id).catch(() => {});
      }));
      return () => { left = true; };
    });
    $effect(() => {
      if (auth.phase !== 'ready' || !ws.currentId || !auth.can('connections', 'view')) return;
      untrack(() => {
        if (workbenchOpenState.persistedDbIds().length) void connectionList.ensure();
      });
    });
    $effect(() => {
      if (!connectionList.loaded) return;
      const ids = connectionList.rows.filter((c) => isDbKind(c.kind)).map((c) => c.id);
      untrack(() => workbenchOpenState.hydratePersistedDbIds(ids));
    });
  });
}
