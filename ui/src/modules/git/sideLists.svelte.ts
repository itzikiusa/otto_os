// Lists a repository view reads on its own (stashes, worktrees, remotes, the
// reflog) follow changes made elsewhere: a terminal, an agent, another window.
// The store's `sideRev` says "look again" (stores/git.svelte.ts).
import { untrack } from 'svelte';
import { usePageActive } from '../../lib/pageActive.svelte';
import { QuietRefresh } from '../../lib/quietRefresh';
import { git } from '../../lib/stores/git.svelte';

/** Call during component init. `run` re-reads quietly: no loading state, and
 *  selection, scroll and typed text stay. */
export function useSideLists(repoId: () => string | null | undefined, run: (id: string) => unknown): void {
  const active = usePageActive();
  const refresh = new QuietRefresh(
    () => { const id = repoId(); return id ? run(id) : undefined; },
    () => untrack(active) && !document.hidden,
  );
  let seen: { id: string; rev: number } | null = null;
  $effect(() => {
    const id = repoId() ?? '';
    const rev = git.sideRev[id] ?? 0;
    const prev = seen;
    seen = { id, rev };
    if (prev && prev.id === id && prev.rev !== rev) untrack(() => refresh.request());
  });
  $effect(() => {
    if (active()) untrack(() => refresh.resume());
  });
  $effect(() => {
    const onShow = (): void => refresh.resume();
    document.addEventListener('visibilitychange', onShow);
    return () => {
      document.removeEventListener('visibilitychange', onShow);
      refresh.stop();
    };
  });
}
