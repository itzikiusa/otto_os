<script lang="ts">
  // The optional Board view: the same items in stage columns (Spec & plan,
  // Build, Verify, Review, Ship). Each card says its state in a word with a
  // glyph; needs-you cards lead their column. The board scrolls sideways
  // inside its own box on a narrow window, never the page.
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import type { FactoryItemSummary } from '../../lib/api/types';
  import { costLabel, itemWord, nowLine, workTime, workTimeTitle, type BoardColumnId } from './factoryModel';

  interface Props {
    columns: readonly { id: BoardColumnId; label: string; items: FactoryItemSummary[] }[];
    onopen: (id: string) => void;
    onmenu: (e: MouseEvent, it: FactoryItemSummary) => void;
  }
  let { columns, onopen, onmenu }: Props = $props();
</script>

<div class="board" data-testid="factory-board">
  {#each columns as c (c.id)}
    <section class="b-col" aria-labelledby="col-{c.id}">
      <h2 class="b-head" id="col-{c.id}">{c.label} <span class="b-count">{c.items.length}</span></h2>
      {#if !c.items.length}
        <p class="b-empty">Nothing here</p>
      {/if}
      {#each c.items as it (it.id)}
        {@const w = itemWord(it)}
        <button type="button" class="b-card" class:needs={it.state === 'needs_you'} class:bad={w.tone === 'danger'} data-testid="board-card-{it.key}" onclick={() => onopen(it.id)} oncontextmenu={(e) => onmenu(e, it)}>
          <span class="b-top"><span class="b-key">{it.key}</span><span class="b-word {w.tone}"><StatusGlyph status={w.glyph} size={14} />{w.word}</span></span>
          <span class="b-title" dir="auto">{it.title}</span>
          <span class="b-now" dir="auto">{nowLine(it)}</span>
          <span class="b-meta">{#if it.active_secs}<span title={workTimeTitle(it)}>{workTime(it)}</span>{/if}{#if costLabel(it.cost)}<span>{costLabel(it.cost)}</span>{/if}{#if it.repo_name}<span class="ellipsis">{it.repo_name}</span>{/if}</span>
        </button>
      {/each}
    </section>
  {/each}
</div>

<style>
  .board {
    display: grid;
    grid-template-columns: repeat(5, minmax(220px, 1fr));
    gap: var(--sp-5);
    overflow-x: auto;
    padding-block: var(--sp-4) var(--sp-8);
    align-items: start;
  }
  .b-col {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    min-inline-size: 0;
  }
  .b-head {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  .b-count {
    font-weight: 400;
  }
  .b-empty {
    margin: 0;
    padding: var(--sp-5);
    border: 1px dashed var(--border);
    border-radius: var(--radius-m);
    font-size: var(--fs-s);
    color: var(--text-dim);
    text-align: center;
  }
  .b-card {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-4) var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    text-align: start;
    font: inherit;
    cursor: pointer;
    min-inline-size: 0;
  }
  .b-card:hover {
    background: var(--hover);
  }
  .b-card:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }
  .b-card.needs {
    border-inline-start: 3px solid var(--warning);
  }
  .b-card.bad {
    border-inline-start: 3px solid var(--danger);
  }
  .b-top {
    display: flex;
    justify-content: space-between;
    gap: var(--sp-4);
    font-size: var(--fs-s);
  }
  .b-key {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .b-word {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    color: var(--text-dim);
  }
  .b-word.warning {
    color: var(--warning);
  }
  .b-word.danger {
    color: var(--danger);
  }
  .b-word.success {
    color: var(--success);
  }
  .b-title {
    font-size: var(--fs-m);
    font-weight: 500;
  }
  .b-now {
    font-size: var(--fs-s);
    color: var(--text-dim);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .b-meta {
    display: flex;
    gap: var(--sp-4);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    min-inline-size: 0;
  }
</style>
