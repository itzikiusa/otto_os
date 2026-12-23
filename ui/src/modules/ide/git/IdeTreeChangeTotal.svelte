<script lang="ts">
  // Every change of the project in one line above the tree: with many project folders the
  // changed one can be off screen. Clicking goes to the first change, then to the next.
  import { goToNextChangedFile } from './ideTreeChangeNav';
  import { ideTreeChangeState } from './ideTreeChangeState.svelte';

  const { onarrive }: { onarrive?: (path: string) => void } = $props();
  const summary = $derived(ideTreeChangeState.summary);
</script>

<!-- Always there once the check began, so an agent's first change moves no row. -->
<div class="total" data-testid="ide-tree-change-total">
  {#if summary.total}
    <button type="button" class="total-go" title="Go to the next changed file" onclick={() => void goToNextChangedFile(onarrive)}>{summary.total}</button>
  {/if}
  {#if summary.note}<span class="total-note">{summary.note}</span>{/if}
  {#if ideTreeChangeState.checks.failed}
    <button type="button" class="total-go" title="Check the remaining folders for changes again" onclick={() => ideTreeChangeState.retry()}>Check again</button>
  {/if}
</div>

<style>
  .total { display: flex; flex-wrap: wrap; align-items: center; gap: 0 8px; min-block-size: 20px; padding-inline: 4px; font-size: var(--fs-xs); color: var(--text-dim); }
  .total-go { min-inline-size: 0; padding: 2px 4px; margin-inline-start: -4px; border: 0; border-radius: var(--radius-s); background: none; color: var(--info); font: inherit; text-align: start; cursor: pointer; }
  .total-go:hover { background: var(--hover); text-decoration: underline; }
  @media (pointer: coarse) {
    .total { font-size: var(--fs-s); }
    .total-go { min-block-size: var(--hit-min); }
  }
</style>
