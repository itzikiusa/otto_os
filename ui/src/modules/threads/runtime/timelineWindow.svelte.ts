// Bounded timeline shared by standalone and embedded Threads. Keep paging,
// minimap jumps and anchor restoration on the same window.
import type { ReadingAnchor } from '../../../lib/readingAnchor';
import { tick, untrack } from 'svelte';
import type RuntimeFollow from './RuntimeFollow.svelte';
import { MAX_MOUNTED_WINDOW, centerJumpRange, shiftWindowEarlier, shiftWindowNewer, type RowWindow } from './RuntimeHistoryBar.svelte';
import { newerPagingBase, renderWindowRange, timelineRowKey, layoutPosition } from './follow';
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
  let jumpWindow = $state.raw<RowWindow | null>(null);
  $effect(() => {
    const saved = layoutPosition(host.scope, key => runtimeViews.getSavedScrollState(host.sessionId, key));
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
      : renderWindowRange(rows, rowCap, holdFrom, timelineRowKey, MAX_MOUNTED_WINDOW),
  );
  const windowStart = $derived(windowRange.start);
  const windowEnd = $derived(Math.max(windowRange.start, windowRange.end));
  const visibleRows = $derived(windowStart > 0 || windowEnd < rows.length ? rows.slice(windowStart, windowEnd) : rows);
  const hiddenNewerRows = $derived(Math.max(0, rows.length - windowEnd));
  function applyWindow(r: { window: RowWindow | null; nextCap: number }): void {
    // Lay out this bounded page at its actual height. Moving past estimated
    // rows in WebKit otherwise triggers another resize while restoring a line.
    if (host.scroller) host.scroller.dataset.paged = '1';
    jumpWindow = r.window;
    rowCap = Math.min(MAX_MOUNTED_WINDOW, r.nextCap);
    // A reader who just paged forward into the tail is still reading. A new
    // streaming row must not evict the first line until they reach the end.
    const first = rows[Math.max(0, rows.length - rowCap)];
    holdFrom = !r.window && first ? timelineRowKey(first) : null;
  }
  function showEarlierWindow(before?: ReadingAnchor | null): void {
    if (before === undefined) {
      applyWindow(shiftWindowEarlier(jumpWindow, windowStart, rows.length, rowCap));
      return;
    }
    // Rebase the window on the row identity: the server prepended a page
    // and the previous absolute indices now describe different messages.
    const index = before ? rows.findIndex(r => timelineRowKey(r) === before.id) : -1;
    if (index < 0) jumpToStartWindow();
    else applyWindow(shiftWindowEarlier(null, index, rows.length, rowCap));
  }
  const jumpToStartWindow = (): void => applyWindow({
    window: rows.length > MAX_MOUNTED_WINDOW ? { start: 0, end: MAX_MOUNTED_WINDOW } : null,
    nextCap: MAX_MOUNTED_WINDOW,
  });
  let pagingNewer = false;
  function showNewerWindow(): void {
    const next = shiftWindowNewer(newerPagingBase(jumpWindow, windowStart, windowEnd, rows.length), rows.length, rowCap);
    const start = next.window?.start ?? Math.max(0, rows.length - next.nextCap);
    const keep = new Set(rows.slice(start, windowEnd).map(timelineRowKey));
    const restoreAnchor = host.follow?.capturePageAnchor(keep);
    pagingNewer = true;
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
  const hasNewer = $derived(hiddenNewerRows > 0);
  $effect(() => {
    const el = host.scroller;
    if (!el || !hasNewer) return;
    let previousTop = el.scrollTop;
    const onScroll = () => {
      // Switching to a search hit or minimap window can clamp scrollTop to
      // its bottom before the target line is revealed on the next frame.
      // Only moving forward into that edge should page the target away.
      const top = el.scrollTop;
      const forward = top > previousTop;
      previousTop = top;
      if (!pagingNewer && forward && el.scrollHeight - top - el.clientHeight <= 180 && hasNewer) showNewerWindow();
    };
    el.addEventListener('scroll', onScroll, { passive: true });
    return () => el.removeEventListener('scroll', onScroll);
  });

  return {
    get start() { return windowStart; },
    get end() { return windowEnd; },
    get visible() { return visibleRows; },
    get newer() { return hiddenNewerRows; },
    revealSearchHit(index: number) {
      host.follow?.releaseBottom();
      if (index < windowStart || index >= windowEnd) center(index);
    },
    get holdFrom() { return holdFrom; },
    set holdFrom(id: string | null) { holdFrom = id; },
    prepended(before?: ReadingAnchor | null) {
      if (holdFrom !== null && visibleRows[0]) holdFrom = timelineRowKey(visibleRows[0]);
      if (before !== undefined) host.follow?.recordPrepend(before);
    },
    center, showEarlierWindow, jumpToStartWindow, showNewerWindow, returnToLiveTail,
  };
}
