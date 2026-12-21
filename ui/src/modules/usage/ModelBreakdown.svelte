<script module lang="ts">
  import { getNumberFormat } from '../../lib/intlCache';
  const MODEL_INT_FMT = getNumberFormat();
</script>

<script lang="ts">
  // "Where it went › Model": a per-day stacked chart by model, then one
  // two-line row per (provider, model), biggest cost first. Data comes
  // straight from UsageSummary.models / daily_models.
  import ModelPricing from './ModelPricing.svelte';
  import { priceRows, basisText, displayPrice } from './pricing';
  import CostRow from './CostRow.svelte';
  import { usageUi } from './usageUiState.svelte';
  import { costRows } from './usageOutlook';
  import { breakdownTitle, shortDay } from './tokenParts';
  import { calendarDayRange } from './calendarDays';
  import { chartTicks } from './chartTicks';
  import { handleBarChartKey } from './chartKeys';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { usageProviderLabel } from './providerCoverage';
  import type { ModelUsage, DailyModelUsage } from '../../lib/api/usage.svelte';

  let {
    models,
    dailyModels,
    days,
    provider = 'all',
    providers, query, onquery,
    onprovider,
  }: {
    models: ModelUsage[];
    dailyModels: DailyModelUsage[];
    days: number;
    provider?: string;
    providers: string[];
    query: string;
    onquery: (q: string) => void;
    onprovider?: (provider: string) => void;
  } = $props();

  let localProvider = $state<string>('all');
  const requestedProvider = $derived(onprovider ? provider : localProvider);
  // A filter left over from another window falls back to "all".
  const activeProvider = $derived(requestedProvider === 'all' || providers.includes(requestedProvider) ? requestedProvider : 'all');

  function setProvider(next: string): void {
    if (onprovider) onprovider(next);
    else localProvider = next;
  }

  const shown = $derived(activeProvider === 'all' ? models : models.filter((m) => m.provider === activeProvider));
  const modelKey = (m: { provider: string; model: string }) => `${m.provider}\u0000${m.model}`;
  const rows = $derived(costRows(shown, modelKey, (m) => m.model, usageUi.chartMetric));
  // Rows beyond the biggest 50 stay out of the DOM (a provider can record
  // thousands of distinct model names — 15k rows froze the page for 1.7 s);
  // the view's Export still saves every one.
  const ROW_CAP = 50;
  const hidden = $derived(rows.slice(ROW_CAP));
  const shownDaily = $derived(
    activeProvider === 'all' ? dailyModels : dailyModels.filter((d) => d.provider === activeProvider),
  );

  // Chart series: the 5 biggest models get their own colour, the rest fold
  // into "Other" (more than 6 categorical colours stop being distinguishable).
  const PALETTE = ['var(--cat-1)', 'var(--cat-2)', 'var(--cat-3)', 'var(--cat-4)', 'var(--cat-5)', 'var(--cat-6)'];
  const label = (m: { provider: string; model: string }) => `${usageProviderLabel(m.provider)} · ${m.model || 'unknown'}`;
  const cost = $derived(usageUi.chartMetric === 'cost');
  const value = (m: { cost_usd: number; total_tokens: number }) => cost ? m.cost_usd : m.total_tokens;
  const formatValue = (n: number) => cost ? formatUsd(n) : MODEL_INT_FMT.format(n);
  const tick = (n: number) => cost ? (n >= 1000 ? '$' + formatCount(n) : formatUsd(n)) : formatCount(n);
  const series = $derived.by(() => {
    const out = rows.slice(0, 5).map(({ key, item }, i) => ({ key, name: label(item), color: PALETTE[i] }));
    if (shown.length > out.length) out.push({ key: 'Other', name: 'Other', color: PALETTE[5] });
    return out;
  });

  type Day = { day: string; total: number; cost: number; bases: Set<string>; parts: Map<string, number> };
  const byDay = $derived.by(() => {
    const keys = new Set(series.map((s) => s.key));
    const map = new Map<string, Day>();
    for (const d of shownDaily) {
      let e = map.get(d.day);
      if (!e) {
        e = { day: d.day, total: 0, cost: 0, bases: new Set<string>(), parts: new Map() };
        map.set(d.day, e);
      }
      const id = modelKey(d);
      const key = keys.has(id) ? id : 'Other';
      e.parts.set(key, (e.parts.get(key) ?? 0) + value(d));
      e.total += d.total_tokens;
      e.cost += d.cost_usd;
      for (const basis of d.price_bases ?? []) e.bases.add(basis);
    }
    const dates = calendarDayRange(days, [...map.keys()]);
    return dates.map((day) => map.get(day) ?? { day, total: 0, cost: 0, bases: new Set<string>(), parts: new Map() });
  });
  const amount = (day: Day) => cost ? day.cost : day.total;
  const maxDay = $derived(Math.max(0, ...byDay.map(amount)));

  let chartWidth = $state(500);
  const W = $derived(Math.max(1, chartWidth || 500));
  let selectedDayKey = $state('');
  const latestOccupiedDay = $derived(byDay.findLast((d) => amount(d) > 0) ?? byDay.at(-1));
  const selectedDay = $derived(byDay.find(d => d.day === selectedDayKey) ?? latestOccupiedDay);
  const H = 152;
  const AXIS_L = 60;
  const AXIS_B = 22;
  const yTicks = $derived(chartTicks(maxDay, cost));
  const yMax = $derived(yTicks.at(-1) || 1);
  const plotH = H - AXIS_B;
  function showX(i: number, n: number): boolean {
    const step = Math.max(1, Math.ceil((64 * n) / Math.max(1, W - AXIS_L)));
    return i % step === 0;
  }
  const dayKeys = $derived(byDay.map((d) => d.day));
  const visibleRows = $derived(rows.slice(0, ROW_CAP));
  const hiddenCost = $derived(hidden.reduce((a, r) => a + r.item.cost_usd, 0));

  function dayDetail(d: Day): string {
    if (d.total === 0 && d.cost === 0) {
      return d.parts.size ? 'Recorded zero' : 'No observation';
    }
    const parts = series
      .map((s) => [s.name, d.parts.get(s.key) ?? 0] as const)
      .filter(([, v]) => v > 0)
      .map(([n, v]) => `${n} ${formatValue(v)}`);
    return `${MODEL_INT_FMT.format(d.total)} tokens${usageUi.chartMetric === 'cost' ? ' (' + displayPrice(d.cost, [...d.bases], formatUsd) + ' · ' + ([...d.bases].join(' + ') || 'unknown') + ')' : ''}${parts.length ? `\n${parts.join('\n')}` : ''}`;
  }

  interface ModelBar {
    d: Day;
    cx: number;
    bw: number;
    segs: { key: string; color: string; y: number; h: number }[];
    title: string;
    showX: boolean;
    shortLabel: string;
  }

  const bars = $derived.by((): ModelBar[] => {
    const n = byDay.length;
    if (n === 0) return [];
    const span = W - AXIS_L;
    const bw = Math.min(44, (span / n) * 0.78);
    const out: ModelBar[] = new Array(n);
    for (let i = 0; i < n; i++) {
      const d = byDay[i];
      const cx = AXIS_L + ((i + 0.5) / n) * span;
      const barH = (amount(d) / yMax) * plotH;
      const denom = amount(d) || 1;
      const segs: { key: string; color: string; y: number; h: number }[] = [];
      let off = 0;
      for (const s of series) {
        const h = ((d.parts.get(s.key) ?? 0) / denom) * barH;
        if (h > 0) {
          segs.push({ key: s.key, color: s.color, y: plotH - barH + off, h });
          off += h;
        }
      }
      out[i] = {
        d,
        cx,
        bw,
        segs,
        title: `${shortDay(d.day)} · ${dayDetail(d)}`,
        showX: showX(i, n) && cx <= W - 24,
        shortLabel: shortDay(d.day),
      };
    }
    return out;
  });
  const selectedDayTitle = $derived(selectedDay ? dayDetail(selectedDay) : '');
