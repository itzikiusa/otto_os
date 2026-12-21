<script module lang="ts">
  import { getNumberFormat } from '../../lib/intlCache';
  const DAILY_INT_FMT = getNumberFormat();
</script>

<script lang="ts">
  // The Usage page's one chart: activity per day (tokens by default, cost one tap
  // away). Hand-rolled SVG, no dependencies: labelled y ticks, thinned day
  // ticks, one keyboard-reachable hit target per bar (arrows / Home / End move,
  // chartKeys.ts) and a Day picker that says the selected day in words — the
  // same details on a phone, where there is no hover.
  import Icon from '../../lib/components/Icon.svelte';
  import { displayPrice } from './pricing';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import type { DailyUsage, DailyModelUsage } from '../../lib/api/usage.svelte';
  import { hasPrice } from './budgetForecast';
  import { chartTicks } from './chartTicks';
  import { handleBarChartKey } from './chartKeys';
  import { calendarDayRange } from './calendarDays';
  import { shortDay, tokenSegs } from './tokenParts';
  import { usageUi } from './usageUiState.svelte';

  import { usageProviderLabel } from './providerCoverage';
  import { scrollFocus } from './scrollFocus';

  let { daily, models = [], days }: { daily: DailyUsage[]; models?: DailyModelUsage[]; days: number } = $props();

  // Keep empty slots on the calendar axis. Only real observations can be
  // compared, shown as zero or included in a breakdown.
  const observed = $derived(new Set(daily.map(d => d.day)));
  const calendarDaily = $derived.by((): DailyUsage[] => {
    if (daily.length === 0) return [];
    const byDay = new Map<string, DailyUsage>();
    for (const d of daily) byDay.set(d.day, d);
    const dates = calendarDayRange(days, daily.map((d) => d.day));
    return dates.map(
      (day) =>
        byDay.get(day) ?? {
          day,
          events: 0,
          input_tokens: 0,
          output_tokens: 0,
          cache_read_tokens: 0,
          cache_write_tokens: 0,
          total_tokens: 0,
          cost_usd: 0,
        },
    );
  });

  const cost = $derived(usageUi.chartMetric === 'cost');
  const fmt = (v: number): string => (cost ? formatUsd(v) : formatCount(v));
  const tickText = (n: number): string => cost && n >= 1000 ? '$' + formatCount(n) : fmt(n);
  const peak = $derived.by(() => {
    let max = 0;
    for (let i = 0; i < daily.length; i++) {
      const v = cost ? daily[i].cost_usd : daily[i].total_tokens;
      if (v > max) max = v;
    }
    return max;
  });
  const selected = $derived(
    calendarDaily.find((d) => d.day === usageUi.selectedDailyKey) ?? daily.at(-1) ?? calendarDaily.at(-1),
  );
  const dayKeys = $derived(calendarDaily.map((d) => d.day));
  const selectedIndex = $derived(dayKeys.indexOf(selected?.day ?? ''));
  const peakDay = $derived(daily.find(d => (cost ? d.cost_usd : d.total_tokens) === peak));
  const value = (d: DailyUsage | DailyModelUsage) => cost ? d.cost_usd : d.total_tokens;
  const previous = $derived(calendarDaily[selectedIndex - 1]);
  const comparison = $derived.by(() => {
    if (!selected || !previous || !observed.has(selected.day)) return '';
    if (!observed.has(previous.day)) return 'No reading for ' + shortDay(previous.day);
    if (cost && (!hasPrice(selected) || !hasPrice(previous))) return 'Cost comparison unavailable';
    const diff = value(selected) - value(previous);
    if (!diff) return 'Same as ' + shortDay(previous.day);
    return fmt(Math.abs(diff)) + (diff > 0 ? ' more than ' : ' less than ') + shortDay(previous.day);
  });

  // The server knows exact per-model day totals. Session-level totals span
  // the entire period and cannot be attributed to the day a session ended.
  const byDay = $derived.by(() => {
    const groups = new Map<string, DailyModelUsage[]>();
    for (const m of models) {
      const group = groups.get(m.day);
      if (group) group.push(m);
      else groups.set(m.day, [m]);
    }
    return groups;
  });
  const contributors = $derived(selected ? byDay.get(selected.day) ?? [] : []);
  const ordered = $derived([...contributors].sort((a, b) => value(b) - value(a) || b.total_tokens - a.total_tokens));
  let expanded = $state(false);
  let modelFilter = $state('');
  const searchable = $derived([...byDay.values()].some(group => group.length > 8));
  const matches = $derived(ordered.filter(m =>
    (usageProviderLabel(m.provider) + ' ' + m.model).toLowerCase().includes(modelFilter.trim().toLowerCase()),
  ));
  function step(offset: number): void {
    const target = dayKeys[selectedIndex + offset];
    if (target) usageUi.selectedDailyKey = target;
  }

  let width = $state(500);
  const SVG_W = $derived(Math.max(1, width || 500));
  const SVG_H = 168;
  const AXIS_L = 60;
  const AXIS_B = 26;
  const plotH = SVG_H - AXIS_B;
  const yTicks = $derived(chartTicks(peak, cost));
  const yMax = $derived(yTicks.at(-1) || 1);
  // Keep day labels at least 52 px apart.
  function showX(i: number, n: number): boolean {
    return i % Math.max(1, Math.ceil((64 * n) / Math.max(1, SVG_W - AXIS_L))) === 0;
  }
  const dayText = (d: DailyUsage): string => !observed.has(d.day)
    ? `${shortDay(d.day)} · No reading`
    : `${shortDay(d.day)} · ${DAILY_INT_FMT.format(d.total_tokens)} tokens${cost ? ' · ' + displayPrice(d.cost_usd, d.price_bases, formatUsd) + ' · ' + (d.price_bases?.join(' + ') || 'unknown') : ''}`;

  interface DailyBar {
    d: DailyUsage;
    cx: number;
    barH: number;
    segs: { label: string; color: string; y: number; h: number }[];
    ariaLabel: string;
    tooltip: string;
    showX: boolean;
    shortLabel: string;
  }

  const lane = $derived((SVG_W - AXIS_L) / Math.max(1, calendarDaily.length));
  const barW = $derived(Math.min(44, lane * 0.78));
  const bars = $derived.by((): DailyBar[] => {
    const n = calendarDaily.length;
    if (n === 0) return [];
    const span = SVG_W - AXIS_L;
    const out: DailyBar[] = new Array(n);
    for (let i = 0; i < n; i++) {
      const d = calendarDaily[i];
      const cx = AXIS_L + ((i + 0.5) / n) * span;
      const v = cost ? d.cost_usd : d.total_tokens;
      const barH = (v / yMax) * plotH;
      const rawSegs = tokenSegs(d);
      const segs: { label: string; color: string; y: number; h: number }[] = [];
      if (!cost && barH > 0) {
        const denom = Math.max(1, d.total_tokens);
        let off = 0;
        for (const s of rawSegs) {
          if (s.pct > 0) {
            const h = (s.v / denom) * barH;
            segs.push({ label: s.label, color: s.color, y: plotH - barH + off, h });
            off += h;
          }
        }
      }
      const ariaLabel = dayText(d);
      const breakdown = rawSegs.map((s) => `${s.label} ${DAILY_INT_FMT.format(s.v)}`).join(' · ');
      out[i] = {
        d,
        cx,
        barH,
        segs,
        ariaLabel,
        tooltip: observed.has(d.day) ? `${ariaLabel} · ${breakdown}` : ariaLabel,
        showX: showX(i, n) && cx <= SVG_W - 24,
        shortLabel: shortDay(d.day),
      };
    }
    return out;
  });

