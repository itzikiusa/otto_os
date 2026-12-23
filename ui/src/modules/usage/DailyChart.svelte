<script module lang="ts">
  import { getNumberFormat } from '../../lib/intlCache';
  const DAILY_INT_FMT = getNumberFormat();
</script>

<script lang="ts">
  // The Usage page's one chart: each day's amount stacked by provider, in the
  // colours of the table under it. Hand-rolled SVG, no dependencies: labelled y
  // ticks, thinned day ticks, one keyboard-reachable hit target per bar (arrows
  // / Home / End move, chartKeys.ts). Pointing at a day shows it in full
  // (DayTip); choosing it narrows the table to that day, choosing it again
  // brings the window back.
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import type { DailyUsage, DailyModelUsage } from '../../lib/api/usage.svelte';
  import { chartTicks } from './chartTicks';
  import { handleBarChartKey } from './chartKeys';
  import DayTip from './DayTip.svelte';
  import { NEUTRAL } from './providerColors';
  import { usageProviderLabel } from './providerCoverage';
  import { shortDay, tokenSegs } from './tokenParts';
  import { usageUi } from './usageUiState.svelte';
  import { calendarDaily, dayParts, type DayPart } from './usageView';

  let { daily, models = [], days, colors }: {
    daily: DailyUsage[]; models?: DailyModelUsage[]; days: number; colors: Map<string, string>;
  } = $props();

  const calendar = $derived(calendarDaily(daily, days));
  const cost = $derived(usageUi.chartMetric === 'cost');
  const fmt = (v: number): string => (cost ? formatUsd(v) : formatCount(v));
  const tickText = (n: number): string => cost && n >= 1000 ? '$' + formatCount(n) : fmt(n);
  const peak = $derived(daily.reduce((max, d) => Math.max(max, usageUi.amount(d)), 0));
  const parts = $derived(dayParts(calendar, models, (item) => usageUi.amount(item)));
  const dayKeys = $derived(calendar.map((d) => d.day));
  const chosen = $derived(dayKeys.includes(usageUi.selectedDailyKey) ? usageUi.selectedDailyKey : '');
  /** Pointed at or focused: the day the tooltip describes. */
  let pointed = $state('');

  function choose(day: string): void {
    usageUi.selectedDailyKey = usageUi.selectedDailyKey === day ? '' : day;
  }
  function onkeydown(event: KeyboardEvent, i: number): void {
    if (event.key === 'Escape' && (pointed || chosen)) {
      event.preventDefault();
      event.stopPropagation();
      if (chosen) usageUi.selectedDailyKey = '';
      pointed = '';
    } else if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      choose(dayKeys[i]);
    } else handleBarChartKey(event, dayKeys, i, 'data-daily-bar', (k) => {
      // Moving along a chosen day takes the table along.
      if (chosen) usageUi.selectedDailyKey = k;
    });
  }

  let width = $state(500);
  const SVG_W = $derived(Math.max(1, width || 500));
  const SVG_H = 232;
  const AXIS_L = 48;
  const AXIS_B = 24;
  const TOP = 6;
  const plotH = SVG_H - AXIS_B;
  const yTicks = $derived(chartTicks(peak, cost));
  const yMax = $derived(yTicks.at(-1) || 1);
  const yOf = (v: number): number => plotH - (v / yMax) * (plotH - TOP);
  // Keep day labels at least 52 px apart.
  function showX(i: number, n: number): boolean {
    return i % Math.max(1, Math.ceil((64 * n) / Math.max(1, SVG_W - AXIS_L))) === 0;
  }

  interface DailyBar {
    d: DailyUsage;
    cx: number;
    segs: { part: DayPart; path: string }[];
    ariaLabel: string;
    showX: boolean;
  }

  const lane = $derived((SVG_W - AXIS_L) / Math.max(1, calendar.length));
  const barW = $derived(Math.max(1, Math.min(44, lane * 0.74)));
  /** A segment; the top one has round shoulders, the others are square. */
  function segPath(x: number, y: number, h: number, top: boolean): string {
    const r = top ? Math.min(2, h, barW / 2) : 0;
    return `M${x},${y + h}V${y + r}Q${x},${y} ${x + r},${y}H${x + barW - r}Q${x + barW},${y} ${x + barW},${y + r}V${y + h}Z`;
  }
  const bars = $derived.by((): DailyBar[] => {
    const n = calendar.length;
    return calendar.map((d, i) => {
      const cx = AXIS_L + (i + 0.5) * lane;
      const list = parts.get(d.day) ?? [];
      let sum = 0;
      const segs = list.map((part, k) => {
        const bottom = yOf(sum);
        sum += part.value;
        // A hairline of ground between providers, unless the piece is thinner.
        const full = bottom - yOf(sum);
        const h = k > 0 && full > 3 ? full - 1.5 : full;
        return { part, path: segPath(cx - barW / 2, yOf(sum), h, k === list.length - 1) };
      });
      const who = [...list].reverse().map((p) => `${p.provider ? usageProviderLabel(p.provider) : 'Other'} ${fmt(p.value)}`);
      const types = tokenSegs(d).map((s) => `${s.label} ${DAILY_INT_FMT.format(s.v)}`);
      return {
        d,
        cx,
        segs,
        ariaLabel: [
          `${shortDay(d.day)} · ${cost ? '≈ ' + formatUsd(d.cost_usd) : DAILY_INT_FMT.format(usageUi.amount(d)) + ' tokens'}`,
          ...(d.total_tokens > 0 || d.cost_usd > 0 ? [...who, ...types] : []),
        ].join(' · '),
        showX: showX(i, n) && cx <= SVG_W - 24,
      };
    });
  });
  const tip = $derived(bars.find((b) => b.d.day === pointed));
  /** The bar Tab reaches: the chosen day, else the newest with usage. */
  const tabStop = $derived(chosen || (daily.at(-1)?.day ?? dayKeys.at(-1) ?? ''));
