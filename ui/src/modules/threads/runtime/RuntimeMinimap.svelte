<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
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
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import { ui } from '../../../lib/stores/ui.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import {
    currentTick,
    extractDecisionAnchors,
    MINIMAP_MIN,
    minimapTicks,
    stepDecisionAnchor,
    type DecisionAnchor,
    type MinimapTick,
  } from './minimap';

  interface Props {
    sessionId: string;
    items: readonly TurnItem[];
    turns: readonly ProviderTurn[];
    /** The timeline's message ids (memoized: changes only when one is added). */
    messageIds: readonly string[];
    scroller: HTMLElement | null;
    paneEl: HTMLElement | null;
    /** Render the target row (or full window) and stop following the bottom, before a jump. */
    onexpand: (targetId?: string) => void;
    /** This pane is the focused one (⌥↑ / ⌥↓ with focus on the page body). */
    focused?: boolean;
  }
  let { sessionId, items, turns, messageIds, scroller, paneEl, onexpand, focused = false }: Props = $props();

  const turnsKey = $derived(turns.map((t) => t.status).join());
  const ticks = $derived.by((): MinimapTick[] => {
    void messageIds;
    void turnsKey;
    return untrack(() => minimapTicks(items, turns));
  });
  const decisionAnchors = $derived.by((): DecisionAnchor[] => {
    void messageIds;
    void turnsKey;
    return untrack(() => extractDecisionAnchors(sessionId, items, turns));
  });
  let currentDecisionId = $state<string | null>(null);
  let sheetMode = $state<'messages' | 'decisions'>('messages');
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
  const filteredDecisions = $derived.by(() => {
    const q = sheetQuery.trim().toLowerCase();
    return q ? decisionAnchors.filter((d) => d.label.toLowerCase().includes(q)) : decisionAnchors;
  });

  const MAX_RAIL_MARKERS = 64;
  interface RailMarker {
    tick: MinimapTick;
    index: number;
    endIndex: number;
    mark: MinimapTick['mark'];
  }
  const railMarkers = $derived.by((): RailMarker[] => {
    const total = ticks.length;
    if (total <= MAX_RAIL_MARKERS) {
      return ticks.map((tick, index) => ({ tick, index, endIndex: index, mark: tick.mark }));
    }
    const out: RailMarker[] = [];
    for (let b = 0; b < MAX_RAIL_MARKERS; b++) {
      const start = Math.floor((b * total) / MAX_RAIL_MARKERS);
      const end = Math.max(start, Math.floor(((b + 1) * total) / MAX_RAIL_MARKERS) - 1);
      let rep = start;
      let mark: MinimapTick['mark'] = null;
      for (let i = start; i <= end; i++) {
        const m = ticks[i].mark;
        if (m === 'failed') { mark = 'failed'; rep = i; break; }
        if (m === 'approval' && mark !== 'approval') { mark = 'approval'; rep = i; }
      }
      out.push({ tick: ticks[rep], index: start, endIndex: end, mark });
    }
    return out;
  });
  const curMarkerIdx = $derived.by(() => {
    if (railMarkers.length === 0) return -1;
    for (let i = 0; i < railMarkers.length; i++) {
      if (cur >= railMarkers[i].index && cur <= railMarkers[i].endIndex) return i;
    }
    return railMarkers.length - 1;
  });
  const tickIndexById = $derived.by(() => {
    const m = new Map<string, number>();
    for (let i = 0; i < ticks.length; i++) m.set(ticks[i].id, i);
    return m;
  });

  const el = (id: string): HTMLElement | null => scroller?.querySelector<HTMLElement>(`[data-rt-msg="${CSS.escape(id)}"]`) ?? null;

  // Cached scroll-relative vertical offsets for MOUNTED ticks only (O(mounted)
  // instead of walking all historical ticks on every rebuild).
  const REBUILD_THROTTLE_MS = 250;
  let mountedOffsets: Array<{ idx: number; top: number }> = [];
  let cacheDirty = true;
  let lastRebuildAt = 0;

  function rebuildOffsets(): void {
    cacheDirty = false;
    lastRebuildAt = typeof performance !== 'undefined' ? performance.now() : Date.now();
    if (!scroller) {
      mountedOffsets = [];
      return;
    }
    const base = scroller.getBoundingClientRect().top - scroller.scrollTop;
    const next: Array<{ idx: number; top: number }> = [];
    for (const node of scroller.querySelectorAll<HTMLElement>('[data-rt-msg]')) {
      const id = node.dataset.rtMsg;
      if (!id) continue;
      const idx = tickIndexById.get(id);
      if (idx === undefined) continue;
      next.push({ idx, top: node.getBoundingClientRect().top - base });
    }
    if (next.length > 1) next.sort((a, b) => a.idx - b.idx);
    mountedOffsets = next;
  }

  $effect(() => {
    void ticks;
    void scroller;
    cacheDirty = true;
  });

  // Several short turns can fit in the top third, and the last few can
  // share a clamped scroll position. Keep the chosen turn until the reader
  // actually moves, including when stepping quickly with the keyboard.
  let jumped: { id: string; top: number } | null = null;

  function measure(): void {
    if (!scroller) return;
    if (jumped) {
      const index = tickIndexById.get(jumped.id);
      if (index !== undefined && Math.abs(scroller.scrollTop - jumped.top) < 1) {
        cur = index;
        return;
      }
      jumped = null;
    }
    const atEnd = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 4;
    if (atEnd) {
      cur = Math.max(0, ticks.length - 1);
      return;
    }
    const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
    if (cacheDirty && (mountedOffsets.length === 0 || now - lastRebuildAt >= REBUILD_THROTTLE_MS)) {
      rebuildOffsets();
    }
    if (mountedOffsets.length === 0) return;
    const scrollTop = scroller.scrollTop;
    const band = scroller.clientHeight / 3;
    const target = scrollTop + band;
    let lo = 0;
    let hi = mountedOffsets.length - 1;
    let best = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (mountedOffsets[mid].top <= target) {
        best = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    if (best >= 0) {
      cur = mountedOffsets[best].idx;
    } else {
      const rel = mountedOffsets.map((o) => o.top - scrollTop);
      const local = currentTick(rel, scroller.clientHeight, atEnd);
      cur = mountedOffsets[local]?.idx ?? 0;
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
            // A reflow can move the active turn without a scroll event.
            // Recompute once after the burst, including a changed row window.
            if (s.scrollHeight - s.scrollTop - s.clientHeight >= 4) on();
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
    const target = el(t.id);
    if (!target || !scroller) return;
    target.scrollIntoView({ block: 'start', behavior: 'instant' });
    jumped = { id: t.id, top: scroller.scrollTop };
    // Expanding a window can replace every mounted offset. A direct jump
    // must not reuse the pre-expansion cache during the resize throttle.
    mountedOffsets = [];
    cacheDirty = true;
    cur = i;
  }

  /** Jump straight to a decision anchor in the originating thread, skipping
   *  intervening command/tool output rows (OT-03.13). */
  async function jumpToDecision(anchor: DecisionAnchor): Promise<void> {
    if (anchor.threadId !== sessionId) return;
    currentDecisionId = anchor.id;
    onexpand(anchor.id);
    await flush();
    const escaped = CSS.escape(anchor.id);
    const target =
      el(anchor.id) ??
      scroller?.querySelector<HTMLElement>(`[data-rt-approval="${escaped}"], [data-rt-item="${escaped}"]`) ??
      null;
    if (!target || !scroller) return;
    const details = target.closest<HTMLDetailsElement>('details.rf, details.rt-earlier');
    if (details && !details.open) details.open = true;
    target.scrollIntoView({ block: 'start', behavior: 'instant' });
    jumped = { id: anchor.id, top: scroller.scrollTop };
    mountedOffsets = [];
    cacheDirty = true;
  }

  function stepDecision(direction: 'prev' | 'next'): void {
    const next = stepDecisionAnchor(decisionAnchors, currentDecisionId, direction);
    if (next) void jumpToDecision(next);
  }

  // ⌥↑ / ⌥↓ in this pane (not while typing) and the phone's ⋯ › Jump to….
  $effect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.isComposing || e.keyCode === 229 || e.defaultPrevented || ui.overlayOpen) return;
      if (!e.altKey || e.metaKey || e.ctrlKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
      const pane = paneEl;
      const t = e.target as Element | null;
      // Inside this pane (not while typing), or outside every thread pane —
      // the page after clicking the conversation text — while it is the focused one.
      const here = !!t && (pane?.contains(t) || (untrack(() => focused) && !t.closest('section.rt')));
      if (!pane || !here || t instanceof HTMLTextAreaElement || t instanceof HTMLInputElement) return;
      if (e.shiftKey) {
        if (!untrack(() => decisionAnchors.length)) return;
        e.preventDefault();
        stepDecision(e.key === 'ArrowUp' ? 'prev' : 'next');
        return;
      }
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
      if (e.isComposing || e.keyCode === 229 || e.defaultPrevented || ui.overlayOpen) return;
      if (!((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === 'j')) return;
      const pane = paneEl;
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
    // Alt+arrows belong to the pane jump handler. Bare arrows only move focus.
    if (e.altKey || e.metaKey || e.ctrlKey || e.isComposing || e.keyCode === 229) return;
    const nTotal = railMarkers.length;
    const d = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : e.key === 'Home' ? -i : e.key === 'End' ? nTotal - 1 - i : 0;
    if (!d) return;
    e.preventDefault();
    const n = Math.min(nTotal - 1, Math.max(0, i + d));
    hover = n;
    ((e.currentTarget as HTMLElement).parentElement?.children[n] as HTMLElement | undefined)?.focus();
  }
</script>

{#if shown}
  <nav class="mm" style:--n={railMarkers.length} aria-label="Your messages in this thread" data-testid="runtime-minimap" onmouseleave={() => (hover = null)}>
    {#if decisionAnchors.length > 0}
      <div class="mm-dec-controls" aria-label="Step between decisions">
        <button type="button" class="mm-dec-btn" title="Previous decision (⌥⇧↑)" aria-label="Previous decision" data-testid="runtime-decision-prev" onclick={() => stepDecision('prev')}>↑</button>
        <button type="button" class="mm-dec-btn" title="Next decision (⌥⇧↓)" aria-label="Next decision" data-testid="runtime-decision-next" onclick={() => stepDecision('next')}>↓</button>
      </div>
    {/if}
    {#each railMarkers as m, mi (m.tick.id)}
      {@const isCur = mi === curMarkerIdx}
      <button
        type="button"
        class="mm-tick"
        class:on={isCur}
        class:failed={m.mark === 'failed'}
        class:approval={m.mark === 'approval'}
        aria-label="{m.index + 1}{m.endIndex > m.index ? `–${m.endIndex + 1}` : ''}. {m.tick.text}{m.mark === 'failed' ? ' (failed)' : m.mark === 'approval' ? ' (asked for approval)' : ''}"
        aria-current={isCur ? 'location' : undefined}
        tabindex={isCur ? 0 : -1}
        data-testid="runtime-minimap-tick"
        onmouseenter={() => (hover = mi)}
        onfocus={() => (hover = mi)}
        onblur={() => (hover = null)}
        onkeydown={(e) => railKey(e, mi)}
        onclick={() => void jump(m.index)}
      ></button>
    {/each}
    {#if hover !== null && railMarkers[hover]}
      {@const hm = railMarkers[hover]}
      <span class="mm-label" style:--at="{(hover + 0.5) / railMarkers.length}" aria-hidden="true" data-testid="runtime-minimap-label">{hm.index + 1}{hm.endIndex > hm.index ? `–${hm.endIndex + 1}` : ''}/{ticks.length} · {hm.tick.text}</span>
    {/if}
  </nav>
{/if}

{#if sheet}
  <Modal title="Jump to…" onclose={() => (sheet = false)}>
    {#if decisionAnchors.length > 0}
      <div class="mm-tabs" role="group" aria-label="Jump mode">
        <button type="button" class="mm-tab" aria-pressed={sheetMode === 'messages'} onclick={() => (sheetMode = 'messages')}>Messages ({ticks.length})</button>
        <button type="button" class="mm-tab" aria-pressed={sheetMode === 'decisions'} data-testid="runtime-jump-decisions-tab" onclick={() => (sheetMode = 'decisions')}>Decisions ({decisionAnchors.length})</button>
      </div>
    {/if}
    {#if (sheetMode === 'messages' ? ticks.length : decisionAnchors.length) > 8}
      <div class="mm-filter">
        <input
          type="search"
          class="input mm-search"
          dir="auto"
          aria-label={sheetMode === 'decisions' ? 'Filter decisions' : 'Filter messages'}
          placeholder={sheetMode === 'decisions' ? 'Filter decisions…' : 'Filter messages…'}
          bind:value={sheetQuery}
          onkeydown={(e) => {
            if (e.key === 'Enter' && !isImeComposing(e)) {
              e.preventDefault();
              if (sheetMode === 'decisions' && filteredDecisions[0]) {
                sheet = false;
                void jumpToDecision(filteredDecisions[0]);
              } else if (sheetMode === 'messages' && filteredTicks[0]) {
                sheet = false;
                void jump(filteredTicks[0].i);
              }
            }
          }}
        />
      </div>
    {/if}
    {#if sheetMode === 'decisions'}
      <ol class="mm-list" data-testid="runtime-decision-list">
        {#if filteredDecisions.length === 0}
          <li class="mm-empty">{sheetQuery.trim() ? 'No matching decisions.' : 'No decisions yet.'}</li>
        {:else}
          {#each filteredDecisions as d, di (d.id)}
            <li>
              <button type="button" class="mm-row" class:on={d.id === currentDecisionId} onclick={() => { sheet = false; void jumpToDecision(d); }}>
                <span class="mm-n">{di + 1}</span>
                <span class="ellipsis" dir="auto">{d.label}</span>
                {#if d.skippedCommandOutputs > 0}
                  <span class="mm-mark">{d.skippedCommandOutputs} skipped</span>
                {/if}
              </button>
            </li>
          {/each}
        {/if}
      </ol>
    {:else if filteredTicks.length === 0}
      <ol class="mm-list" data-testid="runtime-jump-list">
        <li class="mm-empty">{sheetQuery.trim() ? 'No matching messages.' : 'No messages yet.'}</li>
      </ol>
    {:else if filteredTicks.length > 40}
      <div class="mm-vlist-wrap" data-testid="runtime-jump-list">
        <VirtualList items={filteredTicks} estimateHeight={40} key={(entry) => entry.t.id}>
          {#snippet row(entry)}
            <button type="button" class="mm-row" class:on={entry.i === cur} onclick={() => { sheet = false; void jump(entry.i); }}>
              <span class="mm-n">{entry.i + 1}</span><span class="ellipsis" dir="auto">{entry.t.text}</span>
              {#if entry.t.mark === 'failed'}<span class="mm-mark failed">Failed</span>{:else if entry.t.mark === 'approval'}<span class="mm-mark approval">Approval</span>{/if}
            </button>
          {/snippet}
        </VirtualList>
      </div>
    {:else}
      <ol class="mm-list" data-testid="runtime-jump-list">
        {#each filteredTicks as { t, i } (t.id)}
          <li>
            <button type="button" class="mm-row" class:on={i === cur} onclick={() => { sheet = false; void jump(i); }}>
              <span class="mm-n">{i + 1}</span><span class="ellipsis" dir="auto">{t.text}</span>
              {#if t.mark === 'failed'}<span class="mm-mark failed">Failed</span>{:else if t.mark === 'approval'}<span class="mm-mark approval">Approval</span>{/if}
            </button>
          </li>
        {/each}
      </ol>
    {/if}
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
  .mm-vlist-wrap {
    display: flex;
    flex-direction: column;
    height: min(60vh, 420px);
  }
  .mm-vlist-wrap > :global(*) {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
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
  .mm-dec-controls {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-block-end: 4px;
  }
  .mm-dec-btn {
    inline-size: 18px;
    block-size: 18px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    line-height: 1;
    cursor: pointer;
    display: grid;
    place-items: center;
  }
  .mm-dec-btn:hover {
    color: var(--text);
    background: var(--hover);
  }
  .mm-tabs {
    display: flex;
    gap: 4px;
    margin-block-end: 8px;
  }
  .mm-tab {
    padding: 4px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .mm-tab[aria-pressed='true'] {
    border-color: var(--accent-line-strong);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
</style>
