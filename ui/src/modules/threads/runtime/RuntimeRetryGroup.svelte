<script lang="ts">
  // Collapsible repeated-tool-retry group under its first failure (OT-03.21).
  import type { Snippet } from 'svelte';
  import type { ToolRetryGroup } from './toolRetryGroups';
  import type { WorkEntry } from './timeline';

  interface Props {
    group: ToolRetryGroup;
    entryRow: Snippet<[WorkEntry]>;
  }
  let { group, entryRow }: Props = $props();
</script>

<div class="rt-retry-block" data-testid="runtime-retry-group" data-status={group.finalStatus}>
  {@render entryRow(group.firstFailure)}
  <details class="rt-retry-details">
    <summary class="rt-retry-summary">{group.summaryLabel}</summary>
    <div class="rt-retry-children">
      {#each group.retries as retryEntry (retryEntry.item.id)}{@render entryRow(retryEntry)}{/each}
    </div>
  </details>
</div>

<style>
  .rt-retry-block { display: flex; flex-direction: column; gap: 2px; }
  .rt-retry-details { padding-inline-start: 14px; border-inline-start: 2px solid var(--border); font-size: var(--fs-xs); color: var(--text-dim); }
  .rt-retry-summary { cursor: pointer; padding-block: 2px; }
  .rt-retry-children { display: flex; flex-direction: column; gap: 2px; padding-block-start: 2px; }
</style>
