<script lang="ts" module>
  import { tick } from 'svelte';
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

  /** Jumping to a request outside the mounted window must not scroll a
   *  different pane or unpin a visible request. */
  export function showRequest(scroller: HTMLElement | null, rows: readonly TimelineRow[], requestId: string, reveal: (idx: number) => void): void {
    if (!scroller) return;
    const selector = `[data-testid="runtime-approval-${CSS.escape(requestId)}"]`;
    const row = scroller.querySelector<HTMLElement>(selector);
    if (row) {
      const view = scroller.getBoundingClientRect();
      const rect = row.getBoundingClientRect();
      if (rect.height > 0 && rect.top >= view.top && rect.bottom <= view.bottom) {
        row.querySelector('button')?.focus({ preventScroll: true });
        return;
      }
    }
    const idx = findApprovalRowIndex(rows, requestId);
    if (idx < 0) return;
    reveal(idx);
    void tick().then(() => scroller.querySelector(selector)?.scrollIntoView({ block: 'center' }));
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
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { captureReadingAnchor, restoreReadingAnchor, type ReadingAnchor } from '../../../lib/readingAnchor';
  import { plural } from '../../../lib/plural';
  import { runtimeViews } from './runtimeView.svelte';

  const AUTO_LOAD_TOP_PX = 240;

  interface Props {
    sessionId: string;
    hasOlder: boolean;
    olderTurns: number;
    loadingOlder: boolean;
    totalRows: number;
    windowStart: number;
    mountedRows: number;
    scroller: HTMLDivElement | null;
    streamEl: HTMLDivElement | null;
    onreleasebottom?: () => void;
    onprepended?: (before?: ReadingAnchor | null) => void;
    /** Shift a bounded viewport window earlier without unbounding mounted DOM rows. */
    onshowearlier: (before?: ReadingAnchor | null) => void;
    /** Jump to the start of loaded history inside a bounded viewport window. */
    onjumptostart: () => void;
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
  }: Props = $props();

  const hiddenLocalRows = $derived(Math.max(0, windowStart));
  const olderError = $derived(runtimeViews.olderError[sessionId] ?? null);
  let barEl = $state<HTMLDivElement | null>(null);
  let busy = $state(false);

  async function jumpToStart(): Promise<void> {
    if (busy || loadingOlder) return;
    onreleasebottom?.();
    if (hiddenLocalRows > 0) {
      onjumptostart();
      await tick();
      onprepended?.();
    }
    if (scroller) scroller.scrollTop = 0;
  }

  function currentAnchor(el: HTMLElement): ReadingAnchor | null {
    const line = captureReadingAnchor(el);
    if (line) return line;
    // The history controls can cover the entire hit-test area on a phone.
    // Retain the first row by identity even for a server page over 200 rows.
    const first = el.querySelector<HTMLElement>('[data-rt-msg],[data-rt-work]');
    if (!first) return null;
    const attribute = first.hasAttribute('data-rt-msg') ? 'data-rt-msg' : 'data-rt-work';
    return { attribute, id: first.getAttribute(attribute)!, rowTop: first.getBoundingClientRect().top - el.getBoundingClientRect().top };
  }

  async function loadMore(): Promise<void> {
    if (busy || loadingOlder || (hiddenLocalRows === 0 && !hasOlder)) return;
    const sid = sessionId;
    busy = true;
    onreleasebottom?.();
    const hadFocusInBar = Boolean(
      barEl && typeof document !== 'undefined' && document.activeElement && barEl.contains(document.activeElement),
    );
    const el = scroller;
    const content = streamEl;
    const before = el ? currentAnchor(el) : null;
    const anchor = (barEl?.nextElementSibling ?? null) as HTMLElement | null;
    const beforeAnchorDocY =
      anchor && el ? anchor.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop : null;
    const beforeH = content?.offsetHeight ?? el?.scrollHeight ?? 0;
    try {
      if (hiddenLocalRows > 0) {
        onshowearlier();
      } else {
        const loaded = await runtimeViews.loadOlder(sid);
        if (!loaded || sessionId !== sid || el !== scroller || !el?.isConnected) return;
        // The new data can contain hundreds of rows. Move the window to
        // the retained message, without ever expanding its mounted limit.
        onshowearlier(before);
      }
      await tick();
      if (sessionId !== sid) return;
      if (el && el.isConnected) {
        if (anchor && anchor.isConnected && beforeAnchorDocY !== null) {
          const afterAnchorDocY =
            anchor.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop;
          const delta = afterAnchorDocY - beforeAnchorDocY;
          if (Math.abs(delta) >= 0.5) el.scrollTop += delta;
        } else if (!restoreReadingAnchor(el, before)) {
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
      // Away from the absolute top the native scroll event is authoritative.
      // At the boundary a log or code block may still consume this gesture.
      if (e.defaultPrevented || e.ctrlKey || e.deltaY >= 0 || el.scrollTop > 0) return;
      for (const target of e.composedPath()) {
        if (target === el) break;
        if (target instanceof HTMLElement && target.scrollTop > 0 && /auto|scroll/.test(getComputedStyle(target).overflowY)) return;
      }
      maybeAutoLoad(true);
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
      <span class="rt-older-meta">Showing {mountedRows} of {totalRows}{hasOlder && olderTurns > 0 ? ` (+${plural(olderTurns, 'earlier turn')})` : ''}</span>
      <button
        type="button"
        class="btn small ghost"
        data-testid="runtime-load-older"
        aria-busy={loadingOlder}
        disabled={busy || loadingOlder}
        onclick={() => void loadMore()}
      >
        {#if loadingOlder}<span class="spinner" aria-label="Loading earlier turns"></span>{:else}<Icon name="arrowUp" size={12} />{/if}
        {#if hasOlder && olderTurns > 0 && !hiddenLocalRows}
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
  .rt-older .spinner { inline-size: 12px; block-size: 12px; }
  .rt-older-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
</style>
