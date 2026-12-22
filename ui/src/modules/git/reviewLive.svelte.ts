// Keeps one open review surface live: progress and new runs
// (`review_changed`), drafts edited, posted or declined elsewhere
// (`review_comment`), findings triaged elsewhere, and whatever was missed while
// the event socket was down. Call during component init.
import { onDestroy, untrack } from 'svelte';
import { api } from '../../lib/api/client';
import type { RepoReviewConfigResp } from '../../lib/api/types';
import { appLive } from '../../lib/live';
import { usePageActive } from '../../lib/pageActive.svelte';
import { useResourceSync } from '../../lib/resourceSync.svelte';
import { ReviewFollow, type ReviewFollowHost } from './reviewFollow';

export interface ReviewLiveHost extends Omit<ReviewFollowHost, 'ready'> {
  /** What the surface is for (a PR, a repository): a change starts over. */
  scope: () => string;
  /** True while an action of this surface is in flight (reactive). */
  busy?: () => boolean;
}

export function useReviewLive(host: ReviewLiveHost): ReviewFollow {
  const active = usePageActive();
  const ready = (): boolean => active() && !host.busy?.();
  const follow = new ReviewFollow({ current: host.current, reread: host.reread, ready: () => untrack(ready) });
  const offs = [
    appLive.on(['review_changed'], (ev) => follow.event(String(ev.review_id))),
    appLive.on(['finding_updated', 'finding_action_started'], (ev) => {
      if (ev.review_id === host.current()) follow.again();
    }),
    appLive.onResync(() => follow.resync()),
  ];
  // Our own writes count too: the Files overlay and the Review tab show the
  // same drafts.
  useResourceSync({ kinds: ['review_comment'], refetch: () => follow.again() });
  $effect(() => {
    if (ready()) untrack(() => follow.resume());
  });
  $effect(() => {
    host.scope();
    untrack(() => follow.reset());
  });
  onDestroy(() => {
    for (const off of offs) off();
    follow.stop();
  });
  return follow;
}

/** The one review a link opened, next to the live panel: its progress, its
 *  drafts and a resync re-read it. */
export function usePinnedReview(id: () => string | null | undefined, reload: (id: string) => unknown): void {
  const again = (): unknown => { const shown = id(); return shown ? reload(shown) : undefined; };
  onDestroy(appLive.on(['review_changed'], (ev) => { if (ev.review_id === id()) again(); }));
  onDestroy(appLive.onResync(() => { again(); }));
  useResourceSync({ kinds: ['review_comment'], refetch: again });
}

/** The repository's review config binding (for the badge next to "Configure
 *  agents…"), re-read when someone changes it. */
export function useRepoReviewConfig(repoId: () => string): { value: RepoReviewConfigResp | null } {
  let value = $state.raw<RepoReviewConfigResp | null>(null);
  let seq = 0;
  async function load(): Promise<void> {
    const rid = repoId();
    const mine = ++seq;
    try {
      const next = await api.get<RepoReviewConfigResp>(`/repos/${encodeURIComponent(rid)}/review-config`);
      if (mine === seq) value = next;
    } catch {
      /* only a badge: keep the last answer */
    }
  }
  $effect(() => {
    repoId();
    value = null;
    untrack(() => void load());
    return () => { seq++; };
  });
  useResourceSync({ kinds: ['review_config', 'settings'], refetch: load });
  return {
    get value() { return value; },
    set value(next) { seq++; value = next; },
  };
}
