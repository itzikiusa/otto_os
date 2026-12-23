<script lang="ts">
  // One live fact at the end of a sidebar row or a folded section
  // (lib/navFact.ts). The number stays when the row is short of room; the word
  // goes first, whole (the row's tooltip and accessible name still say it).
  import type { NavFact } from '../lib/navFact';

  let { fact }: { fact: NavFact | null } = $props();
</script>

{#if fact}
  <span class="sr-only">{fact.spoken}</span>
  {#if fact.tone === 'needs' && !fact.word}
    <span class="nf nf-count" aria-hidden="true" title={fact.title}>{fact.num}</span>
  {:else}
    <span class="nf {fact.tone}" aria-hidden="true" title={fact.title}>
      {#if fact.tone === 'working'}<span class="nf-dot"></span>{/if}{fact.num}<span class="nf-word">&nbsp;{fact.word}</span>
    </span>
  {/if}
{/if}

<style>
  .nf {
    /* One line of a wrapping row: a word that does not fit beside its number
       moves to the second line, which is not shown. */
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    flex: 0 1000 auto;
    min-inline-size: 20px;
    block-size: 1.4em;
    overflow: hidden;
    color: var(--text-dim);
    font-size: var(--fs-s);
    font-weight: 400;
    font-variant-numeric: tabular-nums;
    line-height: 1.4;
    white-space: nowrap;
  }
  .nf.needs { color: var(--badge-needs-text); font-weight: 600; }
  .nf-count {
    flex-shrink: 0;
    justify-content: center;
    min-inline-size: 18px;
    block-size: 18px;
    padding-inline: 4px;
    border-radius: 999px;
    background: var(--badge-needs-bg);
    color: var(--badge-needs-text);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .nf-dot {
    inline-size: 6px;
    block-size: 6px;
    margin-inline-end: 6px;
    border-radius: 50%;
    background: var(--status-working);
  }
</style>
