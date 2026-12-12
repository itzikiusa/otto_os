// Bounded timeline shared by standalone and embedded Threads. Keep paging,
// minimap jumps and anchor restoration on the same window.
import type { ReadingAnchor } from '../../../lib/readingAnchor';
import { tick, untrack } from 'svelte';
import type RuntimeFollow from './RuntimeFollow.svelte';
import { MAX_MOUNTED_WINDOW, centerJumpRange, shiftWindowEarlier, shiftWindowNewer, type RowWindow } from './RuntimeHistoryBar.svelte';
import { newerPagingBase, renderWindowRange, timelineRowKey } from './follow';
import { runtimeViews } from './runtimeView.svelte';
import type { TimelineRow } from './timeline';

export function timelineWindow(host: {
  readonly rows: TimelineRow[];
  readonly sessionId: string;
  readonly scope: string;
  readonly scroller: HTMLDivElement | null;
  readonly follow: ReturnType<typeof RuntimeFollow> | null;
  trim(): void;
}) {
  const rows = $derived(host.rows);
  // The first paint of a cached conversation needs one screenful. Leave
  // history-anchor restoration at full size and grow the live tail after
  // the browser has had a frame to show the latest reply.
  const initialCap = typeof window === 'undefined' ? 40 : Math.max(12, Math.min(40, Math.ceil(window.innerHeight / 54)));
  let rowCap = $state(initialCap);
  let jumpWindow = $state<RowWindow | null>(null);
  $effect(() => {
    const saved = runtimeViews.getSavedScrollState(host.sessionId, host.scope);
    rowCap = saved && !saved.atBottom ? MAX_MOUNTED_WINDOW : initialCap;
    jumpWindow = null;
    // Returning from a child or another module can require a window older
    // than the newest 200 rows. Only look up the anchor once on restoration.
    const id = saved?.anchor?.id;
    if (id) {
      const loaded = untrack(() => rows);
      const idx = loaded.findIndex((r) => timelineRowKey(r) === id);
      if (idx >= 0) jumpWindow = centerJumpRange(idx, loaded.length, MAX_MOUNTED_WINDOW).window;
    }
    if (typeof requestAnimationFrame !== 'function') { rowCap = MAX_MOUNTED_WINDOW; return; }
    let f = requestAnimationFrame(() => {
      f = requestAnimationFrame(() => { if (rowCap < MAX_MOUNTED_WINDOW) rowCap = MAX_MOUNTED_WINDOW; });
    });
    return () => cancelAnimationFrame(f);
  });
  let holdFrom = $state<string | null>(null);
  const windowRange = $derived(
    jumpWindow
      ? { start: Math.max(0, Math.min(jumpWindow.start, rows.length)), end: Math.max(0, Math.min(jumpWindow.end, rows.length)) }
      : renderWindowRange(rows, rowCap, holdFrom, timelineRowKey, Math.max(rowCap, MAX_MOUNTED_WINDOW)),
  );
  const windowStart = $derived(windowRange.start);
  const windowEnd = $derived(Math.max(windowRange.start, windowRange.end));
  const visibleRows = $derived(windowStart > 0 || windowEnd < rows.length ? rows.slice(windowStart, windowEnd) : rows);
  const hiddenNewerRows = $derived(Math.max(0, rows.length - windowEnd));
  function applyWindow(r: { window: RowWindow | null; nextCap: number }): void {
    if (r.window) holdFrom = null;
    jumpWindow = r.window;
    rowCap = r.nextCap;
  }
  const showEarlierWindow = (): void => applyWindow(shiftWindowEarlier(jumpWindow, windowStart, rows.length, rowCap));
  const jumpToStartWindow = (): void => {
    holdFrom = null;
    jumpWindow = rows.length > MAX_MOUNTED_WINDOW ? { start: 0, end: MAX_MOUNTED_WINDOW } : null;
    if (!jumpWindow) rowCap = Math.max(rowCap, rows.length);
  };
  let pagingNewer = false;
  function showNewerWindow(): void {
    const next = shiftWindowNewer(newerPagingBase(jumpWindow, windowStart, windowEnd, rows.length), rows.length, rowCap);
    const start = next.window?.start ?? Math.max(0, rows.length - next.nextCap);
    const keep = new Set(rows.slice(start, windowEnd).flatMap((row) => row.kind === 'message' ? [row.item.id] : []));
    const restoreAnchor = host.follow?.capturePageAnchor(keep);
    pagingNewer = true;
    holdFrom = null;
    applyWindow(next);
    void tick().then(() => {
      restoreAnchor?.();
      pagingNewer = false;
    });
  }
  const returnToLiveTail = (): void => {
    jumpWindow = null; holdFrom = null; rowCap = MAX_MOUNTED_WINDOW;
    host.trim();
    void tick().then(() => host.follow?.jumpToLatest());
  };
  function center(idx: number): void {
    if (idx >= 0) applyWindow(centerJumpRange(idx, rows.length, rowCap));
    else if (rows.length <= MAX_MOUNTED_WINDOW) { jumpWindow = null; rowCap = Math.max(rowCap, rows.length); }
    else if (!jumpWindow) rowCap = Math.max(rowCap, MAX_MOUNTED_WINDOW);
  }
  $effect(() => {
    const el = host.scroller;
    if (!el || hiddenNewerRows <= 0) return;
    const onScroll = () => {
      if (!pagingNewer && el.scrollHeight - el.scrollTop - el.clientHeight <= 180 && hiddenNewerRows > 0) showNewerWindow();
    };
    el.addEventListener('scroll', onScroll, { passive: true });
    return () => el.removeEventListener('scroll', onScroll);
  });

  return {
    get start() { return windowStart; },
    get end() { return windowEnd; },
    get visible() { return visibleRows; },
    get newer() { return hiddenNewerRows; },
    get cap() { return rowCap; },
    set cap(n: number) { rowCap = n; },
    get searchCap() { return jumpWindow ? Math.min(rowCap, jumpWindow.end - jumpWindow.start) : rowCap; },
    set searchCap(n: number) { jumpWindow = null; rowCap = Math.max(rowCap, n); },
    get holdFrom() { return holdFrom; },
    set holdFrom(id: string | null) { holdFrom = id; },
    prepended(before?: ReadingAnchor | null) {
      if (holdFrom !== null && visibleRows[0]) holdFrom = timelineRowKey(visibleRows[0]);
      if (before !== undefined) host.follow?.recordPrepend(before);
    },
    center, showEarlierWindow, jumpToStartWindow, showNewerWindow, returnToLiveTail,
  };
}
