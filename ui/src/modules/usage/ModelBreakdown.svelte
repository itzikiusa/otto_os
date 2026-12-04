<script lang="ts">
  // "Where it went › Model": a per-day stacked chart by model, then one
  // two-line row per (provider, model), biggest cost first. Data comes
  // straight from UsageSummary.models / daily_models.
  import CostRow from './CostRow.svelte';
  import { costRows } from './usageOutlook';
  import { breakdownTitle, shortDay } from './tokenParts';
  import { calendarDayRange } from './calendarDays';
  import { handleBarChartKey } from './chartKeys';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import type { ModelUsage, DailyModelUsage } from '../../lib/api/usage.svelte';

  let {
    models,
    dailyModels,
    days,
    provider = 'all',
    onprovider,
  }: {
    models: ModelUsage[];
    dailyModels: DailyModelUsage[];
    days: number;
    provider?: string;
    onprovider?: (provider: string) => void;
  } = $props();

  let localProvider = $state<string>('all');
  const requestedProvider = $derived(onprovider ? provider : localProvider);
  const providers = $derived([...new Set(models.map((m) => m.provider))].sort());
  // A filter left over from another window falls back to "all".
  const activeProvider = $derived(requestedProvider === 'all' || providers.includes(requestedProvider) ? requestedProvider : 'all');

  function setProvider(next: string): void {
    if (onprovider) onprovider(next);
    else localProvider = next;
  }

  const shown = $derived(activeProvider === 'all' ? models : models.filter((m) => m.provider === activeProvider));
  const rows = $derived(costRows(shown, (m) => `${m.provider}\u0000${m.model}`, (m) => m.model));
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
  const label = (m: { provider: string; model: string }) => `${m.provider} · ${m.model || 'unknown'}`;
  const series = $derived.by(() => {
    const top = [...shown].sort((a, b) => b.total_tokens - a.total_tokens).slice(0, 5).map(label);
    const out = top.map((name, i) => ({ name, color: PALETTE[i] }));
    if (shown.length > top.length) out.push({ name: 'Other', color: PALETTE[5] });
    return out;
  });

  type Day = { day: string; total: number; cost: number; parts: Map<string, number> };
  const byDay = $derived.by(() => {
    const names = new Set(series.map((s) => s.name));
    const map = new Map<string, Day>();
    for (const d of shownDaily) {
      let e = map.get(d.day);
      if (!e) {
        e = { day: d.day, total: 0, cost: 0, parts: new Map() };
        map.set(d.day, e);
      }
      const name = label(d);
      const key = names.has(name) ? name : 'Other';
      e.parts.set(key, (e.parts.get(key) ?? 0) + d.total_tokens);
      e.total += d.total_tokens;
      e.cost += d.cost_usd;
    }
    const dates = calendarDayRange(days, [...map.keys()]);
    return dates.map((day) => map.get(day) ?? { day, total: 0, cost: 0, parts: new Map() });
  });
  const maxDay = $derived(Math.max(1, ...byDay.map((d) => d.total)));

  let chartWidth = $state(500);
  const W = $derived(Math.max(240, chartWidth || 500));
  let selectedDayKey = $state('');
  const latestOccupiedDay = $derived(byDay.findLast((d) => d.total > 0) ?? byDay.at(-1));
  const selectedDay = $derived(byDay.find(d => d.day === selectedDayKey) ?? latestOccupiedDay);
  const H = 120;
  const AXIS_L = 52;
  const AXIS_B = 22;
  const yTicks = $derived.by(() => {
    const raw = Math.max(maxDay / 3, 1);
    const mag = Math.pow(10, Math.floor(Math.log10(raw)));
    const nice = Math.ceil(raw / mag) * mag;
    return [0, nice, nice * 2, nice * 3];
  });
  const yMax = $derived(yTicks[yTicks.length - 1] || 1);
  const plotH = H - AXIS_B;
  function showX(i: number, n: number): boolean {
    const step = Math.max(1, Math.ceil((52 * n) / Math.max(1, W - AXIS_L)));
    return i % step === 0;
  }
  const dayKeys = $derived(byDay.map((d) => d.day));
  const visibleRows = $derived(rows.slice(0, ROW_CAP));
  const hiddenCost = $derived(hidden.reduce((a, r) => a + r.item.cost_usd, 0));

  function dayTitle(d: Day): string {
    if (d.total === 0 && d.cost === 0) {
      return `${shortDay(d.day)} · no usage`;
    }
    const parts = series
      .map((s) => [s.name, d.parts.get(s.name) ?? 0] as const)
      .filter(([, v]) => v > 0)
      .map(([n, v]) => `${n} ${v.toLocaleString()}`);
    return `${shortDay(d.day)} · ${d.total.toLocaleString()} tokens (≈ ${formatUsd(d.cost)})${parts.length ? `\n${parts.join('\n')}` : ''}`;
  }

  interface ModelBar {
    d: Day;
    cx: number;
    bw: number;
    segs: { name: string; color: string; y: number; h: number }[];
    title: string;
    showX: boolean;
    shortLabel: string;
  }

  const bars = $derived.by((): ModelBar[] => {
    const n = byDay.length;
    if (n === 0) return [];
    const span = W - AXIS_L;
    const bw = Math.max(2, Math.min(40, (span / n) * 0.7));
    const out: ModelBar[] = new Array(n);
    for (let i = 0; i < n; i++) {
      const d = byDay[i];
      const cx = AXIS_L + ((i + 0.5) / n) * span;
      const barH = (d.total / yMax) * plotH;
      const denom = Math.max(1, d.total);
      const segs: { name: string; color: string; y: number; h: number }[] = [];
      let off = 0;
      for (const s of series) {
        const h = ((d.parts.get(s.name) ?? 0) / denom) * barH;
        if (h > 0) {
          segs.push({ name: s.name, color: s.color, y: plotH - barH + off, h });
          off += h;
        }
      }
      out[i] = {
        d,
        cx,
        bw,
        segs,
        title: dayTitle(d),
        showX: showX(i, n),
        shortLabel: shortDay(d.day),
      };
    }
    return out;
  });
  const selectedDayTitle = $derived(selectedDay ? dayTitle(selectedDay) : '');
