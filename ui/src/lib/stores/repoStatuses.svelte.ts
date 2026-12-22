// The branch and status words a list shows (session rows, thread rows, the Git
// landing) stay live while the list is on screen: each repo is subscribed once,
// read once if nobody read it yet, and re-read when its files or HEAD change.
import { untrack } from 'svelte';
import { usePageActive } from '../pageActive.svelte';
import { git } from './git.svelte';

/** Repos one view keeps live. The daemon watches 32 at most, for all views
 *  together (crates/otto-git/src/watch.rs MAX_WATCHED). */
export const MAX_LIVE_REPOS = 24;

/** Call during component init. `ids` is reactive; repeats are fine. */
export function useRepoStatuses(ids: () => Iterable<string | null | undefined>): void {
  const active = usePageActive();
  const key = $derived.by(() => {
    if (!active()) return '';
    const out = new Set<string>();
    for (const id of ids()) if (id && out.size < MAX_LIVE_REPOS) out.add(id);
    return [...out].sort().join('\n');
  });
  $effect(() => {
    if (!key) return;
    const list = key.split('\n');
    const offs = untrack(() => list.map((id) => git.subscribeRepo(id, true)));
    return () => {
      for (const off of offs) off();
    };
  });
}
