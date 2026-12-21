<script lang="ts">
  // MCP diagnostics panel:
  // - Tail latency & request volume alongside average duration (OT-24.29)
  // - Discovery costs alongside direct invocation costs (OT-24.24)
  // - Call latency split: approval wait vs queue wait vs execution (OT-24.08)
  // - Authorization failures summarized by policy rule (OT-24.15)
  import Badge from '../../lib/components/Badge.svelte';
  import { formatBytes } from '../../lib/metric-format';
  import { mcpCpExtraApi } from './cp-api';
  import {
    latencySplitShares,
    type AuthzFailureSummary,
    type CallLatencyBreakdown,
    type DiscoveryVsInvocationCostSummary,
    type ToolTailLatencyRow,
  } from './diagnostics';

  interface Props {
    refreshKey?: number;
  }
  let { refreshKey = 0 }: Props = $props();

  let tailRows = $state.raw<ToolTailLatencyRow[]>([]);
  let costSummary = $state.raw<DiscoveryVsInvocationCostSummary | null>(null);
  let latencyRows = $state.raw<CallLatencyBreakdown[]>([]);
  let authzSummary = $state.raw<AuthzFailureSummary | null>(null);

  async function load(): Promise<void> {
    try {
      const [tail, costs, lat, authz] = await Promise.all([
        mcpCpExtraApi.tailLatency().catch(() => null),
        mcpCpExtraApi.discoveryVsInvokeCosts().catch(() => null),
        mcpCpExtraApi.latencyBreakdown().catch(() => null),
        mcpCpExtraApi.authzFailures().catch(() => null),
      ]);
      if (tail) tailRows = tail.rows;
      if (costs) costSummary = costs;
      if (lat) latencyRows = lat.rows.slice(0, 12);
      if (authz) authzSummary = authz;
    } catch {
      // Diagnostics are additive and non-blocking.
    }
  }

  $effect(() => {
    void refreshKey;
    void load();
  });
</script>

