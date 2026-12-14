<script lang="ts">
  import { OCC_PAGE_SIZE } from './reportReturn';
  import { occurrenceRange } from './importExplain';

  // A group's occurrence pager: where the list is, what the next press adds,
  // and an explicit last page once every occurrence is shown.
  let { shown, total, onmore }: { shown: number; total: number; onmore: () => void } = $props();
  const range = $derived(occurrenceRange(shown, total, OCC_PAGE_SIZE));
</script>

{#if total > OCC_PAGE_SIZE}
  <div class="sec-occ-more">
    <span class="range" data-testid="occurrence-range">{range.label}</span>
    {#if !range.last}
      <button type="button" class="btn small ghost" onclick={onmore}>{range.more} ({total - Math.min(shown, total)} remaining)</button>
    {/if}
  </div>
{/if}

<style>
  .sec-occ-more { display: flex; flex-wrap: wrap; align-items: center; justify-content: center; gap: var(--sp-3); padding-block-start: var(--sp-2); }
  .range { font-size: var(--fs-s); color: var(--text-dim); }
</style>
