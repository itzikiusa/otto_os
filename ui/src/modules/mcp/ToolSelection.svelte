<script lang="ts">
  let { scope, count, total, disabled = false, change, compact = false, canClear = false }: {
    scope: string; count: number; total: number; disabled?: boolean; compact?: boolean; canClear?: boolean;
    change: (all: boolean) => void;
  } = $props();
</script>

<div class="selection" class:compact role="group" aria-label={scope}>
  {#if !compact}<span>{count} of {total} selected</span>{/if}
  <button type="button" class="btn small" title="Select all · {scope}" disabled={disabled || count >= total} onclick={() => change(true)}>All</button>
  <button type="button" class="btn small" title="Select none · {scope}" disabled={disabled || (!count && !canClear)} onclick={() => change(false)}>None</button>
</div>

<style>
  .selection { display: flex; gap: 4px; align-items: center; flex-wrap: wrap; min-inline-size: 0; }
  .compact { flex-wrap: nowrap; flex: none; }
  span { margin-inline-end: auto; font-size: var(--fs-s); color: var(--text-dim); font-variant-numeric: tabular-nums; padding-inline-end: 8px; }
  .selection :global(.btn) { min-inline-size: 44px; }
  @media (pointer: coarse), (max-width: 640px) {
    .selection :global(.btn) { min-block-size: 44px; }
  }
</style>
