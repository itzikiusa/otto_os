// Focus stays live while it is on screen: pull requests and issues live on
// forges and trackers that push nothing to Otto, so both are asked again on a
// slow cadence, behind what is shown. Call during component init.
import { onDestroy } from 'svelte';
import { usePageActive } from '../../lib/pageActive.svelte';
import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
import { useResourceSync } from '../../lib/resourceSync.svelte';

/** One read lists every linked repository, and the daemon keeps an answer for
 *  five minutes (crates/otto-git/src/focus_prs.rs): asking later than that
 *  gets a fresh one. */
export const FOCUS_PRS_MS = 6 * 60_000;
export const FOCUS_WORK_MS = 2 * 60_000;
/** A kept answer is being renewed by the daemon: ask once more after this. */
export const FOCUS_STALE_MS = 30_000;

export interface FocusLiveHost {
  /** Quiet re-reads: no loading state, and a failure (`false`) keeps the rows. */
  prs: () => Promise<boolean>;
  work: () => Promise<boolean>;
  accounts: () => Promise<void>;
}

/** `renewing()` says the shown pull requests came from a kept answer. */
export function useFocusLive(host: FocusLiveHost): { renewing: () => void } {
  const isActive = usePageActive();
  const prs = pagePollWhileVisible(host.prs, { ms: FOCUS_PRS_MS, immediate: false }, isActive);
  const work = pagePollWhileVisible(host.work, { ms: FOCUS_WORK_MS, immediate: false }, isActive);
  useResourceSync({ kinds: ['issue_account'], refetch: host.accounts });
  let timer: ReturnType<typeof setTimeout> | null = null;
  onDestroy(() => {
    prs.stop();
    work.stop();
    if (timer !== null) clearTimeout(timer);
  });
  return {
    renewing: () => {
      timer ??= setTimeout(() => {
        timer = null;
        if (isActive()) void host.prs();
      }, FOCUS_STALE_MS);
    },
  };
}
