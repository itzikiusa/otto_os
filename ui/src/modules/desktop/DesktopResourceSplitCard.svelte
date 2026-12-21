<script lang="ts">
  // Resource attribution, reconnects, memory growth, upgrade latency & storage
  // split card (OT-38.21..24, OT-38.28), split from DesktopReliabilityPanel.
  import Badge from '../../lib/components/Badge.svelte';
  import { plural } from '../../lib/plural';
  import type {
    CpuWorkloadSplit,
    SessionReconnectSummary,
    StorageTimingSplit,
    UpgradeLatencyComparison,
    ViewMemoryGrowth,
  } from './diagnostics';

  interface Props {
    cpuSplit: CpuWorkloadSplit | null;
    reconnectSummary: SessionReconnectSummary | null;
    storageSplit: StorageTimingSplit | null;
    upgradeLatency: UpgradeLatencyComparison | null;
    viewMemory: ViewMemoryGrowth[];
  }

  let { cpuSplit, reconnectSummary, storageSplit, upgradeLatency, viewMemory }: Props = $props();
</script>

<article class="dr-card">
  <header class="dr-head">
    <h3 class="dr-title">CPU, Memory &amp; Storage Split</h3>
  </header>
  <dl class="dr-kv">
    {#if cpuSplit}
      <div class="dr-kv-row">
        <dt>Daemon CPU vs Child Agents</dt>
        <dd class="dr-mono">
          ottod {cpuSplit.daemon_cpu_percent.toFixed(1)}% · agents {cpuSplit.child_agent_cpu_percent.toFixed(1)}%
        </dd>
      </div>
    {/if}
    {#if reconnectSummary}
      <div class="dr-kv-row">
        <dt>Restored session reconnects</dt>
        <dd class="dr-mono">
          {plural(reconnectSummary.session_count, 'session')} · {reconnectSummary.total_reconnect_ms} ms total (p95 {Math.round(reconnectSummary.p95_ms)} ms)
        </dd>
      </div>
    {/if}
    {#if storageSplit}
      <div class="dr-kv-row">
        <dt>State write wait vs query exec</dt>
        <dd class="dr-mono">
          write wait {storageSplit.write_wait_p95_ms.toFixed(1)} ms p95 · query {storageSplit.query_exec_p95_ms.toFixed(1)} ms p95
        </dd>
      </div>
    {/if}
    {#if upgradeLatency}
      <div class="dr-kv-row">
        <dt>Upgrade latency ({upgradeLatency.before_version} → {upgradeLatency.after_version})</dt>
        <dd>
          <Badge
            tone={upgradeLatency.verdict === 'regressed' ? 'bad' : upgradeLatency.verdict === 'improved' ? 'ok' : 'neutral'}
            label={upgradeLatency.verdict}
          />
        </dd>
      </div>
    {:else}
      <div class="dr-kv-row">
        <dt>Upgrade latency</dt>
        <dd class="dr-muted">No prior build baseline recorded yet</dd>
      </div>
    {/if}
  </dl>

  {#if viewMemory.length > 0}
    <ul class="dr-list">
      {#each viewMemory as v (v.view_id)}
        <li class="dr-list-row">
          <span>{v.view_id} ({v.route})</span>
          <span class="dr-mono">
            {v.baseline_mb.toFixed(0)} → {v.current_mb.toFixed(0)} MB ({v.delta_mb >= 0 ? '+' : ''}{v.delta_mb.toFixed(1)} MB)
          </span>
        </li>
      {/each}
    </ul>
  {/if}
</article>

<style>
  .dr-card {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding-block: 12px;
    padding-inline: 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .dr-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .dr-title {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .dr-kv {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .dr-kv-row {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .dr-kv-row dt {
    color: var(--text-dim);
  }
  .dr-kv-row dd {
    margin: 0;
    text-align: end;
  }
  .dr-list {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .dr-list-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .dr-muted {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .dr-mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
</style>
