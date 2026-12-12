<script lang="ts" module>
  import type { ProviderTurn, TurnItem } from '../../../lib/api/types';
  import { minimapTicks } from './minimap';
  import { workRowEntries, type TimelineRow } from './timeline';

  export const MAX_MOUNTED_WINDOW = 200;
  const JUMP_OVERSCAN_BEFORE = 80;
  const WINDOW_STEP = 100;
  export type RowWindow = { start: number; end: number };

  export function centerJumpRange(targetIdx: number, total: number, curCap: number): { window: RowWindow | null; nextCap: number } {
    if (total <= MAX_MOUNTED_WINDOW) return { window: null, nextCap: Math.max(curCap, total) };
    let start = Math.max(0, targetIdx - JUMP_OVERSCAN_BEFORE);
    const end = Math.min(total, start + MAX_MOUNTED_WINDOW);
    if (end - start < MAX_MOUNTED_WINDOW) start = Math.max(0, end - MAX_MOUNTED_WINDOW);
    if (end >= total && start >= Math.max(0, total - Math.max(curCap, MAX_MOUNTED_WINDOW))) {
      return { window: null, nextCap: Math.max(curCap, MAX_MOUNTED_WINDOW) };
    }
    return { window: { start, end }, nextCap: curCap };
  }

  export function shiftWindowEarlier(cur: RowWindow | null, winStart: number, total: number, curCap: number): { window: RowWindow | null; nextCap: number } {
    const base = cur ? cur.start : winStart;
    if (base <= 0) return { window: cur, nextCap: curCap };
    const nextStart = Math.max(0, base - WINDOW_STEP);
    const nextEnd = Math.min(total, nextStart + MAX_MOUNTED_WINDOW);
    if (cur || nextEnd < total) return { window: { start: nextStart, end: nextEnd }, nextCap: curCap };
    return { window: null, nextCap: Math.min(total, curCap + WINDOW_STEP) };
  }

  export function shiftWindowNewer(cur: RowWindow | null, total: number, curCap: number): { window: RowWindow | null; nextCap: number } {
    if (!cur) return { window: null, nextCap: curCap };
    const nextEnd = Math.min(total, cur.end + WINDOW_STEP);
    if (nextEnd >= total) return { window: null, nextCap: Math.max(curCap, MAX_MOUNTED_WINDOW) };
    return { window: { start: Math.max(0, nextEnd - MAX_MOUNTED_WINDOW), end: nextEnd }, nextCap: curCap };
  }

  export function findApprovalRowIndex(rows: readonly TimelineRow[], requestId: string): number {
    return rows.findIndex(
      (r) => r.kind === 'work' && workRowEntries(r).some((e) => (e.item.type === 'approval_request' && e.item.request_id === requestId) || e.approval?.request_id === requestId),
    );
  }

  export function inferMinimapClickTarget(target: EventTarget | null, items: readonly TurnItem[], turns: readonly ProviderTurn[]): string | null {
    if (!(target instanceof Element)) return null;
    const tickBtn = target.closest<HTMLElement>('[data-testid="runtime-minimap-tick"]');
    if (tickBtn) {
      const nav = tickBtn.closest('[data-testid="runtime-minimap"]');
      const idx = nav ? Array.from(nav.querySelectorAll('[data-testid="runtime-minimap-tick"]')).indexOf(tickBtn) : -1;
      return idx >= 0 ? (minimapTicks(items, turns)[idx]?.id ?? null) : null;
    }
    const jumpRow = target.closest<HTMLElement>('[data-testid="runtime-jump-list"] .mm-row');
    if (jumpRow) {
      const n = Number(jumpRow.querySelector('.mm-n')?.textContent?.trim());
      return Number.isInteger(n) && n >= 1 ? (minimapTicks(items, turns)[n - 1]?.id ?? null) : null;
    }
    return null;
  }

  export function inferMinimapKeyTarget(pane: HTMLElement, key: string, items: readonly TurnItem[], turns: readonly ProviderTurn[]): string | null {
    const nav = pane.querySelector('[data-testid="runtime-minimap"]');
    if (!nav) return null;
    const curIdx = Array.from(nav.querySelectorAll('[data-testid="runtime-minimap-tick"]')).findIndex((b) => b.classList.contains('on'));
    if (curIdx < 0) return null;
    const ticks = minimapTicks(items, turns);
    const nextIdx = Math.min(ticks.length - 1, Math.max(0, curIdx + (key === 'ArrowUp' ? -1 : 1)));
    return ticks[nextIdx]?.id ?? null;
  }
