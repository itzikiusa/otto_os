<script lang="ts">
  // A run's lifecycle rail (shared run monitoring): one row per stage with its
  // glyph AND word (never colour alone), a short fact (wall time) and a
  // one-line summary clamped to two lines. The selected row is the stage the
  // centre column shows. Optional `lead` rows sit above (a "Result" entry).
  // Arrow keys move between rows. No feature imports: Factory and Workflows
  // both feed `RunStageRow`s.
  import Icon, { type IconName } from '../Icon.svelte';
  import StatusGlyph from '../StatusGlyph.svelte';
  import type { RunStageRow } from './runFormat';

  interface Props {
    /** aria-label of the rail ("Lifecycle"). */
    label: string;
    rows: readonly RunStageRow[];
    value: string;
    onselect: (id: string) => void;
    /** Rows above the stages (e.g. "Result"), drawn the same way. */
    lead?: readonly RunStageRow[];
    /** Rows below the stages that are not stages (Setup, Run details). */
    trail?: readonly { id: string; label: string; icon: IconName; summary?: string }[];
    /** `horizontal`: one scrolling row of compact steps (phone / a narrow pane). */
    orientation?: 'vertical' | 'horizontal';
    testid?: string;
  }
  let { label, rows, value, onselect, lead = [], trail = [], orientation = 'vertical', testid }: Props = $props();
  let nav = $state<HTMLElement | null>(null);

  // A rail longer than its column keeps the shown stage in view.
  $effect(() => {
    void value;
    nav?.querySelector('.sr-row.selected')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });

  function onkey(e: KeyboardEvent): void {
    if (!['ArrowDown', 'ArrowUp', 'ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
    const btns = [...(nav?.querySelectorAll<HTMLButtonElement>('button.sr-row') ?? [])];
    const i = btns.indexOf(document.activeElement as HTMLButtonElement);
    if (i < 0) return;
    e.preventDefault();
    const next = e.key === 'Home' ? 0 : e.key === 'End' ? btns.length - 1 : Math.min(btns.length - 1, Math.max(0, i + (e.key === 'ArrowDown' || e.key === (document.dir === 'rtl' ? 'ArrowLeft' : 'ArrowRight') ? 1 : -1)));
    btns[next]?.focus();
  }
</script>

{#snippet row(r: RunStageRow, last: boolean)}
  <li class="sr-item" class:last>
    <button
      type="button"
      class="sr-row"
      class:selected={r.id === value}
      aria-current={r.id === value ? 'step' : undefined}
      data-testid="stage-row-{r.id}"
      data-state={r.glyph}
      onclick={() => onselect(r.id)}
      onkeydown={onkey}
    >
      <span class="sr-glyph"><StatusGlyph status={r.glyph} size={16} /></span>
      <span class="sr-text">
        <span class="sr-head">
          <span class="sr-label">{r.label}</span>
          {#if r.meta}<span class="sr-meta">{r.meta}</span>{/if}
        </span>
        <span class="sr-word {r.tone}">{r.word}</span>
        {#if r.summary && orientation === 'vertical'}<span class="sr-summary" dir="auto" title={r.summary}>{r.summary}</span>{/if}
      </span>
    </button>
  </li>
{/snippet}

<nav class="stage-rail" class:horizontal={orientation === 'horizontal'} aria-label={label} bind:this={nav} data-testid={testid}>
  {#if lead.length}
    <ol class="sr-list sr-lead">
      {#each lead as r (r.id)}{@render row(r, true)}{/each}
    </ol>
  {/if}
  <ol class="sr-list">
    {#each rows as r, i (r.id)}{@render row(r, i === rows.length - 1)}{/each}
  </ol>
  {#if trail.length}
    <ul class="sr-list sr-trail">
      {#each trail as r (r.id)}
        <li class="sr-item last">
          <button type="button" class="sr-row" class:selected={r.id === value} aria-current={r.id === value ? 'page' : undefined} data-testid="stage-row-{r.id}" onclick={() => onselect(r.id)} onkeydown={onkey}>
            <span class="sr-glyph"><Icon name={r.icon} size={16} /></span>
            <span class="sr-text"><span class="sr-label">{r.label}</span>{#if r.summary && orientation === 'vertical'}<span class="sr-summary" dir="auto">{r.summary}</span>{/if}</span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</nav>

<style>
  .stage-rail {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .sr-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
  }
  .sr-lead {
    padding-block-end: var(--sp-4);
    border-block-end: 1px solid var(--separator);
  }
  .sr-trail {
    padding-block-start: var(--sp-4);
    border-block-start: 1px solid var(--separator);
  }
  .sr-trail .sr-glyph {
    background: transparent;
    color: var(--text-dim);
  }
  .horizontal .sr-trail {
    padding-block-start: 0;
    border-block-start: 0;
    padding-inline-start: var(--sp-2);
    border-inline-start: 1px solid var(--separator);
  }
  .sr-item {
    position: relative;
  }
  /* The rail's connecting line, between glyphs. */
  .sr-item:not(.last)::before {
    content: '';
    position: absolute;
    inset-inline-start: calc(var(--sp-4) + 7px);
    inset-block: calc(var(--sp-4) + 18px) calc(-1 * var(--sp-1));
    border-inline-start: 1px solid var(--border);
  }
  .sr-row {
    display: flex;
    gap: var(--sp-4);
    align-items: flex-start;
    inline-size: 100%;
    min-block-size: var(--hit-min);
    padding: var(--sp-4);
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    text-align: start;
    cursor: pointer;
    font: inherit;
  }
  .sr-row:hover {
    background: var(--hover);
  }
  .sr-row.selected {
    background: var(--accent-soft);
  }
  .sr-row:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .sr-glyph {
    flex: none;
    display: inline-flex;
    block-size: 18px;
    align-items: center;
    position: relative;
    z-index: 1;
    background: var(--bg);
    border-radius: 50%;
  }
  .sr-text {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    min-inline-size: 0;
    flex: 1;
  }
  .sr-head {
    display: flex;
    gap: var(--sp-3);
    align-items: baseline;
  }
  .sr-label {
    font-size: var(--fs-m);
    font-weight: 500;
    flex: 1;
  }
  .sr-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .sr-word {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sr-word.warning {
    color: var(--warning);
  }
  .sr-word.danger {
    color: var(--danger);
  }
  .sr-word.success {
    color: var(--success);
  }
  /* Horizontal: one scrolling row, no connecting line, no summaries. */
  .horizontal {
    flex-direction: row;
    overflow-x: auto;
    gap: var(--sp-2);
  }
  .horizontal .sr-list {
    flex-direction: row;
    gap: var(--sp-2);
  }
  .horizontal .sr-lead {
    padding-block-end: 0;
    border-block-end: 0;
    padding-inline-end: var(--sp-2);
    border-inline-end: 1px solid var(--separator);
  }
  .horizontal .sr-item::before {
    display: none;
  }
  .horizontal .sr-row {
    inline-size: auto;
    white-space: nowrap;
    padding: var(--sp-3) var(--sp-4);
  }
  .horizontal .sr-text {
    flex-direction: row;
    gap: var(--sp-3);
    align-items: baseline;
  }
  .horizontal .sr-meta {
    display: none;
  }
  .sr-summary {
    font-size: var(--fs-s);
    color: var(--text-dim);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
</style>
