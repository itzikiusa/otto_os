<script lang="ts">
  // The chart's tooltip: one day in full — its total, who used it, and the
  // token types. It never takes the pointer, and stays inside the chart.
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import type { DailyUsage } from '../../lib/api/usage.svelte';
  import { NEUTRAL } from './providerColors';
  import { usageProviderLabel } from './providerCoverage';
  import { shortDay, tokenSegs } from './tokenParts';
  import { usageUi } from './usageUiState.svelte';
  import type { DayPart } from './usageView';

  let { day, parts, colors, x, lane, width }: {
    day: DailyUsage; parts: DayPart[]; colors: Map<string, string>;
    /** The bar's centre and slot width, and the chart's width, in pixels. */
    x: number; lane: number; width: number;
  } = $props();

  const MAX = 6;
  let tipW = $state(210);
  const cost = $derived(usageUi.chartMetric === 'cost');
  const text = (v: number): string => (cost ? '≈ ' + formatUsd(v) : formatCount(v));
  // Beside the bar, on whichever side has room.
  const start = $derived.by(() => {
    const after = x + lane / 2 + 6;
    const at = after + tipW <= width ? after : x - lane / 2 - 6 - tipW;
    return Math.max(0, Math.min(at, width - tipW));
  });
  const rows = $derived([...parts].reverse());
</script>

<div class="day-tip" dir="auto" style:--tip-x="{start}px" bind:offsetWidth={tipW} aria-hidden="true" data-testid="usage-day-tip">
  <p class="head"><strong>{shortDay(day.day)}</strong><span>{text(usageUi.amount(day))}{cost ? '' : ' tokens'}</span></p>
  {#if rows.length}
    <ul>
      {#each rows.slice(0, MAX) as p (p.provider)}
        <li><i style:background={colors.get(p.provider) ?? NEUTRAL}></i><span>{p.provider ? usageProviderLabel(p.provider) : 'Other'}</span><b>{text(p.value)}</b></li>
      {/each}
      {#if rows.length > MAX}<li><i></i><span>{rows.length - MAX} more</span></li>{/if}
    </ul>
    <ul class="types">
      {#each tokenSegs(day) as s (s.id)}
        <li class:off={s.id === 'cache_read' && !cost && !usageUi.cacheReads}><i></i><span>{s.label}</span><b>{formatCount(s.v)}</b></li>
      {/each}
    </ul>
  {:else}
    <p class="none">No usage</p>
  {/if}
</div>

<style>
  .day-tip {
    position: absolute;
    inset-block-start: 0;
    /* The plot is drawn left to right in every language. */
    transform: translateX(var(--tip-x, 0px));
    inline-size: max-content;
    min-inline-size: 180px;
    max-inline-size: min(260px, 100%);
    z-index: 2;
    padding: var(--sp-4) var(--sp-5);
    border-radius: var(--radius-m);
    background: var(--surface);
    border: 1px solid var(--border);
    box-shadow: var(--shadow-card);
    font-size: var(--fs-s);
    pointer-events: none;
  }
  p, ul { margin: 0; padding: 0; }
  .head { display: flex; justify-content: space-between; gap: var(--sp-5); }
  .none { color: var(--text-dim); }
  ul { list-style: none; margin-block-start: var(--sp-3); }
  .types { padding-block-start: var(--sp-3); border-block-start: 1px solid var(--separator); color: var(--text-dim); }
  li { display: grid; grid-template-columns: 8px minmax(0, 1fr) auto; align-items: center; gap: var(--sp-3); line-height: 1.55; }
  li i { inline-size: 8px; block-size: 8px; border-radius: 2px; }
  li b { font-weight: 500; color: var(--text); }
  li span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .off { text-decoration: line-through; }
</style>
