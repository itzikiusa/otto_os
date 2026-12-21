<script lang="ts">
  // "Where it went › Work item" (B1): "why did this cost so much?" Groups
  // usage_events by a chosen work-graph dimension (repo/branch/PR/…) and shows
  // cost + tokens per group. Loads only while this view is open; the page's
  // one Export saves the rows shown (handed out through `onrows`).
  import { untrack } from 'svelte';
  import UsageEvidence from './UsageEvidence.svelte';
  import { displayPrice } from './pricing';
  import { groupTotals } from './reconciliation';
  import { api } from '../../lib/api/client';
  import { usageUi } from './usageUiState.svelte';
  import { usage } from '../../lib/api/usage.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { copyAsJson } from '../../lib/components/exporters';
  import { scrollFocus } from './scrollFocus';
  import type { AttributionQuery, AttributionRow, AttributionDim } from './types';
  import { DIM_LABELS } from './types';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { INT_FMT } from '../../lib/dateFmt';
  import { TableWindow } from '../../lib/tableWindow.svelte';

  // The current look-back window; `onrows` hands the rows and dimension shown
  // to the page so its Export saves exactly what is on screen.
  let { days = 30, onrows }: { days?: number; onrows?: (rows: AttributionRow[], dim: AttributionDim) => void } = $props();
  const rawRetentionDays = $derived(usage.status?.retention_days ?? null);
  const partialRetention = $derived(rawRetentionDays !== null && rawRetentionDays > 0 && days > rawRetentionDays);
  let selectedDim: AttributionDim = $state('origin');
  let rows: AttributionRow[] = $state.raw([]);
  let wrapEl = $state<HTMLDivElement | null>(null);
  const tw = new TableWindow(80, 15);


  const DIMS: AttributionDim[] = [
    'origin',
    'repo',
    'branch',
    'pr',
    'story',
    'swarm_task',
    'workflow',
    'channel',
    'review',
  ];

  let expanded = $state<string | null>(null);
  let showCoverage = $state(false);
  const scope = $derived({ by: selectedDim, days, otto_only: usage.summaryOttoOnly });

  let loading = $state(false);
  /** Last load failure — shown inline with Retry (an empty table would read
   *  as "nothing attributed", which is not what happened). */
  let error = $state('');
  // Suppress the previous CSV while the table is refreshing.
  $effect(() => onrows?.(loading || error ? [] : rows, selectedDim));
  let copiedRow: string | null = $state(null);

  // Request token: switching dimension/window while a query is in flight must
  // not let the older (often slower) response land under the new labels.
  let seq = 0;

  // The dimension/window the current `rows` belong to: a new grouping clears
  // them so the old dimension's keys never sit under the new column label.
  let rowsKey = $state('');

  async function load(): Promise<void> {
    const mine = ++seq;
    const query: AttributionQuery = { by: selectedDim, days, otto_only: usage.summaryOttoOnly };
    const key = `${query.by}:${query.days}:${query.otto_only}`;
    if (key !== untrack(() => rowsKey)) {
      rows = [];
      rowsKey = key;
      expanded = null;
    }
    loading = true;
    try {
      const next = await api.get<AttributionRow[]>(
        `/usage/attribution?by=${query.by}&days=${query.days}&otto_only=${query.otto_only}`,
        undefined, { noDedupe: true },
      );
      if (mine === seq) {
        rows = next;
        error = '';
      }
    } catch (e) {
      if (mine !== seq) return;
      error = loadErrorText(e);
      rows = [];
    } finally {
      if (mine === seq) loading = false;
    }
  }

  // Re-read on every accepted summary, even at the same range and scope.
  $effect(() => {
    void load();
    // eslint-disable-next-line @typescript-eslint/no-unused-expressions
    usage.summaryRevision;
  });

  const totals = $derived(groupTotals(rows));
  const priceBases = $derived([...new Set(rows.flatMap(r => r.price_bases ?? ['unknown']))]);
  const totalCost = $derived(totals.cost);
  const totalTokens = $derived(totals.tokens);

  const estimate = $derived(usageUi.chartMetric === 'cost');
  const sorted = $derived(estimate ? rows : [...rows].sort((a,b) => b.tokens - a.tokens));
  const win = $derived(tw.range(sorted.length));
  $effect(() => {
    void win;
    tw.measure(wrapEl);
  });
  function pct(row: AttributionRow): number {
    const total = estimate ? totalCost : totalTokens;
    return total > 0 ? ((estimate ? row.cost_usd : row.tokens) / total) * 100 : 0;
  }

  let copyTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => () => {
    if (copyTimer) {
      clearTimeout(copyTimer);
      copyTimer = null;
    }
  });

  async function copyRow(r: AttributionRow): Promise<void> {
    // A blocked clipboard must not flash the "copied" tick — swallow it here
    // and leave the row unmarked so the failure is visible, not silent.
    try {
      await copyAsJson(r);
    } catch {
      toasts.error("Couldn’t copy the row", 'Clipboard access was blocked. Select the row’s text and copy it manually.');
      return;
    }
    copiedRow = r.key;
    if (copyTimer) clearTimeout(copyTimer);
    copyTimer = setTimeout(() => {
      copiedRow = null;
      copyTimer = null;
    }, 1500);
  }