</script>

<section class="chart" aria-labelledby="usage-chart-title">
  <div class="chart-head">
    <h3 id="usage-chart-title">{cost ? 'Cost per day' : 'Tokens per day'}</h3>
    {#if peakDay && peak > 0}
      <button class="btn small peak" onclick={() => (usageUi.selectedDailyKey = peakDay!.day)} title="Inspect the busiest day">
        Peak · {shortDay(peakDay.day)} · {fmt(peak)}
      </button>
    {/if}
  </div>
  {#if daily.length === 0 || peak === 0}
    <p class="dim small" data-testid="daily-cost-empty">{cost && daily.some(d => d.total_tokens > 0) ? 'No positive cost in this window. Switch to Tokens to inspect daily activity.' : 'Nothing recorded in this window.'}</p>
  {:else}
    <div class="usage-chart" bind:clientWidth={width}>
      <svg class="daily-svg" viewBox="0 0 {SVG_W} {SVG_H}" direction="ltr" role="group" aria-label="{cost ? 'Cost' : 'Tokens'} per day over the last {days} days, peak {fmt(peak)}">
        {#each yTicks as tick (tick)}
          {@const y = plotH - (tick / yMax) * plotH}
          <line class="grid-line" x1={AXIS_L} y1={y} x2={SVG_W} y2={y} />
          <text class="axis-label y-label" x={AXIS_L - 4} y={y + 2} text-anchor="end">{tickText(tick)}</text>
        {/each}
        {#each bars as b, i (b.d.day)}
          {#if cost}
            {#if b.barH > 0}<rect class="cost-bar" x={b.cx - barW / 2} y={plotH - b.barH} width={barW} height={b.barH} rx="1" />{/if}
          {:else}
            <!-- Top-to-bottom matches the token legend: input, cache write, cache read, output. -->
            {#each b.segs as s (s.label)}
              <rect x={b.cx - barW / 2} y={s.y} width={barW} height={s.h} fill={s.color} rx="1" />
            {/each}
          {/if}
          <!-- Invisible hit target OVER the bar: hovering the bar shows this day. -->
          <rect class="bar-hit" data-daily-bar={b.d.day} role="button"
            tabindex={selected?.day === b.d.day ? 0 : -1}
            aria-label={b.ariaLabel}
            aria-pressed={selected?.day === b.d.day}
            onclick={() => (usageUi.selectedDailyKey = b.d.day)}
            onfocus={() => (usageUi.selectedDailyKey = b.d.day)}
            onkeydown={(event) => handleBarChartKey(event, dayKeys, i, 'data-daily-bar', (k) => (usageUi.selectedDailyKey = k))}
            x={b.cx - lane / 2} y={0} width={lane} height={plotH}>
            <title>{b.tooltip}</title>
          </rect>
          {#if b.showX}<text class="axis-label" x={b.cx} y={SVG_H - 4} text-anchor="middle">{b.shortLabel}</text>{/if}
        {/each}
        <line class="axis-line" x1={AXIS_L} y1={plotH} x2={SVG_W} y2={plotH} />
      </svg>
    </div>
    {#if selected}
      <div class="usage-chart-details" data-testid="usage-daily-details">
        <div class="picker">
          <button class="icon-btn step-day" title="Previous day" aria-label="Previous day" disabled={selectedIndex <= 0} onclick={() => step(-1)}><Icon name="chevronLeft" size={14} /></button>
          <select class="input" aria-label="Chart day" value={selected.day} onchange={(event) => (usageUi.selectedDailyKey = event.currentTarget.value)}>
            {#each calendarDaily as d (d.day)}<option value={d.day}>{d.day}</option>{/each}
          </select>
          <button class="icon-btn step-day" title="Next day" aria-label="Next day" disabled={selectedIndex >= dayKeys.length - 1} onclick={() => step(1)}><Icon name="chevronRight" size={14} /></button>
        </div>
        <p role="status">
          <span class="sr-only">{selected.day} · </span>
          {#if observed.has(selected.day)}
            {DAILY_INT_FMT.format(selected.total_tokens)} tokens{#if cost} · {displayPrice(selected.cost_usd, selected.price_bases, formatUsd)} · {selected.price_bases?.join(' + ') || 'unknown'}{/if}
            {#if comparison}<span class="comparison">{comparison}</span>{/if}
          {:else}
            No reading for {shortDay(selected.day)}
          {/if}
        </p>
        {#if observed.has(selected.day)}
        {#if models.length}
          <button class="btn small inspect" aria-expanded={expanded}
            onclick={() => { expanded = !expanded; modelFilter = ''; }}>
            Models on {shortDay(selected.day)}
            <Icon name={expanded ? 'chevronUp' : 'chevronDown'} size={12} />
          </button>
        {/if}
        <div class="legend">
          {#each tokenSegs(selected) as segment (segment.label)}
            <span class="lg" title={DAILY_INT_FMT.format(segment.v)}><i style:background={segment.color}></i>{segment.label} <b>{formatCount(segment.v)}</b></span>
          {/each}
        </div>
        {#if expanded && models.length}
          <div class="day-models" data-testid="usage-day-models">
            {#if searchable || modelFilter}
              <input type="search" dir="auto" class="input" placeholder="Find a model or provider" aria-label="Filter models for selected day" bind:value={modelFilter} />
            {/if}
            <div class="day-list" use:scrollFocus>
              <ul>
                {#each matches.slice(0, 50) as m}
                  <li>
                    <bdi>{m.model || 'Unknown model'}</bdi>
                    <span>{usageProviderLabel(m.provider)}</span>
                    <strong>{cost ? displayPrice(m.cost_usd, m.price_bases, formatUsd) + ' · ' + (m.price_bases?.join(' + ') || 'unknown') : formatCount(m.total_tokens) + ' tokens'}</strong>
                  </li>
                {:else}
                  <li>{contributors.length ? 'No matching models.' : 'No model data for this day.'}</li>
                {/each}
              </ul>
            </div>
            {#if matches.length > 50}<p>Showing 50 of {matches.length} models. Narrow the search to see others.</p>{/if}
          </div>
        {/if}
        {/if}
      </div>
    {/if}
  {/if}
</section>

<style>
  .chart {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
    min-inline-size: 0;
  }
  .chart-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--sp-4);
  }
  h3 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .usage-chart {
    min-inline-size: 0;
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .lg {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }
  .lg i {
    width: 8px;
    height: 8px;
    border-radius: 2px;
    flex-shrink: 0;
  }
  .daily-svg {
    inline-size: 100%;
    block-size: 168px;
    display: block;
    overflow: visible;
  }
  .cost-bar {
    fill: var(--accent-solid);
  }
  .grid-line {
    stroke: var(--border);
    stroke-width: 1;
    stroke-dasharray: 3 3;
  }
  .axis-line {
    stroke: var(--border);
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
  .bar-hit {
    fill: transparent;
    cursor: crosshair;
  }
  .bar-hit:hover,
  .bar-hit:focus-visible,
  .bar-hit[aria-pressed='true'] {
    fill: var(--accent-soft);
    stroke: var(--accent-text);
    stroke-width: 1;
    outline: none;
  }
  .usage-chart-details {
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
    color: var(--text-dim);
  }
  .usage-chart-details {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4) var(--sp-5);
    padding: var(--sp-5);
    border-radius: var(--radius-m);
    background: var(--surface);
    border: 1px solid var(--separator);
  }
  .comparison { display: block; color: var(--text-dim); font-weight: 400; }
  .inspect { margin-inline-start: auto; }
  .day-models { inline-size: 100%; }
  .day-list { max-block-size: 212px; overflow-y: auto; }
  .day-list ul { margin: 0; padding: 0; list-style: none; }
  .day-list li {
    display: grid;
    grid-template-columns: minmax(0, 2fr) minmax(0, 1fr) auto;
    align-items: baseline;
    gap: var(--sp-2) var(--sp-4);
    border-block-start: 1px solid var(--separator);
    padding-block: var(--sp-4);
  }
  .day-list bdi, .day-list strong { color: var(--text); font-weight: 500; }
  .day-models input { inline-size: 100%; margin-block-end: var(--sp-4); }
  @container (max-width: 540px) {
    .day-list li { grid-template-columns: minmax(0, 1fr) auto; }
    .day-list li span { grid-column: 1; }
    .day-list strong { grid-column: 2; grid-row: 1; }
    .inspect { margin-inline-start: 0; }
  }
  .picker { display: flex; align-items: center; gap: var(--sp-1); max-inline-size: 100%; }
  .picker .step-day { font-size: var(--fs-xl); }
  .picker select { max-inline-size: 100%; min-inline-size: 0; }
  .usage-chart-details p { margin: 0; font-weight: 500; color: var(--text); }
  .chart-head .peak { color: var(--accent-text); }
  .legend { inline-size: 100%; justify-content: space-between; }
  .lg b { font-weight: 500; color: var(--text); }
  @container (max-width: 540px) {
    .legend { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .lg b { margin-inline-start: auto; }
  }
  .dim {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
    margin: 0;
  }
  @media (pointer: coarse) {
    .usage-chart-details select,
    .peak, .inspect, .day-models input, .picker .step-day {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }
</style>
