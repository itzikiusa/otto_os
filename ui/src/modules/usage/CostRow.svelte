<script lang="ts">
  // One line of "Where it went": colour, name, bar, share, amount. The exact
  // counts are in the tooltip and in the button's description.
  import Icon from '../../lib/components/Icon.svelte';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { NEUTRAL } from './providerColors';
  import { usageUi } from './usageUiState.svelte';
  import { shareText, type Measured } from './usageView';

  let { label, sub = '', hint = '', item, share, color = NEUTRAL, title, action }: {
    label: string;
    /** Shown under the name; `hint` only in the tooltip and to a screen reader. */
    sub?: string; hint?: string; item: Measured; share: number; color?: string; title?: string; action?: () => void;
  } = $props();
  const descriptionId = $props.id();
  const estimate = $derived(usageUi.chartMetric === 'cost');
  const amount = $derived(estimate ? '≈ ' + formatUsd(item.cost_usd) : formatCount(usageUi.amount(item)));
  const percent = $derived(shareText(share));
</script>

<div class="cost-row" title={[hint, sub, title].filter(Boolean).join('\n')}>
  <i class="swatch" style:background={color} aria-hidden="true"></i>
  <div class="identity">
    {#if action}
      <button class="name" onclick={action} aria-label={`View ${label} history`} aria-describedby={descriptionId}>{label}</button>
      <span class="sr-only" id={descriptionId}>{amount}{estimate ? '' : ' tokens'}, {percent}{hint ? ', ' + hint : ''}{sub ? ', ' + sub : ''}</span>
    {:else}
      <span class="name" dir="auto">{label}</span>
    {/if}
    {#if sub}<span class="meta">{sub}</span>{/if}
  </div>
  <div class="track" aria-hidden="true"><span class="fill" style:inline-size={share + '%'} style:background={color}></span></div>
  <span class="share">{percent}</span>
  <span class="amount">{amount}</span>
  <span class="go">{#if action}<Icon name="chevronRight" size={12} />{/if}</span>
</div>

<style>
  .cost-row {
    position: relative;
    display: grid;
    grid-template-columns: 10px minmax(120px, 200px) minmax(0, 1fr) 40px minmax(72px, auto) 12px;
    align-items: center;
    column-gap: var(--sp-5);
    min-inline-size: 0;
    min-block-size: 38px;
    padding-block: var(--sp-2);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-m);
  }
  .cost-row:has(button):hover { background: var(--hover); }
  .cost-row:has(:focus-visible) { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .swatch { inline-size: 10px; block-size: 10px; border-radius: 2px; }
  .identity { display: grid; min-inline-size: 0; }
  .name { min-inline-size: 0; font: inherit; font-weight: 600; color: var(--text); overflow-wrap: anywhere; }
  button.name { border: 0; background: transparent; padding: 0; text-align: start; cursor: pointer; }
  button.name::after { content: ''; position: absolute; inset: 0; }
  .meta { font-size: var(--fs-s); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .track { block-size: 6px; border-radius: var(--radius-s); background: var(--separator); overflow: hidden; }
  .fill { display: block; block-size: 100%; min-inline-size: 2px; border-radius: inherit; }
  .share { text-align: end; color: var(--text-dim); }
  .amount { text-align: end; font-weight: 600; white-space: nowrap; }
  .go { display: inline-flex; color: var(--text-dim); }
  @container (max-width: 560px) {
    .cost-row { grid-template-columns: 10px minmax(0, 1fr) 40px auto 12px; column-gap: var(--sp-4); }
    .track { grid-row: 2; grid-column: 2 / -1; }
    .share { grid-column: 3; }
  }
  @media (pointer: coarse) {
    .cost-row { min-block-size: 44px; }
  }
</style>