<section class="diag-wrap" data-testid="mcp-diagnostics-panel">
  {#if costSummary && (costSummary.total_discovery_calls > 0 || costSummary.total_invocation_calls > 0 || costSummary.total_refused_calls > 0)}
    <div class="diag-card" data-testid="mcp-discovery-costs">
      <div class="diag-head">
        <h4 class="diag-title">Discovery vs direct invocation cost</h4>
        <Badge tone="info" label={`Discovery share ${costSummary.discovery_share_pct}%`} />
      </div>
      <div class="diag-kpis">
        <div class="diag-kpi">
          <span class="diag-k">Discovery calls</span>
          <strong class="diag-v">{costSummary.total_discovery_calls}</strong>
          <span class="diag-sub">{formatBytes(costSummary.total_discovery_bytes)} · ~{costSummary.total_discovery_est_tokens} tok</span>
        </div>
        <div class="diag-kpi">
          <span class="diag-k">Direct invocations</span>
          <strong class="diag-v">{costSummary.total_invocation_calls}</strong>
          <span class="diag-sub">{formatBytes(costSummary.total_invocation_bytes)} · ~{costSummary.total_invocation_est_tokens} tok</span>
        </div>
        <div class="diag-kpi">
          <span class="diag-k">Refused (0 exec bytes)</span>
          <strong class="diag-v">{costSummary.total_refused_calls}</strong>
          <span class="diag-sub">No downstream payload</span>
        </div>
      </div>
    </div>
  {/if}

  {#if tailRows.length > 0}
    <div class="diag-card" data-testid="mcp-tail-latency">
      <div class="diag-head">
        <h4 class="diag-title">Tail latency &amp; request volume</h4>
        <span class="diag-sub">Refused calls counted in volume, excluded from execution percentiles</span>
      </div>
      <div class="diag-table">
        <div class="diag-thead">
          <span>Tool</span>
          <span>Server</span>
          <span class="num">Vol</span>
          <span class="num">Refused</span>
          <span class="num">Avg</span>
          <span class="num">P50</span>
          <span class="num">P95</span>
          <span class="num">P99</span>
          <span class="num">Max</span>
        </div>
        {#each tailRows.slice(0, 15) as r (`${r.server_id ?? ''}:${r.tool}`)}
          {@const serverLabel = r.server_name ?? r.server_id ?? '—'}
          <div class="diag-trow">
            <code class="diag-tool" title={r.tool}>{r.tool}</code>
            <span class="diag-server" title={serverLabel}>{serverLabel}</span>
            <span class="num">{r.request_volume}</span>
            <span class="num">{r.refused_count}</span>
            <span class="num">{r.executed_count > 0 ? `${Math.round(r.avg_latency_ms)}ms` : '—'}</span>
            <span class="num">{r.executed_count > 0 ? `${r.p50_latency_ms}ms` : '—'}</span>
            <span class="num">{r.executed_count > 0 ? `${r.p95_latency_ms}ms` : '—'}</span>
            <span class="num">{r.executed_count > 0 ? `${r.p99_latency_ms}ms` : '—'}</span>
            <span class="num">{r.executed_count > 0 ? `${r.max_latency_ms}ms` : '—'}</span>
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if latencyRows.length > 0}
    <div class="diag-card" data-testid="mcp-latency-split">
      <div class="diag-head">
        <h4 class="diag-title">Recent call latency split (Approval · Queue · Execution)</h4>
      </div>
      <ul class="diag-list">
        {#each latencyRows as row (row.call_id)}
          {@const shares = latencySplitShares(row)}
          <li class="diag-lrow">
            <div class="diag-lmeta">
              <code>{row.tool}</code>
              {#if row.server_name}
                <span class="diag-server">{row.server_name}</span>
              {/if}
              <Badge tone={row.executed ? 'ok' : 'warn'} label={row.decision} />
              <span class="diag-sub">
                Approval {row.approval_wait_ms}ms · Queue {row.queue_wait_ms}ms · Exec {row.execution_ms}ms (Total {row.total_ms}ms)
              </span>
            </div>
            <div class="diag-bar" aria-hidden="true">
              {#if shares.approvalPct > 0}
                <span class="seg-approval" style:inline-size="{shares.approvalPct}%"></span>
              {/if}
              {#if shares.queuePct > 0}
                <span class="seg-queue" style:inline-size="{shares.queuePct}%"></span>
              {/if}
              {#if shares.executionPct > 0}
                <span class="seg-exec" style:inline-size="{shares.executionPct}%"></span>
              {/if}
            </div>
          </li>
        {/each}
      </ul>
    </div>
  {/if}

  {#if authzSummary && authzSummary.buckets.length > 0}
    <div class="diag-card" data-testid="mcp-authz-failures">
      <div class="diag-head">
        <h4 class="diag-title">Authorization failures by policy rule</h4>
        <Badge tone="bad" label={`${authzSummary.total_denied} refused · ${authzSummary.total_executed_on_denial} executed`} />
      </div>
      <ul class="diag-list">
        {#each authzSummary.buckets as b (b.rule_key)}
          <li class="diag-arow">
            <Badge tone="bad" label={`${b.failure_count}×`} />
            <strong>{b.rule_name}</strong>
            <span class="diag-sub">{b.affected_tools.join(', ')}</span>
          </li>
        {/each}
      </ul>
    </div>
  {/if}
</section>

<style>
  .diag-wrap {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding: var(--sp-3);
  }
  .diag-card {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .diag-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .diag-title {
    margin: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .diag-kpis {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
    gap: var(--sp-2);
  }
  .diag-kpi {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: var(--sp-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
  }
  .diag-k {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .diag-v {
    font-size: var(--fs-l);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    color: var(--text);
  }
  .diag-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .diag-table {
    overflow-x: auto;
  }
  .diag-thead,
  .diag-trow {
    display: grid;
    grid-template-columns: minmax(130px, 1.3fr) minmax(96px, 1fr) repeat(7, minmax(52px, 0.65fr));
    gap: var(--sp-2);
    align-items: center;
    padding-block: 4px;
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .diag-server {
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .diag-thead {
    border-block-end: 1px solid var(--border);
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: .06em;
  }
  .diag-trow {
    border-block-end: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
  }
  .diag-tool,
  code {
    font-family: var(--font-mono);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .num {
    text-align: end;
  }
  .diag-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .diag-lrow {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
  }
  .diag-lmeta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .diag-bar {
    display: flex;
    block-size: 6px;
    inline-size: 100%;
    border-radius: var(--radius-s);
    overflow: hidden;
    background: var(--bg);
  }
  .seg-approval {
    background: var(--warning);
    block-size: 100%;
  }
  .seg-queue {
    background: var(--info);
    block-size: 100%;
  }
  .seg-exec {
    background: var(--success);
    block-size: 100%;
  }
  .diag-arow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
  }
  .diag-arow strong {
    font-weight: 600;
  }
</style>
