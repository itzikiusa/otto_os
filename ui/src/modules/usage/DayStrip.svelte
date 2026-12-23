<script lang="ts">
  // The day the table shows, in words: step to its neighbours, compare it with
  // the day before, see its token types, or go back to the whole window. The
  // same details as the chart's tooltip, for a phone and a screen reader.
  import Icon from '../../lib/components/Icon.svelte';
  import { INT_FMT } from '../../lib/dateFmt';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import type { DailyUsage } from '../../lib/api/usage.svelte';
  import { shortDay, tokenSegs } from './tokenParts';
  import { usageUi } from './usageUiState.svelte';

  let { calendar, days }: { calendar: DailyUsage[]; days: number } = $props();

  const index = $derived(calendar.findIndex((d) => d.day === usageUi.selectedDailyKey));
  const day = $derived(calendar[index]);
  const before = $derived(calendar[index - 1]);
  const cost = $derived(usageUi.chartMetric === 'cost');
  const comparison = $derived.by(() => {
    if (!day || !before) return '';
    const diff = usageUi.amount(day) - usageUi.amount(before);
    if (!diff) return 'Same as ' + shortDay(before.day);
    return (cost ? formatUsd(Math.abs(diff)) : formatCount(Math.abs(diff))) + (diff > 0 ? ' more than ' : ' less than ') + shortDay(before.day);
  });
  function step(offset: number): void {
    const target = calendar[index + offset];
    if (target) usageUi.selectedDailyKey = target.day;
  }
</script>

{#if day}
  <div class="day-strip" data-testid="usage-daily-details">
    <button class="icon-btn" title="Previous day" aria-label="Previous day" disabled={index <= 0} onclick={() => step(-1)}><Icon name="chevronLeft" size={14} /></button>
    <button class="icon-btn" title="Next day" aria-label="Next day" disabled={index >= calendar.length - 1} onclick={() => step(1)}><Icon name="chevronRight" size={14} /></button>
    <p role="status">
      <span class="sr-only">{day.day} · </span><strong>{cost ? '≈ ' + formatUsd(day.cost_usd) : INT_FMT.format(usageUi.amount(day)) + ' tokens'}</strong>{#if cost}{' '}· {INT_FMT.format(day.total_tokens)} tokens{/if}
      {#if comparison}<span class="comparison">{comparison}</span>{/if}
    </p>
    <span class="types">
      {#each tokenSegs(day) as s (s.id)}<span title={INT_FMT.format(s.v)}>{s.label} <b>{formatCount(s.v)}</b></span>{/each}
    </span>
    <button class="btn small ghost whole" onclick={() => (usageUi.selectedDailyKey = '')}>Show all {days} days</button>
  </div>
{/if}

<style>
  .day-strip {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2) var(--sp-4);
    padding-block-end: var(--sp-4);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  p { margin: 0; }
  strong { font-weight: 600; color: var(--text); }
  .comparison { margin-inline-start: var(--sp-3); }
  .types { display: flex; flex-wrap: wrap; gap: var(--sp-1) var(--sp-5); }
  .types b { font-weight: 500; color: var(--text); }
  .whole { margin-inline-start: auto; }
  @media (pointer: coarse) {
    .day-strip button { min-block-size: 44px; min-inline-size: 44px; }
  }
</style>
