// Lists a repository view reads on its own (stashes, worktrees, remotes, the
// reflog) follow changes made elsewhere: a terminal, an agent, another window.
// The store's `sideRev` says "look again" (stores/git.svelte.ts).
import { untrack } from 'svelte';
import { usePageActive } from '../../lib/pageActive.svelte';
import { QuietRefresh } from '../../lib/quietRefresh';
import { git } from '../../lib/stores/git.svelte';

/** Call during component init. `run` re-reads quietly: no loading state, and
 *  selection, scroll and typed text stay. While `busy()` (reactive: an action
 *  or a first load of the view) a change waits, and is read when that ends. */
export function useSideLists(repoId: () => string | null | undefined, run: (id: string) => unknown, busy: () => boolean = () => false): void {
  const active = usePageActive();
  const ready = (): boolean => active() && !busy();
  const refresh = new QuietRefresh(
    async () => {
      const id = repoId();
      if (!id) return;
      await run(id);
      if (untrack(busy)) refresh.request(); // work began meanwhile, so `run` dropped its answer
    },
    () => untrack(ready) && !document.hidden,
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
    if (ready()) untrack(() => refresh.resume());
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
