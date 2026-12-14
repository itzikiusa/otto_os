// ⌘K "Open repository <name>" commands (architecture-2-05). Kept beside the
// shell's palette sources rather than in modules/git for now; pure, so the
// source effect only re-registers when the repo list or session folder changes.

import type { Command } from '../../lib/commands.svelte';
import type { Repo } from '../../lib/api/types';
import { isBroadNonProjectRootClient, normalizeMacPrivatePath } from '../../lib/fileUri.ts';

export function repoCommands(repos: readonly Repo[], go: (route: string) => void, folder?: string | null, workspaceId?: string | null): Command[] {
  // A session can be in a package inside a nested checkout. Label just the
  // deepest matching row, keeping its existing command id and usage history.
  let active: Repo | undefined;
  let depth = 0;
  if (folder && workspaceId) {
    for (const r of repos) {
      if (r.workspace_id !== workspaceId || isBroadNonProjectRootClient(r.path)) continue;
      const path = normalizeMacPrivatePath(r.path);
      if (path.length > depth && (folder === path || folder.startsWith(`${path}/`))) {
        active = r;
        depth = path.length;
      }
    }
  }
  return repos.map((r) => ({
    id: `repo.${r.id}`,
    title: `Open repository ${r.name}${r === active ? ' · Session repo' : ''}`,
    group: 'Git',
    keywords: `repository ${r.path}`,
    run: () => go(`git/${r.id}`),
  }));
}
