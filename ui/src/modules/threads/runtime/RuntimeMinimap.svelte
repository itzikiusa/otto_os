<script lang="ts">
  // A long thread's minimap (T3 Code's TimelineMinimap): a slim rail at the
  // reading column's inline-end edge, one tick per message you sent (a failed
  // turn and a turn that asked for an approval marked apart), the current
  // position lit. Hover / focus shows the message's first line; a click
  // jumps. ⌥↑ / ⌥↓ step between your messages from anywhere in the pane but
  // a text field (as in the transcript view). Hidden below MINIMAP_MIN turns
  // and on a phone, where the toolbar ⋯ › "Jump to…" opens the same list as
  // a sheet (the `otto:thread-jump` event names the thread).
  // Cost: the ticks are re-derived only when a message is added or a turn's
  // status changes, never per streamed delta; the position is read once per
  // animation frame while scrolling, over the ticks only.
  import { tick as flush, untrack } from 'svelte';
  import type { ProviderTurn, TurnItem } from '../../../lib/api/types';
  import Modal from '../../../lib/components/Modal.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { currentTick, MINIMAP_MIN, minimapTicks, type MinimapTick } from './minimap';

  interface Props {
    sessionId: string;
    items: readonly TurnItem[];
    turns: readonly ProviderTurn[];
    /** The timeline's message ids (memoized: changes only when one is added). */
    messageIds: readonly string[];
    scroller: HTMLElement | null;
    /** Render the target row (or full window) and stop following the bottom, before a jump. */
    onexpand: (targetId?: string) => void;
    /** This pane is the focused one (⌥↑ / ⌥↓ with focus on the page body). */
    focused?: boolean;
  }
  let { sessionId, items, turns, messageIds, scroller, onexpand, focused = false }: Props = $props();

  const turnsKey = $derived(turns.map((t) => t.status).join());
  const ticks = $derived.by((): MinimapTick[] => {
    void messageIds;
    void turnsKey;
    return untrack(() => minimapTicks(items, turns));
  });
  const shown = $derived(ticks.length >= MINIMAP_MIN && !viewport.isPhone && !viewport.isShort);
  let cur = $state(0);
  let hover = $state<number | null>(null);
  let sheet = $state(false);
  let sheetQuery = $state('');
  const filteredTicks = $derived.by(() => {
    const q = sheetQuery.trim().toLowerCase();
    const list = ticks.map((t, i) => ({ t, i }));
    return q ? list.filter(({ t }) => t.text.toLowerCase().includes(q)) : list;
  });

  const el = (id: string): HTMLElement | null => scroller?.querySelector<HTMLElement>(`[data-rt-msg="${CSS.escape(id)}"]`) ?? null;

  // Cached scroll-relative vertical offsets for every mounted tick so scrolling
  // never runs N×querySelector + N×getBoundingClientRect per frame.
  const REBUILD_THROTTLE_MS = 250;
  let cachedTops: number[] = [];
  let cacheDirty = true;
  let lastRebuildAt = 0;

  function rebuildOffsets(): void {
    cacheDirty = false;
    lastRebuildAt = typeof performance !== 'undefined' ? performance.now() : Date.now();
    if (!scroller) {
      cachedTops = [];
      return;
    }
    const base = scroller.getBoundingClientRect().top - scroller.scrollTop;
    const byId = new Map<string, HTMLElement>();
    for (const node of scroller.querySelectorAll<HTMLElement>('[data-rt-msg]')) {
      const id = node.dataset.rtMsg;
      if (id) byId.set(id, node);
    }
    cachedTops = ticks.map((t) => {
      const node = byId.get(t.id);
      return node ? node.getBoundingClientRect().top - base : NaN;
    });
  }

  $effect(() => {
    void ticks;
    void scroller;
    cacheDirty = true;
  });

  function measure(): void {
    if (!scroller) return;
    const atEnd = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 4;
    if (atEnd) {
      cur = Math.max(0, ticks.length - 1);
      return;
    }
    const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
    if (cachedTops.length !== ticks.length || (cacheDirty && now - lastRebuildAt >= REBUILD_THROTTLE_MS)) {
      rebuildOffsets();
    }
    const scrollTop = scroller.scrollTop;
    const band = scroller.clientHeight * 0.35;
    const target = scrollTop + band;
    // Binary search the last mounted tick whose top <= target.
    let lo = 0;
    let hi = cachedTops.length - 1;
    let best = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const v = cachedTops[mid];
      if (Number.isNaN(v)) {
        // Unmounted older rows live above mounted rows: advance lo.
        lo = mid + 1;
      } else if (v <= target) {
        best = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    if (best >= 0) {
      cur = best;
    } else {
      const rel = cachedTops.map((v) => v - scrollTop);
      cur = currentTick(rel, scroller.clientHeight, atEnd);
    }
  }

  // The lit tick follows the scroll, once a frame (only while the rail shows).
  $effect(() => {
    const s = scroller;
    if (!s || !shown) return;
    let raf = 0;
    let resizeTimer: ReturnType<typeof setTimeout> | null = null;
    const on = (): void => {
      if (!raf) raf = requestAnimationFrame(() => ((raf = 0), measure()));
    };
    const stream = s.querySelector('[data-runtime-stream]') ?? s.firstElementChild;
    const ro = typeof ResizeObserver !== 'undefined' && stream
      ? new ResizeObserver(() => {
          if (resizeTimer !== null) return;
          resizeTimer = setTimeout(() => {
            resizeTimer = null;
            cacheDirty = true;
          }, REBUILD_THROTTLE_MS);
        })
      : null;
    if (ro && stream) ro.observe(stream);
    s.addEventListener('scroll', on, { passive: true });
    untrack(measure);
    return () => {
      ro?.disconnect();
      if (resizeTimer !== null) clearTimeout(resizeTimer);
      s.removeEventListener('scroll', on);
      cancelAnimationFrame(raf);
    };
  });

  async function jump(i: number): Promise<void> {
    const t = ticks[i];
    if (!t) return;
    onexpand(t.id);
    await flush();
    el(t.id)?.scrollIntoView({ block: 'start' });
    cur = i;
  }

  // ⌥↑ / ⌥↓ in this pane (not while typing) and the phone's ⋯ › Jump to….
  $effect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (!e.altKey || e.metaKey || e.ctrlKey || e.shiftKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
      const pane = scroller?.parentElement;
      const t = e.target as Element | null;
      // Inside this pane (not while typing), or outside every thread pane —
      // the page after clicking the conversation text — while it is the focused one.
      const here = !!t && (pane?.contains(t) || (untrack(() => focused) && !t.closest('section.rt')));
      if (!pane || !here || t instanceof HTMLTextAreaElement || t instanceof HTMLInputElement) return;
      if (!untrack(() => ticks.length)) return;
      e.preventDefault();
      untrack(measure);
      const next = untrack(() => Math.min(ticks.length - 1, Math.max(0, cur + (e.key === 'ArrowUp' ? -1 : 1))));
      void jump(next);
    };
    const onOpen = (e: Event): void => {
      if ((e as CustomEvent<{ sessionId: string }>).detail?.sessionId === sessionId) {
        sheetQuery = '';
        sheet = true;
      }
    };
    const onJumpChord = (e: KeyboardEvent): void => {
      if (!((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === 'j')) return;
      const pane = scroller?.parentElement;
      const t = e.target as Element | null;
      const here = !!t && (pane?.contains(t) || (untrack(() => focused) && !t.closest('section.rt')));
      if (!pane || !here || !untrack(() => ticks.length)) return;
      e.preventDefault();
      sheetQuery = '';
      sheet = true;
    };
    window.addEventListener('keydown', onKey);
    window.addEventListener('keydown', onJumpChord);
    window.addEventListener('otto:thread-jump', onOpen);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('keydown', onJumpChord);
      window.removeEventListener('otto:thread-jump', onOpen);
    };
  });

  function railKey(e: KeyboardEvent, i: number): void {
    const d = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : e.key === 'Home' ? -i : e.key === 'End' ? ticks.length - 1 - i : 0;
    if (!d) return;
    e.preventDefault();
    const n = Math.min(ticks.length - 1, Math.max(0, i + d));
    hover = n;
    ((e.currentTarget as HTMLElement).parentElement?.children[n] as HTMLElement | undefined)?.focus();
  }
