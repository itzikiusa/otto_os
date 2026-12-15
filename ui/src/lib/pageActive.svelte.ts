// Reactive active-page context for the shell's LRU Keep-Alive pool.
//
// Each kept-alive page slot provides a reactive getter `() => pageKey === key`
// via `setPageActive`. Components inside a page (PageHeader, ListDetail,
// DetailPane, Terminal, foldNavWhileMounted, pollers) read `usePageActive()`
// during component init so hidden kept-alive pages release shell chrome
// ownership, pause resize/focus/polling work, and restore cleanly on return.
//
// Outside the shell (unit tests, isolated mounts, pop-out windows without
// keep-alive) `usePageActive()` returns `() => true`.

import { getContext, setContext } from 'svelte';
import type { Poller } from './poll';

const PAGE_ACTIVE_KEY = Symbol('otto:page-active');

export type PageActiveGetter = () => boolean;

const ALWAYS_ACTIVE: PageActiveGetter = () => true;

/** Provide reactive page-active state for a mounted page slot in the shell. */
export function setPageActive(active: PageActiveGetter): void {
  setContext(PAGE_ACTIVE_KEY, active);
}

/** Read whether the enclosing page slot is currently active (visible).
 *  Safe outside component init / outside the shell: falls back to `() => true`. */
export function usePageActive(): PageActiveGetter {
  try {
    return getContext<PageActiveGetter | undefined>(PAGE_ACTIVE_KEY) ?? ALWAYS_ACTIVE;
  } catch {
    return ALWAYS_ACTIVE;
  }
}

/** Pause a `pollWhileVisible` / `liveQuery` poller while its kept-alive page is
 *  hidden, and resume (paying any overdue tick without an unnecessary refetch
 *  when still fresh) when the page becomes active again. */
export function syncPollerWithPageActive(poller: Poller, isActive: PageActiveGetter): () => void {
  return $effect.root(() => {
    $effect(() => {
      poller.setPaused?.(!isActive());
    });
  });
}
