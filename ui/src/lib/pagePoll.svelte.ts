import { onDestroy, untrack } from 'svelte';
import { liveQuery, type LiveQueryOptions, type LiveSource, appLive } from './live';
import { pollWhileVisible, type PollOptions, type PollRun, type Poller } from './poll';
import { syncPollerWithPageActive, usePageActive, type PageActiveGetter } from './pageActive.svelte';

function wrapPagePoller(poller: Poller, isActive: PageActiveGetter): Poller {
  const stopSync = syncPollerWithPageActive(poller, isActive);
  return {
    now: (opts) => poller.now(opts),
    reschedule: () => poller.reschedule?.(),
    setPaused: (paused) => poller.setPaused?.(paused),
    stop: () => {
      stopSync();
      poller.stop();
    },
  };
}

/** `liveQuery` automatically paused while a kept-alive page is inactive. */
export function pageLiveQuery(
  opts: LiveQueryOptions,
  isActive: PageActiveGetter,
  source: LiveSource | null = appLive,
): Poller {
  return wrapPagePoller(liveQuery(opts, source), isActive);
}

/** `pollWhileVisible` automatically paused while a kept-alive page is inactive. */
export function pagePollWhileVisible(
  run: PollRun,
  opts: PollOptions,
  isActive: PageActiveGetter,
): Poller {
  return wrapPagePoller(pollWhileVisible(run, opts), isActive);
}

/** Component forms: call during init. They read `run` again in the background
 *  (the component does its own first load) and stop with the component. */
export function usePagePoll(run: PollRun, ms: number): Poller {
  const poller = pagePollWhileVisible(run, { ms, immediate: false }, usePageActive());
  onDestroy(() => poller.stop());
  return poller;
}
export function usePageLiveQuery(opts: LiveQueryOptions): Poller {
  const poller = pageLiveQuery({ immediate: false, ...opts }, usePageActive());
  onDestroy(() => poller.stop());
  return poller;
}

/** Call `onPause` whenever the kept-alive page hides and `onResume` when visible again. */
export function watchPageActive(
  isActive: PageActiveGetter,
  onPause: () => void,
  onResume: () => void,
): void {
  $effect(() => {
    const active = isActive();
    untrack(() => {
      if (!active) onPause();
      else if (typeof document === 'undefined' || !document.hidden) onResume();
    });
  });
}