</script>

<script lang="ts">
  // Progressive history windowing + "Load earlier" control for RuntimeThread.
  // Keeps scroll offset anchored to `[data-runtime-stream]`'s height delta so
  // prepending older turns shifts visible messages 0 px.
  import { tick } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { captureReadingAnchor, type ReadingAnchor } from '../../../lib/readingAnchor';
  import { plural } from '../../../lib/plural';
  import { runtimeViews } from './runtimeView.svelte';

  const INITIAL_ROW_CAP = 200;
  const ROW_STEP = 200;
  const AUTO_LOAD_TOP_PX = 240;

  interface Props {
    sessionId: string;
    hasOlder: boolean;
    olderTurns: number;
    loadingOlder: boolean;
    totalRows: number;
    /** Index of the first currently mounted row (defaults to tail window `totalRows - rowCap`). */
    windowStart?: number;
    /** Number of currently mounted rows (defaults to `min(totalRows, rowCap)`). */
    mountedRows?: number;
    scroller: HTMLDivElement | null;
    streamEl: HTMLDivElement | null;
    onreleasebottom?: () => void;
    onprepended?: (before?: ReadingAnchor | null) => void;
    /** Shift a bounded viewport window earlier without unbounding mounted DOM rows. */
    onshowearlier?: () => void;
    /** Jump to the start of loaded history inside a bounded viewport window. */
    onjumptostart?: () => void;
    rowCap?: number;
  }

  let {
    sessionId,
    hasOlder,
    olderTurns,
    loadingOlder,
    totalRows,
    windowStart,
    mountedRows,
    scroller,
    streamEl,
    onreleasebottom,
    onprepended,
    onshowearlier,
    onjumptostart,
    rowCap = $bindable(INITIAL_ROW_CAP),
  }: Props = $props();

  const hiddenLocalRows = $derived(
    windowStart !== undefined ? Math.max(0, windowStart) : Math.max(0, totalRows - rowCap),
  );
  const shownRows = $derived(mountedRows !== undefined ? mountedRows : Math.min(totalRows, rowCap));
  const olderError = $derived(runtimeViews.olderError[sessionId] ?? null);
  let barEl = $state<HTMLDivElement | null>(null);
  let busy = $state(false);

  async function jumpToStart(): Promise<void> {
    if (busy || loadingOlder) return;
    onreleasebottom?.();
    if (hiddenLocalRows > 0) {
      if (onjumptostart) {
        onjumptostart();
      } else {
        rowCap = Math.min(totalRows, Math.max(rowCap, INITIAL_ROW_CAP));
      }
      await tick();
      onprepended?.();
    }
    if (scroller) scroller.scrollTop = 0;
  }

  async function loadMore(): Promise<void> {
    if (busy || loadingOlder || (hiddenLocalRows === 0 && !hasOlder)) return;
    busy = true;
    onreleasebottom?.();
    const hadFocusInBar = Boolean(
      barEl && typeof document !== 'undefined' && document.activeElement && barEl.contains(document.activeElement),
    );
    const el = scroller;
    const content = streamEl;
    const before = el ? captureReadingAnchor(el) : null;
    const anchor = (barEl?.nextElementSibling ?? null) as HTMLElement | null;
    const beforeAnchorDocY =
      anchor && el ? anchor.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop : null;
    const beforeH = content?.offsetHeight ?? el?.scrollHeight ?? 0;
    try {
      if (hiddenLocalRows > 0) {
        if (onshowearlier) onshowearlier();
        else rowCap += ROW_STEP;
      } else {
        rowCap = Math.max(rowCap + ROW_STEP, Math.min(totalRows + ROW_STEP, rowCap + ROW_STEP));
        const loaded = await runtimeViews.loadOlder(sessionId);
        if (!loaded) return;
      }
      await tick();
      if (el && el.isConnected) {
        if (anchor && anchor.isConnected && beforeAnchorDocY !== null) {
          const afterAnchorDocY =
            anchor.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop;
          const delta = afterAnchorDocY - beforeAnchorDocY;
          if (Math.abs(delta) >= 0.5) el.scrollTop += delta;
        } else {
          const afterH = content?.offsetHeight ?? el.scrollHeight;
          const delta = afterH - beforeH;
          if (delta > 0) el.scrollTop += delta;
        }
      }
      onprepended?.(before);
      if (hadFocusInBar && !barEl?.isConnected) {
        const nextFocus =
          content?.querySelector<HTMLElement>('button:not(:disabled), [href], [tabindex]:not([tabindex="-1"])') ?? el;
        if (nextFocus) {
          if (nextFocus === el && !nextFocus.hasAttribute('tabindex')) {
            nextFocus.setAttribute('tabindex', '-1');
          }
          nextFocus.focus({ preventScroll: true });
        }
      }
    } finally {
      busy = false;
    }
  }

  $effect(() => {
    const el = scroller;
    void sessionId;
    if (!el) return;
    let prevTop = el.scrollTop;
    let prevHeight = el.scrollHeight;
    const maybeAutoLoad = (forceUpward: boolean) => {
      const top = el.scrollTop;
      const height = el.scrollHeight;
      const scrolledUp = forceUpward || (top < prevTop && height >= prevHeight - 2);
      prevTop = top;
      prevHeight = height;
      const unpinned = el.dataset.atBottom === '0';
      if (
        (scrolledUp || unpinned) &&
        top <= AUTO_LOAD_TOP_PX &&
        (hiddenLocalRows > 0 || hasOlder) &&
        !olderError &&
        !busy &&
        !loadingOlder
      ) {
        void loadMore();
      }
    };
    const onScroll = () => maybeAutoLoad(false);
    const onWheel = (e: WheelEvent) => {
      if (e.deltaY < 0 && el.scrollTop <= AUTO_LOAD_TOP_PX) maybeAutoLoad(true);
    };
    el.addEventListener('scroll', onScroll, { passive: true });
    el.addEventListener('wheel', onWheel, { passive: true });
    return () => {
      el.removeEventListener('scroll', onScroll);
      el.removeEventListener('wheel', onWheel);
    };
  });
