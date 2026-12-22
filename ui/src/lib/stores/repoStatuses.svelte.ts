// The branch and status words a list shows (session rows, thread rows, the Git
// landing) stay live while the list is on screen: each repo is subscribed once,
// read once if nobody read it yet, and re-read when its files or HEAD change.
import { untrack } from 'svelte';
import { usePageActive } from '../pageActive.svelte';
import { git } from './git.svelte';

/** Repos all lists of this window keep live together. The daemon watches 32 at
 *  most (crates/otto-git/src/watch.rs MAX_WATCHED); the rest is for the Git
 *  page's own tabs. */
export const MAX_LIVE_REPOS = 24;

/** Shares the places between the lists, rows and panes on screen: what each
 *  asked for first goes first, so a long list never pushes out a single row. */
class LiveRepos {
  private readonly wants = new Map<unknown, readonly string[]>();
  private readonly held = new Map<string, () => void>();
  private settling = false;

  set(owner: unknown, ids: readonly string[]): void {
    this.wants.set(owner, ids);
    this.settleSoon();
  }

  drop(owner: unknown): void {
    if (this.wants.delete(owner)) this.settleSoon();
  }

  /** Once per burst: a row that re-renders drops and asks again at once. */
  private settleSoon(): void {
    if (this.settling) return;
    this.settling = true;
    queueMicrotask(() => {
      this.settling = false;
      this.settle();
    });
  }

  private settle(): void {
    const rank = new Map<string, number>();
    for (const ids of this.wants.values()) ids.forEach((id, i) => rank.set(id, Math.min(i, rank.get(id) ?? i)));
    // Between equals, one already live keeps its place.
    const order = [...rank].sort(([a, x], [b, y]) => x - y || Number(this.held.has(b)) - Number(this.held.has(a)));
    const next = new Set(order.slice(0, MAX_LIVE_REPOS).map(([id]) => id));
    for (const [id, off] of [...this.held]) {
      if (next.has(id)) continue;
      this.held.delete(id);
      off();
    }
    for (const id of next) if (!this.held.has(id)) this.held.set(id, git.subscribeRepo(id, true));
  }
}
export const liveRepos = new LiveRepos();

/** Call during component init. `ids` is reactive, most important first;
 *  repeats are fine. */
export function useRepoStatuses(ids: () => Iterable<string | null | undefined>): void {
  const active = usePageActive();
  const owner = {};
  const key = $derived.by(() => {
    if (!active()) return '';
    const out = new Set<string>();
    for (const id of ids()) if (id && out.size < MAX_LIVE_REPOS) out.add(id);
    return [...out].join('\n');
  });
  $effect(() => {
    if (!key) return;
    const list = key.split('\n');
    untrack(() => liveRepos.set(owner, list));
    return () => liveRepos.drop(owner);
  });
}
