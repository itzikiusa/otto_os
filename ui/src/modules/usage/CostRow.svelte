<script lang="ts">
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { usageUi } from './usageUiState.svelte';

  let { label, sub, cost, tokens, share, title, action }: {
    label: string; sub: string; cost: number; tokens: number; share: number; title?: string; action?: () => void;
  } = $props();
  const estimate = $derived(usageUi.chartMetric === 'cost');
</script>

<div class="cost-row" {title}>
  <div class="l1">
    {#if action}
      <button class="name" onclick={action} aria-label={`View ${label} history`}>{label}</button>
    {:else}
      <span class="name" dir="auto">{label}</span>
    {/if}
    <span class="cost bar-cost" title={tokens.toLocaleString() + ' tokens'}>{estimate ? '≈ ' + formatUsd(cost) : formatCount(tokens) + ' tokens'}</span>
  </div>
  <div class="l2">
    <span>{sub}</span>
    <span>{share > 0 && share < 0.1 ? '<0.1' : Number(share.toFixed(1))}%</span>
  </div>
  <div class="track" aria-hidden="true"><span class="bar" style:inline-size={share + '%'}></span></div>
</div>

<style>
  .cost-row {
    position: relative;
    display: grid;
    gap: var(--sp-2);
    padding-block: var(--sp-4);
    min-inline-size: 0;
  }
  .track { block-size: 5px; background: var(--separator); border-radius: var(--radius-s); overflow: hidden; }
  .bar { display: block; block-size: 100%; background: var(--accent-solid); }
  .l1, .l2 { display: flex; justify-content: space-between; align-items: baseline; gap: var(--sp-4); min-inline-size: 0; }
  .name { min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-m); font-weight: 500; }
  button.name { border: 0; background: transparent; padding: 0; color: var(--accent-text); text-align: start; cursor: pointer; }
  button.name::after { content: ''; position: absolute; inset: 0; }
  .cost { flex: none; font-weight: 600; font-variant-numeric: tabular-nums; }
  .l2 { font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  .l2 span:last-child { flex: none; }
</style>