</script>

{#if daily.length === 0 || peak === 0}
  <p class="nothing" data-testid="daily-cost-empty">{cost && daily.some(d => d.total_tokens > 0) ? 'Tokens were recorded, but no cost was reported. Switch to Tokens to inspect daily activity.' : 'Nothing recorded in this window.'}</p>
{:else}
  <div class="usage-chart" dir="ltr" bind:clientWidth={width}>
    <svg class="daily-svg" class:chosen={!!chosen} viewBox="0 0 {SVG_W} {SVG_H}" role="group" aria-label="{cost ? 'Estimated cost' : 'Tokens'} per day over the last {days} days, by provider, peak {fmt(peak)}">
      {#each yTicks as tick (tick)}
        <line class="grid-line" x1={AXIS_L} y1={yOf(tick)} x2={SVG_W} y2={yOf(tick)} />
        <text class="axis-label y-label" x={AXIS_L - 8} y={yOf(tick)} text-anchor="end">{tickText(tick)}</text>
      {/each}
      {#each bars as b, i (b.d.day)}
        <g class="day" class:on={b.d.day === chosen}>
          {#each b.segs as s (s.part.provider)}
            <path d={s.path} fill={colors.get(s.part.provider) ?? NEUTRAL} data-provider={s.part.provider} />
          {/each}
        </g>
        <!-- The whole column is the target, so a short day is as easy to hit. -->
        <rect class="bar-hit" data-daily-bar={b.d.day} role="button"
          tabindex={tabStop === b.d.day ? 0 : -1}
          aria-label={b.ariaLabel}
          aria-pressed={chosen === b.d.day}
          onclick={() => choose(b.d.day)}
          onpointerenter={() => (pointed = b.d.day)}
          onpointerleave={() => { if (pointed === b.d.day) pointed = ''; }}
          onfocus={(e) => { if (e.currentTarget.matches(':focus-visible')) pointed = b.d.day; }}
          onblur={() => { if (pointed === b.d.day) pointed = ''; }}
          onkeydown={(event) => onkeydown(event, i)}
          x={b.cx - lane / 2} y={0} width={lane} height={plotH} />
        {#if b.showX}<text class="axis-label" x={b.cx} y={SVG_H - 5} text-anchor="middle">{shortDay(b.d.day)}</text>{/if}
      {/each}
    </svg>
    {#if tip}<DayTip day={tip.d} parts={parts.get(tip.d.day) ?? []} {colors} x={tip.cx} {lane} {width} />{/if}
  </div>
{/if}

<style>
  .usage-chart {
    position: relative;
    min-inline-size: 0;
  }
  .daily-svg {
    inline-size: 100%;
    block-size: 232px;
    display: block;
    overflow: visible;
  }
  .grid-line {
    stroke: var(--separator);
    stroke-width: 1;
  }
  .axis-label {
    fill: var(--text-dim);
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  .y-label {
    dominant-baseline: middle;
  }
  .day { pointer-events: none; }
  .chosen .day:not(.on) { opacity: 0.35; }
  .bar-hit {
    fill: transparent;
    cursor: pointer;
  }
  .bar-hit:hover { fill: var(--hover); }
  .bar-hit:focus-visible {
    stroke: var(--accent-text);
    stroke-width: 2;
    outline: none;
  }
  .nothing {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
