// The live tree's wiring for a mounted project tree (ideTreeLive has the logic). Call it while
// the component initialises: its effects end with the component.

import { untrack } from 'svelte';
import { appLive } from '../../../lib/live';
import { syncPollerWithPageActive, type PageActiveGetter } from '../../../lib/pageActive.svelte';
import { pollWhileVisible } from '../../../lib/poll';
import { IdeTreeLive, LEASE_BEAT, type IdeTreeLiveHost } from './ideTreeLive';

export function mountTreeLive(host: IdeTreeLiveHost, isPageActive: PageActiveGetter): IdeTreeLive {
  // The lease follows the project and its open folders.
  const treeLive = new IdeTreeLive(host);
  let leaseTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => {
    void host.target.root;
    void host.target.kind;
    void host.projectRoots;
    void host.expandedDirs;
    void host.childrenByDir;
    untrack(() => {
      if (leaseTimer) clearTimeout(leaseTimer);
      leaseTimer = setTimeout(() => { leaseTimer = null; treeLive.sync(); }, 250);
    });
  });
  $effect(() => {
    // Back to the window (Remote SSH's only refresh), or events were lost.
    const catchUp = (): void => {
      if (document.visibilityState === 'visible' && isPageActive()) treeLive.onFocus();
    };
    const offChanged = appLive.on(['ide_fs_changed'], (ev) => treeLive.apply(String(ev.client_id), (ev.dirs as string[] | undefined) ?? []));
    const offResync = appLive.onResync(() => treeLive.onResync());
    // Paused while hidden: the lease then lapses and the return to the window re-posts it.
    const beat = pollWhileVisible(() => treeLive.sync(true), LEASE_BEAT);
    const stopBeatSync = syncPollerWithPageActive(beat, isPageActive);
    window.addEventListener('focus', catchUp);
    document.addEventListener('visibilitychange', catchUp);
    return () => {
      offChanged(); offResync(); stopBeatSync(); beat.stop();
      window.removeEventListener('focus', catchUp);
      document.removeEventListener('visibilitychange', catchUp);
      if (leaseTimer) clearTimeout(leaseTimer);
      treeLive.release();
    };
  });
  return treeLive;
}