</script>

<section class="models" aria-label="By model" data-testid="usage-models">
  {#if providers.length > 1}
  <div class="panel-head">
        <div class="segmented" role="group" aria-label="Provider">
          <button aria-pressed={activeProvider === 'all'} class:active={activeProvider === 'all'} onclick={() => setProvider('all')}>All</button>
          {#each providers as p (p)}
            <button aria-pressed={activeProvider === p} class:active={activeProvider === p} onclick={() => setProvider(p)}>{p}</button>
          {/each}
        </div>
  </div>
  {/if}

  {#if shown.length === 0}
    <p class="dim small">No usage in this window. Each model appears here with its token counts as agents run.</p>
  {:else}
    {#if byDay.length > 0}
      <div class="legend">
        {#each series as s (s.name)}
          <span class="lg"><i style="background: {s.color}"></i>{s.name}</span>
        {/each}
      </div>
      <div class="model-chart" bind:clientWidth={chartWidth}>
      <svg class="model-svg" viewBox="0 0 {W} {H}" role="group" aria-label="Daily tokens by model over the last {days} days, peak {formatCount(maxDay)} tokens">
        {#each yTicks as t (t)}
          {@const y = plotH - (t / yMax) * plotH}
          <line class="grid-line" x1={AXIS_L} y1={y} x2={W} y2={y} />
          <text class="axis-label" x={AXIS_L - 4} y={y + 4} text-anchor="end">{formatCount(t)}</text>
        {/each}
        {#each bars as b, i (b.d.day)}
          {#each b.segs as seg (seg.name)}
            <rect
              x={b.cx - b.bw / 2}
              y={seg.y}
              width={b.bw}
              height={seg.h}
              fill={seg.color}
              rx="1"
            />
          {/each}
          <rect class="bar-hit" data-model-bar={b.d.day} x={b.cx - b.bw / 2} y="0" width={b.bw} height={plotH}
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
          <label>Day <select class="input" aria-label="Model tokens day" value={selectedDay.day} onchange={(event) => (selectedDayKey = event.currentTarget.value)}>
            {#each byDay as d (d.day)}<option value={d.day}>{d.day}</option>{/each}
          </select></label>
          <p role="status">{selectedDay.day} · {selectedDayTitle}</p>
        </div>
      {/if}
    {/if}

    <div class="rows">
      {#each visibleRows as r (r.key)}
        {@const m = r.item}
        <CostRow label={m.model || 'unknown'} cost={m.cost_usd} share={r.share} title={breakdownTitle(m)}
          sub="{m.provider} · {formatCount(m.total_tokens)} tokens · input {formatCount(m.input_tokens)} · output {formatCount(m.output_tokens)} · cache read {formatCount(m.cache_read_tokens)} · cache write {formatCount(m.cache_write_tokens)}" />
      {/each}
      {#if hidden.length > 0}
        <p class="dim small" data-testid="usage-models-more">{formatCount(hidden.length)} smaller models ≈ {formatUsd(hiddenCost)} · Export saves every model</p>
      {/if}
    </div>
  {/if}
</section>

<style>
  .models {
    min-inline-size: 0;
  }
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
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    margin-bottom: 6px;
    font-size: var(--fs-xs);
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
  .model-svg {
    width: 100%;
    height: 130px;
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
    font-size: var(--fs-xs);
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
    .model-chart-details select { min-height: var(--hit-min); }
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