</script>

<section class="models" aria-label="By model" data-testid="usage-models">
  <div class="panel-head">
    <input class="input model-search" type="search" dir="auto" aria-label="Search models" placeholder="Search models" value={query} oninput={e => onquery(e.currentTarget.value)} />
    {#if providers.length > 1}
      {#if providers.length > 4 || providers.some(id => usageProviderLabel(id).length > 16)}
        <label class="provider-select">Provider
          <select class="input" aria-label="Model provider" value={activeProvider} onchange={e => setProvider(e.currentTarget.value)}>
            <option value="all">All providers</option>
            {#each providers as p (p)}
              <option value={p}>{usageProviderLabel(p)}</option>
            {/each}
          </select>
        </label>
      {:else}
        <div class="segmented" role="group" aria-label="Provider">
          <button aria-pressed={activeProvider === 'all'} class:active={activeProvider === 'all'} onclick={() => setProvider('all')}>All</button>
          {#each providers as p (p)}
            <button aria-pressed={activeProvider === p} class:active={activeProvider === p} onclick={() => setProvider(p)}>{usageProviderLabel(p)}</button>
          {/each}
        </div>
      {/if}
    {/if}
  </div>
  <span class="sr-only" role="status">{shown.length} matching models</span>

  {#if shown.length === 0 && query.trim()}
    <p class="dim small">No matching models. Change the search or clear it to see all models in this scope.</p>
  {:else if shown.length === 0}
    <p class="dim small">No usage in this window. Each model appears here with its token counts as agents run.</p>
  {:else}
    {#if byDay.length > 0}
      <div class="legend">
        {#each series as s (s.key)}
          <span class="lg"><i style="background: {s.color}"></i>{s.name}</span>
        {/each}
      </div>
      <div class="model-chart" bind:clientWidth={chartWidth}>
      <svg class="model-svg" direction="ltr" viewBox="0 0 {W} {H}" role="group" aria-label="Daily {cost ? 'estimated cost' : 'tokens'} by model over the last {days} days, peak {tick(maxDay)}{cost ? '' : ' tokens'}">
        {#each yTicks as t (t)}
          {@const y = plotH - (t / yMax) * plotH}
          <line class="grid-line" x1={AXIS_L} y1={y} x2={W} y2={y} />
          <text class="axis-label" x={AXIS_L - 4} y={y + 4} text-anchor="end">{tick(t)}</text>
        {/each}
        {#each bars as b, i (b.d.day)}
          {#each b.segs as seg (seg.key)}
            <rect
              x={b.cx - b.bw / 2}
              y={seg.y}
              width={b.bw}
              height={seg.h}
              fill={seg.color}
              rx="1"
            />
          {/each}
          <rect class="bar-hit" data-model-bar={b.d.day} x={b.cx - (W - AXIS_L) / bars.length / 2} y="0" width={(W - AXIS_L) / bars.length} height={plotH}
            role="button" tabindex={selectedDay?.day === b.d.day ? 0 : -1}
            aria-label={b.title} aria-pressed={selectedDay?.day === b.d.day}
            onclick={() => (selectedDayKey = b.d.day)} onfocus={() => (selectedDayKey = b.d.day)}
            onkeydown={(event) => handleBarChartKey(event, dayKeys, i, 'data-model-bar', (k) => (selectedDayKey = k))}
          ><title>{b.title}</title></rect>
          {#if b.showX}
            <text class="axis-label" x={b.cx} y={H - 4} text-anchor="middle">{b.shortLabel}</text>
          {/if}
        {/each}
        <line class="axis-line" x1={AXIS_L} y1={plotH} x2={W} y2={plotH} />
      </svg>
      </div>
      {#if selectedDay}
        <div class="model-chart-details" data-testid="usage-model-details">
          <label>Day <select class="input" aria-label={cost ? 'Model cost day' : 'Model tokens day'} value={selectedDay.day} onchange={(event) => (selectedDayKey = event.currentTarget.value)}>
            {#each byDay as d (d.day)}<option value={d.day}>{d.day}</option>{/each}
          </select></label>
          <p role="status">{selectedDay.day} · {selectedDayTitle}</p>
        </div>
      {/if}
    {/if}

    <ModelPricing models={shown} calendar={dayKeys} />
    <div class="rows">
      <p class="dim small">{visibleRows.length} of {rows.length} models · shares of {query.trim() ? 'matching' : 'selected'} {cost ? 'cost' : 'tokens'}</p>
      {#each visibleRows as r (r.key)}
        {@const m = r.item}
        <CostRow label={m.model || 'unknown'} tokens={m.total_tokens} cost={m.cost_usd} bases={m.pricing?.map(p => p.price_basis)} share={r.percent} title={breakdownTitle(m)}
          sub="{usageProviderLabel(m.provider)} · {cost ? basisText(priceRows([m]), formatUsd) + ' · ' : ''}input {formatCount(m.input_tokens)} · output {formatCount(m.output_tokens)} · cache read {formatCount(m.cache_read_tokens)} · cache write {formatCount(m.cache_write_tokens)}" />
      {/each}
      {#if hidden.length > 0}
        <p class="dim small" data-testid="usage-models-more">{formatCount(hidden.length)} smaller models{#if usageUi.chartMetric === 'cost'} ≈ {formatUsd(hiddenCost)}{/if} · Export saves all matching models</p>
      {/if}
    </div>
  {/if}
</section>

<style>
  .models {
    min-inline-size: 0;
  }
  .model-search { min-inline-size: 0; flex: 1 1 148px; max-inline-size: 100%; }
  .provider-select { display: flex; align-items: center; gap: var(--sp-3); max-inline-size: 100%; }
  .provider-select select { min-inline-size: 0; }
  .panel-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    min-height: 24px;
    margin-bottom: 12px;
    gap: 6px 12px;
  }
  .segmented {
    flex-wrap: wrap;
    max-inline-size: 100%;
    block-size: auto;
  }
  .segmented button { overflow-wrap: anywhere; white-space: normal; min-inline-size: 0; }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    margin-bottom: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .lg {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }
  .lg { overflow-wrap: anywhere; }
  .lg i {
    width: 8px;
    height: 8px;
    border-radius: 2px;
    flex-shrink: 0;
  }
  .model-svg {
    width: 100%;
    height: 152px;
    display: block;
    overflow: visible;
    margin-bottom: 10px;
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
  .bar-hit {
    fill: transparent;
    cursor: crosshair;
  }
  .bar-hit:hover, .bar-hit:focus-visible, .bar-hit[aria-pressed="true"] {
    stroke: var(--accent-text);
    stroke-width: 1;
    outline: none;
  }
  .model-chart { min-width: 0; }
  .model-chart-details { font-size: var(--fs-s); overflow-wrap: anywhere; margin-bottom: 12px; }
  .model-chart-details label { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
  .model-chart-details select { max-width: 100%; }
  .model-chart-details p { white-space: pre-line; margin-block: 8px 0; line-height: 1.5; }
  @media (pointer: coarse), (max-width: 640px) {
    .model-chart-details select, .model-search, .segmented button, .provider-select select { min-block-size: 44px; }
  }
  .dim {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }
  p.small {
    margin: 0;
    line-height: 1.5;
  }
</style>
