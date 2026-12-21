<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import { displayPrice } from './pricing';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { INT_FMT } from '../../lib/dateFmt';
  import { usageUi } from './usageUiState.svelte';

  let { label, sub, cost, bases, tokens, share, title, action }: {
    label: string; sub: string; cost: number; bases?: string[]; tokens: number; share: number; title?: string; action?: () => void;
  } = $props();
  const descriptionId = $props.id();
  const estimate = $derived(usageUi.chartMetric === 'cost');
  const amount = $derived(estimate ? displayPrice(cost, bases, formatUsd) : formatCount(tokens) + ' tokens');
  const percent = $derived((share > 0 && share < 0.1 ? '<0.1' : Number(share.toFixed(1))) + '%');
</script>

<div class="cost-row" {title}>
  <div class="identity">
    {#if action}
      <button class="name" onclick={action} aria-label={`View ${label} history`} aria-describedby={descriptionId}>{label}</button>
      <span class="sr-only" id={descriptionId}>{amount}, {percent}, {sub}</span>
    {:else}
      <span class="name" dir="auto">{label}</span>
    {/if}
    <span class="meta">{sub}</span>
  </div>
  <div class="portion">
    <div class="track" aria-hidden="true"><span class="bar" style:inline-size={share + '%'}></span></div>
    <span>{percent}</span>
  </div>
  <span class="bar-cost" title={INT_FMT.format(tokens) + ' tokens'}>{amount}</span>
  {#if action}<Icon name="chevronRight" size={12} />{/if}
</div>

<style>
  .cost-row {
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1.3fr) minmax(0, 1fr) minmax(108px, auto) auto;
    align-items: center;
    column-gap: var(--sp-4);
    row-gap: var(--sp-2);
    min-inline-size: 0;
    min-block-size: 48px;
    padding: var(--sp-4);
    border-block-start: 1px solid var(--separator);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .cost-row:has(button):hover { background: var(--hover); }
  .cost-row:has(:focus-visible) { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .identity { display: grid; gap: var(--sp-1); min-inline-size: 0; overflow-wrap: anywhere; }
  .name { min-inline-size: 0; font-size: var(--fs-m); font-weight: 500; color: var(--text); }
  button.name { border: 0; background: transparent; padding: 0; color: var(--accent-text); text-align: start; cursor: pointer; }
  button.name::after { content: ''; position: absolute; inset: 0; }
  .portion { display: grid; grid-template-columns: 1fr 50px; text-align: end; align-items: center; }
  .track { block-size: 6px; background: var(--separator); border-radius: var(--radius-s); overflow: hidden; }
  .bar { display: block; block-size: 100%; background: var(--accent-solid); }
  .bar-cost { color: var(--text); text-align: end; font-size: var(--fs-m); font-weight: 600; }
  @container (max-width: 480px) {
    .cost-row { grid-template-columns: minmax(0, 1fr) auto auto; align-items: baseline; }
    .portion { grid-row: 2; grid-column: 1/-1; }
  }
</style>
