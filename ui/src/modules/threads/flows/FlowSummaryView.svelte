<script lang="ts">
  // Flow Monitor › Summary & health: the final summary, the before/after
  // comparison (performance flows), the token breakdown with what the digest /
  // delta re-reviews / dedup saved, the heavy-lock state and machine health.
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import Markdown from '../../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import FlowBadge from './FlowBadge.svelte';
  import { TREND, comparisonTrend, compactNumber, durationLabel } from './flowModel';
  let { snap }: { snap: FlowRunSnapshot } = $props();
  const run = $derived(snap.run);
  const m = $derived(run.metrics ?? {});
  const res = $derived(m.resources ?? null);
  const trends = $derived((run.comparison ?? []).map((c) => ({ c, t: comparisonTrend(c) })));
  const trendLine = $derived((['improved', 'unchanged', 'regressed'] as const).map((t) => `${trends.filter((x) => x.t === t).length} ${t}`).join(' · '));
  // What the run spent vs what the shared digest, dedup and delta re-reviews saved.
  const spent = $derived((m.tokens_in ?? 0) + (m.tokens_out ?? 0));
  const savedPct = $derived(m.tokens_saved_estimate ? Math.round((100 * m.tokens_saved_estimate) / (spent + m.tokens_saved_estimate)) : 0);
  const cachedPct = $derived(m.tokens_in ? Math.round((100 * (m.tokens_cached ?? 0)) / m.tokens_in) : 0);
  const efficiency = $derived(
    [savedPct && `${savedPct}% saved by the shared digest, finding dedup and delta-only re-reviews`, m.tokens_in ? `${cachedPct}% of input served from cache` : '']
      .filter(Boolean)
      .join(' · '),
  );
  /** `42` + `ms` → `42ms`; a value that already ends in its unit (`42ms`, `-20%`) stays. */
  const withUnit = (v: string | number, unit: string | null | undefined): string => {
    const t = String(v);
    return unit && !t.endsWith(unit) ? `${t}${unit}` : t;
  };
  const noSummary = $derived(
    run.status === 'failed' || run.status === 'cancelled' ? 'The flow stopped before writing a summary.' : 'The final summary appears when the flow finishes.',
  );
  const gauges = $derived(
    res
      ? [
          { label: 'CPU', value: res.cpu_load_pct, text: res.cpu_load_pct != null ? `${Math.round(res.cpu_load_pct)}%` : '—', high: 85 },
          { label: 'RAM', value: res.ram_used_pct, text: res.ram_used_pct != null ? `${Math.round(res.ram_used_pct)}%` : '—', high: run.config.max_ram_percent },
        ]
      : [],
  );
</script>

<div class="fsv" data-testid="flow-summary">
  <section>
    <h4>Summary</h4>
    {#if run.summary_markdown}
      <Markdown md={run.summary_markdown} small emoji={false} />
    {:else}
      <p class="fsv-dim" data-testid="flow-summary-empty">{noSummary}</p>
    {/if}
  </section>

  {#if trends.length > 0}
    <section>
      <h4>Before / after</h4>
      <p class="fsv-dim" data-testid="flow-comparison-trend">{trendLine}</p>
      <div class="fsv-scroll">
        <table class="fsv-table" data-testid="flow-comparison">
          <thead><tr><th scope="col">Metric</th><th scope="col">Baseline</th><th scope="col">After</th><th scope="col">Change</th></tr></thead>
          <tbody>
            {#each trends as { c, t }, i (`${i}:${c.metric}`)}
              <tr>
                <th scope="row">{c.metric}</th>
                <td>{withUnit(c.baseline, c.unit)}</td>
                <td>{withUnit(c.after, c.unit)}</td>
                <td class="fsv-change">{typeof c.delta === 'number' ? withUnit(c.delta, c.unit) : c.delta} <FlowBadge meta={TREND[t]} testid="flow-trend-{c.metric}" /></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    </section>
  {/if}

  <section>
    <h4>Tokens</h4>
    <dl class="fsv-stats" data-testid="flow-tokens">
      <div><dt>In</dt><dd>{compactNumber(m.tokens_in)}</dd></div>
      <div><dt>Out</dt><dd>{compactNumber(m.tokens_out)}</dd></div>
      <div><dt>Cached</dt><dd>{compactNumber(m.tokens_cached)}</dd></div>
      <div class="ok"><dt>Saved (est.)</dt><dd>{compactNumber(m.tokens_saved_estimate)}</dd></div>
    </dl>
    {#if efficiency}<p class="fsv-dim" data-testid="flow-token-efficiency">{efficiency}</p>{/if}
    {#if run.config.max_total_tokens}<p class="fsv-dim">Budget used: {Math.round(m.budget_utilization_pct ?? 0)}% of {compactNumber(run.config.max_total_tokens)}</p>{/if}
  </section>

  <section>
    <h4>Heavy builds &amp; tests</h4>
    <p class="fsv-dim" data-testid="flow-heavy-lock">
      {m.heavy_lock_holder ? `Held by ${m.heavy_lock_holder}` : 'Lock free'}{m.heavy_lock_queue_depth ? ` · ${m.heavy_lock_queue_depth} waiting` : ''} · {durationLabel(m.lock_wait_secs)} waited in total · {durationLabel(m.active_secs)} active
    </p>
  </section>

  <section data-testid="thread-flow-health">
    <h4>Machine</h4>
    {#if res}
      <div class="fsv-gauges">
        <div class="fsv-gauge"><span>Free disk</span><span aria-hidden="true"></span><strong class:warn={res.free_disk_gb != null && res.free_disk_gb < run.config.min_free_disk_gb}>{res.free_disk_gb != null ? `${Math.round(res.free_disk_gb)} GB` : '—'}</strong></div>
        {#each gauges as g (g.label)}
          <div class="fsv-gauge">
            <span>{g.label}</span>
            <meter min="0" max="100" high={g.high} optimum="0" value={g.value ?? 0} aria-label="{g.label} {g.text}"></meter>
            <strong>{g.text}</strong>
          </div>
        {/each}
      </div>
      {#if res.warning}<p class="fsv-warn">{res.warning}</p>{/if}
    {:else}
      <p class="fsv-dim">No sample yet.</p>
    {/if}
  </section>
</div>

<style>
  .fsv {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  h4 {
    margin: 0 0 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .fsv-dim {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .fsv-warn {
    margin: 6px 0 0;
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .fsv-scroll {
    overflow-x: auto;
  }
  .fsv-table {
    inline-size: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  .fsv-table th,
  .fsv-table td {
    padding: 4px 8px;
    border-block-end: 1px solid var(--border);
    text-align: start;
  }
  .fsv-table thead th {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-weight: 500;
  }
  .fsv-change {
    white-space: nowrap;
  }
  .fsv-stats {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(80px, 1fr));
    gap: 6px;
    margin: 0;
  }
  .fsv-stats div {
    padding: 6px 8px;
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .fsv-stats dt {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fsv-stats dd {
    margin: 0;
    font-size: var(--fs-l);
    font-variant-numeric: tabular-nums;
  }
  .fsv-stats .ok dd {
    color: var(--success);
  }
  .fsv-gauges {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .fsv-gauge {
    display: grid;
    grid-template-columns: 80px 1fr 60px;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .fsv-gauge span {
    color: var(--text-dim);
  }
  .fsv-gauge strong {
    font-weight: 500;
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  .fsv-gauge strong.warn {
    color: var(--warning);
  }
  .fsv-gauge meter {
    inline-size: 100%;
  }
</style>
