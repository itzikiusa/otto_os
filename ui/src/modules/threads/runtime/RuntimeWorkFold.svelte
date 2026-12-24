<script lang="ts">
  // A finished stretch of the work log under one quiet line that says how
  // long and what was done — "Worked for 2 min 14 s · ran 2 commands and edited
  // 3 files" — and opens to every call (T3 Code's collapsed work log). A stretch that is still running, or holds a failure or an approval
  // waiting on you, is never folded: it renders as is (workLog.ts shouldFold).
  import { getContext, tick, untrack, type Snippet } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { foldScrollCompensation } from './follow';
  import type { WorkEntry } from './timeline';
  import { foldLine, ROW_CHOICES } from './workLog';

  interface FoldAllCtx {
    readonly seq: number;
    readonly open: boolean;
    toggleAll(open: boolean): void;
  }
  const FOLD_ALL_CTX = Symbol.for('otto.runtime.foldAll');

  interface Props {
    id: string;
    entries: WorkEntry[];
    fold: boolean;
    /** The turn's token use ("12.4k tokens") on its last stretch, or ''. */
    tokens?: string;
    /** A step in it the person opened: the fold opens (and keeps its line to close it). */
    keepOpen?: boolean;
    children: Snippet;
  }
  let { id, entries, fold, tokens = '', keepOpen = false, children }: Props = $props();

  let anchorEl = $state<HTMLDivElement | null>(null);
  const choices = getContext<Map<string, boolean> | undefined>(ROW_CHOICES);
  const foldKey = $derived('fold:' + id);
  let userOpen = $state(untrack(() => choices?.get(foldKey) ?? false));
  $effect.pre(() => {
    if (keepOpen && !untrack(() => choices?.has(foldKey))) userOpen = true;
  });
  let prevFold: boolean | null = null;

  // ⌥-click any work fold summary toggles every fold in this stream via shared context (zero per-fold DOM listeners).
  const foldAll = getContext<FoldAllCtx | undefined>(FOLD_ALL_CTX);
  let seenFoldSeq = foldAll?.seq ?? 0;
  $effect(() => {
    if (!foldAll) return;
    const seq = foldAll.seq;
    if (seq !== seenFoldSeq) {
      seenFoldSeq = seq;
      userOpen = foldAll.open;
    }
  });
  function onSummaryClick(e: MouseEvent): void {
    if (!e.altKey) return;
    e.preventDefault();
    const next = !userOpen;
    if (foldAll) foldAll.toggleAll(next);
    else userOpen = next;
  }

  // When a running work block auto-collapses (`false -> true`) while the reader
  // is scrolled up reading, compensate `scrollTop` so text below shifts 0 px.
  $effect.pre(() => {
    const nextFold = fold;
    const wasFolded = prevFold;
    prevFold = nextFold;
    if (wasFolded !== false || !nextFold || !anchorEl) return;
    const scroller = anchorEl.closest<HTMLElement>('.rt-scroll');
    if (!scroller || scroller.dataset.atBottom === '1') return;
    const scrollerTop = scroller.getBoundingClientRect().top;
    const rect = anchorEl.getBoundingClientRect();
    const beforeTop = rect.top - scrollerTop;
    const beforeBottom = rect.bottom - scrollerTop;
    const viewportHeight = scroller.clientHeight;
    void tick().then(() => {
      if (!anchorEl || !scroller.isConnected) return;
      const nowScrollerTop = scroller.getBoundingClientRect().top;
      const afterBottom = anchorEl.getBoundingClientRect().bottom - nowScrollerTop;
      const delta = foldScrollCompensation(
        scroller.dataset.atBottom === '1',
        beforeTop,
        beforeBottom,
        afterBottom,
        viewportHeight,
      );
      if (delta !== 0) scroller.scrollTop += delta;
    });
  });
</script>

<div class="rf-wrap" class:folded={fold} bind:this={anchorEl}>
  {#if fold}
    <details class="rf" bind:open={userOpen} ontoggle={(e) => choices?.set(foldKey, e.currentTarget.open)} data-testid="runtime-fold-{id}">
      <summary onclick={onSummaryClick} title="Click to toggle · ⌥-click to expand or collapse all work in this thread">
        <span class="ellipsis">{foldLine(entries)}{tokens ? ` · ${tokens}` : ''}</span>
        <Icon name="chevronRight" size={12} />
      </summary>
      {#if userOpen}
        <div class="rf-body">{@render children()}</div>
      {/if}
    </details>
  {:else}
    {@render children()}
  {/if}
</div>

<style>
  .rf-wrap {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  /* One dim line, a hairline under it, then the answer (the target's fold). */
  .rf > summary {
    display: flex;
    align-items: center;
    gap: var(--sp-1);
    min-block-size: 32px;
    padding-block: var(--sp-2);
    border-block-end: 1px solid var(--border);
    color: var(--text-dim);
    font-size: var(--fs-m);
    list-style: none;
    cursor: pointer;
  }
  .rf > summary::-webkit-details-marker {
    display: none;
  }
  .rf > summary:hover {
    color: var(--text);
  }
  .rf > summary:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .rf > summary .ellipsis {
    min-width: 0;
  }
  .rf-wrap.folded {
    margin-block-end: var(--sp-3);
  }
  .rf > summary > :global(svg:last-child) {
    transition: transform var(--dur-fast) ease;
  }
  @media (prefers-reduced-motion: reduce) {
    .rf > summary > :global(svg:last-child) {
      transition: none;
    }
  }
  .rf[open] > summary > :global(svg:last-child) {
    transform: rotate(90deg);
  }
  .rf-body {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-inline-start: 14px;
  }
</style>