</script>

{#if hiddenLocalRows > 0 || hasOlder || olderError}
  <div class="rt-older" bind:this={barEl}>
    {#if olderError}
      <LoadState
        variant="compact"
        what="earlier turns"
        loading={busy || loadingOlder}
        error={olderError}
        empty
        onretry={() => void loadMore()}
      />
    {:else}
      <span class="rt-older-meta">Showing {shownRows} of {totalRows}{hasOlder && olderTurns > 0 ? ` (+${plural(olderTurns, 'earlier turn')})` : ''}</span>
      <button
        type="button"
        class="btn small ghost"
        data-testid="runtime-load-older"
        disabled={busy || loadingOlder}
        onclick={() => void loadMore()}
      >
        <Icon name="arrowUp" size={12} />
        {#if loadingOlder}
          Loading earlier…
        {:else if hasOlder && olderTurns > 0}
          Load earlier ({plural(olderTurns, 'turn')})
        {:else}
          Show earlier ({hiddenLocalRows > 0 ? hiddenLocalRows : 'more'})
        {/if}
      </button>
      {#if hiddenLocalRows > 0}
        <button
          type="button"
          class="btn small ghost"
          title="Jump to the start of loaded history"
          onclick={() => void jumpToStart()}
        >
          Jump to start
        </button>
      {/if}
    {/if}
  </div>
{/if}

<style>
  .rt-older {
    display: flex;
    align-items: center;
    justify-content: center;
    flex-wrap: wrap;
    gap: 6px;
    padding-block-end: 12px;
  }
  .rt-older-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
</style>