</script>

<section class="attribution-panel" aria-label="Usage by work item">
  <div class="attr-header">
    <div class="attr-controls">
      <label class="dim-label" for="attr-dim-select">Group by</label>
      <select id="attr-dim-select" class="input dim-select" bind:value={selectedDim}>
        {#each DIMS as dim}
          <option value={dim}>{DIM_LABELS[dim]}</option>
        {/each}
      </select>
    </div>
    <button class="btn" aria-expanded={showCoverage} onclick={() => showCoverage = !showCoverage}>Check closed sessions and imports</button>
  </div>
  {#if showCoverage}
    {#key rowsKey}<UsageEvidence query={scope} group={null} {estimate} />{/key}
  {/if}

  {#if partialRetention}
    <p class="retention-note" data-testid="attribution-partial-retention">
      Work-item totals use raw events, which are retained for the last {rawRetentionDays} days. Earlier dates in this {days}-day window are not included.
    </p>
  {/if}

  <LoadState
    what="cost attribution"
    {loading}
    {error}
    empty={rows.length === 0}
    rows={3}
    onretry={() => void load()}
  >
    {#snippet emptyView()}
      <EmptyState
        icon="chart"
        title="No retained records in the last {partialRetention ? rawRetentionDays : days} days"
        body="Check closed sessions for missing counts. Any unassigned usage appears here once recorded."
      />
    {/snippet}
    <p class="retention-note">{INT_FMT.format(totals.assigned)} assigned + {INT_FMT.format(totals.unassigned)} unassigned = {INT_FMT.format(totalTokens)} measured tokens</p>
    {#if expanded !== null}
      {#key expanded}<UsageEvidence query={scope} group={expanded} {estimate} />{/key}
    {/if}
    <div class="attr-table-wrap" bind:this={wrapEl} bind:clientHeight={tw.viewH} onscroll={tw.onscroll} use:scrollFocus role="region" aria-label="Usage by {DIM_LABELS[selectedDim].toLowerCase()} table">
      <table class="attr-table" aria-label="Usage by {DIM_LABELS[selectedDim].toLowerCase()}">
        <thead>
          <tr>
            <th scope="col" class="col-key">{DIM_LABELS[selectedDim]}</th>
            <th scope="col" class="col-bar"><span class="sr-only">Share of usage</span></th>
            {#if estimate}<th scope="col" class="col-cost">Cost</th>{/if}
            <th scope="col" class="col-pct">Share</th>
            <th scope="col" class="col-tokens">Tokens</th>
            <th scope="col" class="col-sessions">Sessions</th>
            <th scope="col" class="col-copy"><span class="sr-only">Actions</span></th>
          </tr>
        </thead>
        <tbody>
          {#if win.top}<tr class="tw-spacer" aria-hidden="true"><td colspan={estimate ? 7 : 6} style:height="{win.top}px"></td></tr>{/if}
          {#each sorted.slice(win.start, win.end) as r (r.key)}
            {@const share = pct(r).toFixed(1)}
            <tr class="attr-row">
              <td class="col-key"><button class="btn ghost attr-key" title="Show records for {r.key || 'Unassigned'}" aria-expanded={expanded === r.key} onclick={() => expanded = expanded === r.key ? null : r.key}>{r.key || 'Unassigned'}</button></td>
              <td class="col-bar">
                <div class="bar-track">
                  <div class="bar-fill" style="width: {share}%"></div>
                </div>
              </td>
              {#if estimate}<td class="col-cost">{displayPrice(r.cost_usd, r.price_bases, formatUsd)}<div class="basis">{r.price_bases?.join(' + ') || 'unknown'}</div></td>{/if}
              <td class="col-pct dim-pct">{share}%</td>
              <td class="col-tokens" title="{INT_FMT.format(r.tokens)} tokens">{formatCount(r.tokens)}</td>
              <td class="col-sessions">{r.sessions}</td>
              <td class="col-copy">
                <button
                  class="icon-btn"
                  onclick={() => copyRow(r)}
                  title={copiedRow === r.key ? 'Copied' : 'Copy row as JSON'}
                  aria-label={copiedRow === r.key ? 'Copied' : 'Copy row as JSON'}
                >
                  <Icon name={copiedRow === r.key ? 'check' : 'copy'} size={14} />
                </button>
              </td>
            </tr>
          {/each}
          {#if win.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan={estimate ? 7 : 6} style:height="{win.bottom}px"></td></tr>{/if}
        </tbody>
        <tfoot>
          <tr class="attr-total">
            <td class="col-key">Total</td>
            <td class="col-bar"></td>
            {#if estimate}<td class="col-cost">{displayPrice(totalCost, priceBases, formatUsd)}<div class="basis">{priceBases.join(' + ')}</div></td>{/if}
            <td class="col-pct">{(estimate ? totalCost : totalTokens) > 0 ? '100%' : '—'}</td>
            <td class="col-tokens">{formatCount(totalTokens)}</td>
            <td class="col-sessions"></td>
            <td class="col-copy"></td>
          </tr>
        </tfoot>
      </table>
    </div>
  </LoadState>
</section>

<style>
  .attribution-panel {
    min-width: 0;
  }
  .tw-spacer td { padding: 0; border: 0; }

  .attr-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px 12px;
    flex-wrap: wrap;
    margin-bottom: 12px;
  }
  .attr-controls {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .dim-label {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .dim-select {
    width: auto;
  }

  .attr-table-wrap {
    overflow-x: auto;
    border-radius: var(--radius-s);
  }
  .attr-table-wrap:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  .retention-note {
    margin: 0 0 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .attr-table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  .attr-table thead th {
    text-align: start;
    font-weight: 600;
    color: var(--text-dim);
    padding: 4px 8px 6px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  .attr-table thead th.col-cost,
  .attr-table thead th.col-pct,
  .attr-table thead th.col-tokens,
  .attr-table thead th.col-sessions {
    text-align: end;
  }
  .attr-row td {
    padding: 4px 8px;
    border-bottom: 1px solid var(--separator);
    color: var(--text);
    vertical-align: middle;
  }
  .attr-row:hover td {
    background: var(--hover);
  }
  .attr-row:last-child td {
    border-bottom: none;
  }
  .attr-total td {
    padding: 6px 8px;
    border-top: 1px solid var(--border);
    font-weight: 600;
    color: var(--text-dim);
  }

  .col-key {
    max-width: 260px;
  }
  .attr-key {
    display: block;
    max-inline-size: 100%;
    color: var(--accent-text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  .col-bar {
    width: 120px;
  }
  .bar-track {
    height: 6px;
    background: var(--surface-2);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .bar-fill {
    height: 100%;
    background: var(--accent-solid);
    border-radius: var(--radius-s);
  }
  .col-cost,
  .col-pct,
  .col-tokens,
  .col-sessions {
    text-align: end;
    white-space: nowrap;
  }
  .basis { color: var(--text-dim); font-size: var(--fs-s); }
  .dim-pct {
    color: var(--text-dim);
  }
  .col-copy {
    width: 32px;
    text-align: center;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
</style>