</script>

{#if shown}
  <nav class="mm" style:--n={ticks.length} aria-label="Your messages in this thread" data-testid="runtime-minimap" onmouseleave={() => (hover = null)}>
    {#each ticks as t, i (t.id)}
      <button
        type="button"
        class="mm-tick"
        class:on={i === cur}
        class:failed={t.mark === 'failed'}
        class:approval={t.mark === 'approval'}
        aria-label="{i + 1}. {t.text}{t.mark === 'failed' ? ' (failed)' : t.mark === 'approval' ? ' (asked for approval)' : ''}"
        aria-current={i === cur ? 'location' : undefined}
        tabindex={i === cur ? 0 : -1}
        data-testid="runtime-minimap-tick"
        onmouseenter={() => (hover = i)}
        onfocus={() => (hover = i)}
        onblur={() => (hover = null)}
        onkeydown={(e) => railKey(e, i)}
        onclick={() => void jump(i)}
      ></button>
    {/each}
    {#if hover !== null && ticks[hover]}
      <span class="mm-label" style:--at="{(hover + 0.5) / ticks.length}" aria-hidden="true" data-testid="runtime-minimap-label">{hover + 1}/{ticks.length} · {ticks[hover].text}</span>
    {/if}
  </nav>
{/if}

{#if sheet}
  <Modal title="Jump to…" onclose={() => (sheet = false)}>
    {#if ticks.length > 8}
      <div class="mm-filter">
        <input
          type="search"
          class="input mm-search"
          dir="auto"
          aria-label="Filter messages"
          placeholder="Filter messages…"
          bind:value={sheetQuery}
          onkeydown={(e) => {
            if (e.key === 'Enter' && filteredTicks[0]) {
              e.preventDefault();
              sheet = false;
              void jump(filteredTicks[0].i);
            }
          }}
        />
      </div>
    {/if}
    <ol class="mm-list" data-testid="runtime-jump-list">
      {#each filteredTicks as { t, i } (t.id)}
        <li>
          <button type="button" class="mm-row" class:on={i === cur} onclick={() => { sheet = false; void jump(i); }}>
            <span class="mm-n">{i + 1}</span><span class="ellipsis" dir="auto">{t.text}</span>
            {#if t.mark === 'failed'}<span class="mm-mark failed">Failed</span>{:else if t.mark === 'approval'}<span class="mm-mark approval">Approval</span>{/if}
          </button>
        </li>
      {:else}
        <li class="mm-empty">{sheetQuery.trim() ? 'No matching messages.' : 'No messages yet.'}</li>
      {/each}
    </ol>
  </Modal>
{/if}

<style>
  /* Just outside the 760 px reading column when the pane has room, else at
     the pane's edge; never more than half the pane tall. */
  .mm {
    position: absolute;
    inset-block-start: 50%;
    inset-inline-end: max(4px, calc((100cqi - var(--read-col) - 2 * var(--sp-6)) / 2 - 20px));
    z-index: 2;
    display: flex;
    flex-direction: column;
    justify-content: center;
    inline-size: 16px;
    block-size: min(50cqb, calc(var(--n, 1) * 12px));
    max-block-size: 50cqb;
    translate: 0 -60%;
  }
  .mm-tick {
    flex: 1;
    min-block-size: 3px;
    max-block-size: 12px;
    padding: 0;
    border: 0;
    background: transparent;
    cursor: pointer;
    position: relative;
  }
  .mm-tick::after {
    content: '';
    position: absolute;
    inset-inline: 3px;
    inset-block: calc(50% - 1px);
    border-radius: 1px;
    background: var(--border-strong);
  }
  .mm-tick:hover::after,
  .mm-tick:focus-visible::after {
    background: var(--text-dim);
  }
  .mm-tick.on::after {
    inset-inline: 0;
    background: var(--accent-solid);
  }
  .mm-tick.failed::after {
    background: var(--danger);
  }
  .mm-tick.approval::after {
    background: var(--warning);
  }
  .mm-tick:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }
  .mm-label {
    position: absolute;
    inset-inline-end: 22px;
    inset-block-start: clamp(16px, calc(var(--at) * 100%), calc(100% - 16px));
    translate: 0 -50%;
    max-inline-size: 280px;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    box-shadow: var(--shadow-card);
    color: var(--text);
    font-size: var(--fs-s);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    pointer-events: none;
  }
  .mm-filter {
    margin-block-end: 8px;
  }
  .mm-search {
    inline-size: 100%;
  }
  .mm-list {
    display: flex;
    flex-direction: column;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .mm-row {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    inline-size: 100%;
    min-block-size: calc(var(--hit-min) + 8px);
    padding-inline: var(--sp-2);
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .mm-row.on {
    background: var(--surface-2);
  }
  .mm-row:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .mm-row .ellipsis {
    flex: 1;
    min-inline-size: 0;
  }
  .mm-n {
    color: var(--text-dim);
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  .mm-mark {
    font-size: var(--fs-s);
  }
  .mm-mark.failed {
    color: var(--danger);
  }
  .mm-mark.approval {
    color: var(--warning);
  }
  .mm-empty {
    color: var(--text-dim);
  }
</style>
