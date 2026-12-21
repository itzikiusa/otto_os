<script lang="ts">
  import { tunnelDial, compressionSamples } from './inspection';
  import { announce } from '../../lib/announce.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { formatBytes } from '../../lib/metric-format';
  import { HMS_TIME_FMT, INT_FMT } from '../../lib/dateFmt';
  import { pluralNoun } from '../../lib/plural';
  import { api } from '../../lib/api/client';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { pollWhileVisible } from '../../lib/poll';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { quietCadence } from '../../lib/pollBackoff';
  import type { ClusterMetrics, ClusterOverview, Id } from '../../lib/api/types';
  import { metricsUnreachable, rateText, totalText } from './brokerFigures';
  import { fetchClusterMetricsShared } from './overviewMetricsFeed';
  import { brokers, type ClusterView } from '../../lib/stores/brokers.svelte';

  interface Props {
    clusterId: Id;
    onselecttab?: (tab: ClusterView) => void;
  }
  let { clusterId, onselecttab }: Props = $props();
  const unreachable = $derived(metricsUnreachable(brokers.clusters.find((c) => c.id === clusterId)?.metrics_url));

  let overview = $state.raw<ClusterOverview | null>(null);
  let metrics = $state.raw<ClusterMetrics | null>(null);
  /** Last metrics poll failed (the figure reads "—", not "measuring…"). */
  let metricsError = $state<string | null>(null);
  let loading = $state(true);
  /** Failed overview load — inline with Retry (it used to toast and leave a blank pane). */
  let error = $state<string | null>(null);
  /** The first load has taken long enough to be worth explaining. */
  let slow = $state(false);
  /** Bumped by Retry to re-run the load effect. */
  let attempt = $state(0);
  /** Metrics cadence: 4 s while traffic moves, up to 10 s on an idle cluster. */
  const METRICS_MIN_MS = 4000;
  const METRICS_MAX_MS = 10_000;

  function fmtNum(n: number): string {
    return INT_FMT.format(n);
  }
  function fmtTime(ms: number): string {
    if (!Number.isFinite(ms)) return '';
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? '' : HMS_TIME_FMT.format(d);
  }
  const brokerMetricsByKey = $derived.by(() => {
    const map = new Map<string, NonNullable<typeof metrics>['brokers'][number]>();
    for (const m of metrics?.brokers ?? []) {
      if (!map.has(m.instance)) map.set(m.instance, m);
    }
    return map;
  });

  async function loadOverview(id: string, current: () => boolean) {
    try {
      const data = await api.get<ClusterOverview>(`/brokers/clusters/${encodeURIComponent(id)}/overview`);
      if (current()) overview = data;
    } catch (e) {
      if (current()) error = loadErrorText(e);
    } finally { if (current()) loading = false; }
  }
  async function loadMetrics(id: Id, signal: AbortSignal, current: () => boolean) {
    try {
      const sample = await fetchClusterMetricsShared(id, signal);
      if (!current()) return;
      metrics = sample;
      metricsError = null;
      return sample;
    } catch (e) {
      if (current()) metricsError = loadErrorText(e);
      throw e; // the poller backs off on failure
    }
  }
  $effect(() => {
    const id = clusterId;
    void attempt;
    loading = true;
    error = null;
    overview = null;
    metrics = null;
    metricsError = null;
    let alive = true;

    void loadOverview(id, () => alive && id === clusterId);

    // Chained (never overlapping), paused while hidden, aborted on leave: the
    // metrics sweep is a cluster-wide ListOffsets pass that can outlast a 4 s
    // interval over a tunnel — an interval stacked sweeps and pinned sockets.
    // An idle cluster (total unchanged for 3 samples) stretches the cadence
    // to 10 s — each sample is a watermark sweep plus a Prometheus scrape.
    const cadence = quietCadence({ min: METRICS_MIN_MS, max: METRICS_MAX_MS, quietAfter: 3 });
    let lastTotal: number | null = null;
    const poller = pollWhileVisible(
      async (signal) => {
        const sample = await loadMetrics(id, signal, () => alive && id === clusterId);
        if (!sample) return;
        cadence.sample(lastTotal !== sample.total_messages);
        lastTotal = sample.total_messages;
      },
      {
        get ms() {
          return cadence.ms;
        },
      },
    );
    const stopPauseSync = syncPollerWithPageActive(poller, isPageActive);
    // An unreachable broker can hang the first metadata call for a long time;
    // say so instead of an open-ended "Connecting…".
    slow = false;
    const slowTimer = setTimeout(() => { if (alive) slow = true; }, 8000);

    return () => {
      alive = false;
      stopPauseSync();
      poller.stop();
      clearTimeout(slowTimer);
    };
  });

  const sparkPoints = $derived(metrics?.throughput.slice(-60) ?? []);
  const peakRate = $derived(
    sparkPoints.reduce((m, p) => (p.messages_per_sec > m ? p.messages_per_sec : m), 1),
  );
  const currentRate = $derived(
    sparkPoints.length ? sparkPoints[sparkPoints.length - 1].messages_per_sec : null,
  );
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => { if (loading && !overview) announce('Connecting to the cluster…'); });
  $effect(() => { if (slow && loading && !overview) announce('Still waiting on the brokers. Check the bootstrap servers and your network, or try again.'); });
</script>

<div class="overview">
  {#if loading && !overview}
    <div class="connecting">
      <p class="muted">Connecting to the cluster…</p>
      {#if slow}
        <LoadState
          variant="compact"
          what="the cluster overview"
          errorTitle="Still waiting on the brokers"
          error="Check the bootstrap servers and your network."
          empty
          onretry={() => attempt++}
        />
      {/if}
      <Skeleton rows={2} height={64} />
    </div>
  {:else if error && !overview}
    <LoadState what="the cluster overview" {loading} {error} empty onretry={() => attempt++} />
  {:else if overview}
    <div class="overview-bar">
      <span class="muted small">Cluster summary</span>
      <button
        type="button"
        class="btn small"
        onclick={() => attempt++}
        disabled={loading}
        title="Refresh cluster overview and metrics"
      >
        <Icon name="refresh" size={12} /> Refresh
      </button>
    </div>

    <div class="cards">
      <div class="card">
        <span class="k">Brokers</span><span class="v">{overview.brokers.length}</span>
      </div>
      {#if onselecttab}
        <button type="button" class="card card-btn" onclick={() => onselecttab('topics')} title="Open Topics tab">
          <span class="k card-k-row"><span>Topics</span><Icon name="chevronRight" size={12} /></span>
          <span class="v">{overview.topic_count - overview.internal_topic_count}</span>
          <span class="sub">+{overview.internal_topic_count} internal</span>
        </button>
      {:else}
        <div class="card">
          <span class="k">Topics</span>
          <span class="v">{overview.topic_count - overview.internal_topic_count}</span>
          <span class="sub">+{overview.internal_topic_count} internal</span>
        </div>
      {/if}
      <div class="card">
        <span class="k">Partitions</span><span class="v">{fmtNum(overview.partition_count)}</span>
      </div>
      {#if onselecttab}
        <button type="button" class="card card-btn" onclick={() => onselecttab('groups')} title="Open Consumer groups tab">
          <span class="k card-k-row"><span>Consumer groups</span><Icon name="chevronRight" size={12} /></span>
          <span class="v">{overview.consumer_group_count}</span>
        </button>
      {:else}
        <div class="card">
          <span class="k">Consumer groups</span><span class="v">{overview.consumer_group_count}</span>
        </div>
      {/if}
      <div class="card">
        <span class="k">Throughput</span>
        <!-- The first sweep is only a baseline: "measuring…" until a rate exists, never a fake 0. -->
        <span class="v" title={metricsError ?? (metrics?.messages_per_sec == null ? 'Measuring — the rate needs two samples a few seconds apart' : '')}>
          {rateText(metrics?.messages_per_sec, metricsError != null)}{#if metrics?.messages_per_sec != null}<small>/s</small>{/if}
        </span>
        <span class="sub">{totalText(metrics?.total_messages)} total</span>
      </div>
      {#if overview.under_replicated_partitions != null}
        <div class="card" class:warn-card={overview.under_replicated_partitions > 0}>
          <span class="k">Under-replicated</span>
          <span class="v" class:warn-v={overview.under_replicated_partitions > 0}>
            {overview.under_replicated_partitions}
          </span>
          <span class="sub">{pluralNoun(overview.under_replicated_partitions, 'partition')}</span>
        </div>
      {/if}
      {#if overview.leadership_imbalance != null}
        <div class="card" class:warn-card={overview.leadership_imbalance > 0.2}>
          <span class="k">Leader skew</span>
          <span class="v" class:warn-v={overview.leadership_imbalance > 0.2}>
            {(overview.leadership_imbalance * 100).toFixed(0)}%
          </span>
          <span class="sub">CoV of leader counts</span>
        </div>
      {/if}
      {#if overview.cluster_id}
        {@const cid = overview.cluster_id}
        <div class="card wide">
          <span class="k">Cluster ID</span>
          <div class="cid-row">
            <span class="mono">{cid}</span>
            <button
              type="button"
              class="icon-btn"
              onclick={() => void copyWithToast(cid, 'cluster ID')}
              aria-label="Copy cluster ID"
              title="Copy cluster ID"
            >
              <Icon name="copy" size={12} />
            </button>
          </div>
        </div>
      {/if}
    </div>

    <section>
      <div class="sec-head">
        <h4>Throughput (messages/sec)</h4>
        {#if sparkPoints.length > 1}
          <span class="spark-scale mono">
            Peak {fmtNum(Math.round(peakRate))}/s · Now {currentRate !== null ? fmtNum(Math.round(currentRate)) : '—'}/s
          </span>
        {/if}
      </div>
      {#if sparkPoints.length > 1}
        <div class="spark-wrap">
          <div class="spark-axis mono" aria-hidden="true">
            <span>{fmtNum(Math.round(peakRate))}/s</span>
            <span>0</span>
          </div>
          <div class="spark">
            {#each sparkPoints as p (p.ts_ms)}
              <div
                class="bar"
                style="height: {Math.max(2, (p.messages_per_sec / peakRate) * 100)}%"
                title="{fmtNum(Math.round(p.messages_per_sec))}/s · {fmtTime(p.ts_ms)}"
              ></div>
            {/each}
          </div>
        </div>
      {:else}
        <p class="muted small">Sampling… the chart fills in as you watch.</p>
      {/if}
    </section>

    <section>
      <h4>Brokers</h4>
      {#each metrics?.brokers ?? [] as meter}
        {@const ratio = compressionSamples(meter.extra ?? [])}
        {#if ratio}
          <p class="muted small">{meter.instance} · Producer batch compression {ratio} (compressed / original bytes, exporter average)</p>
        {/if}
      {/each}
      <div class="brokers">
        {#each overview.brokers as b (b.id)}
          {@const bm = brokerMetricsByKey.get(String(b.id)) ?? brokerMetricsByKey.get(b.host) ?? (metrics?.brokers.length === 1 && overview.brokers.length === 1 ? metrics.brokers[0] : undefined)}
          <div class="broker">
            <div class="broker-head">
              <span class="mono">#{b.id}</span>
              <span class="host">{b.host}:{b.port}</span>
              <span class="leaders">{b.partition_leaders} leaders</span>
            </div>
            {#if b.tunnel_dial}
              <span class="small" class:dial-failed={!['connected', 'unobserved'].includes(b.tunnel_dial)}>{tunnelDial(b.tunnel_dial)}</span>
            {/if}
            {#if metrics?.prometheus_available && bm}
              <div class="metric">
                <span class="ml">CPU</span>
                <div class="track">
                  <div
                    class="fill cpu"
                    style="width: {Math.min(100, bm.cpu_percent ?? 0)}%"
                  ></div>
                </div>
                <span class="mv">{bm.cpu_percent !== null ? `${bm.cpu_percent.toFixed(0)}%` : '—'}</span>
              </div>
              <div class="metric">
                <span class="ml">RAM</span>
                <div class="track">
                  <div
                    class="fill ram"
                    style="width: {bm.memory_total_bytes && bm.memory_used_bytes
                      ? Math.min(100, (bm.memory_used_bytes / bm.memory_total_bytes) * 100)
                      : 0}%"
                  ></div>
                </div>
                <span class="mv">
                  {formatBytes(bm.memory_used_bytes)}{bm.memory_total_bytes
                    ? ` / ${formatBytes(bm.memory_total_bytes)}`
                    : ''}
                </span>
              </div>
            {/if}
          </div>
        {/each}
      </div>
      {#if metrics && !metrics.prometheus_available && unreachable}
        <p class="muted small">{unreachable}</p>
      {:else if metrics && !metrics.prometheus_available}
        <p class="muted small">
          Set a Prometheus <em>Metrics URL</em> on the cluster (e.g. Redpanda <code
            >:9644/public_metrics</code
          > or a Kafka JMX exporter) to see per-broker CPU / RAM.
        </p>
      {/if}
    </section>
  {/if}
</div>

<style>
  .dial-failed { color: var(--danger); }
  .connecting {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .connecting p {
    margin: 0;
  }
  .overview {
    padding: 16px;
    display: flex;
    flex-direction: column;
    gap: 18px;
    overflow: auto;
  }
  .overview-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    gap: 10px;
  }
  .card {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    background: var(--surface);
    text-align: start;
    color: var(--text);
  }
  .card-btn {
    cursor: pointer;
    font: inherit;
    transition: border-color var(--dur-fast) var(--ease-out), background var(--dur-fast) var(--ease-out);
  }
  .card-btn:hover {
    border-color: var(--accent-line);
    background: var(--hover);
  }
  .card-k-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 4px;
  }
  .card.wide {
    grid-column: 1 / -1;
  }
  .cid-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .card.warn-card {
    border-color: color-mix(in srgb, var(--warning) 50%, transparent);
  }
  .card .k {
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .card .v {
    font-size: var(--fs-2xl);
    font-weight: 600;
  }
  .card .v.warn-v {
    color: var(--warning);
  }
  .card .v small {
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-weight: 400;
  }
  .card .sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 8px;
    flex-wrap: wrap;
  }
  h4 {
    margin: 0 0 8px;
    font-size: var(--fs-m);
  }
  .sec-head h4 {
    margin: 0;
  }
  .spark-scale {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .spark-wrap {
    display: flex;
    align-items: stretch;
    gap: 6px;
  }
  .spark-axis {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: end;
    padding: 4px 0;
    flex: none;
  }
  .spark {
    flex: 1;
    display: flex;
    align-items: flex-end;
    gap: 2px;
    height: 90px;
    padding: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .spark .bar {
    flex: 1;
    min-width: 2px;
    background: var(--accent);
    border-radius: 1px;
    opacity: 0.85;
  }
  .brokers {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(280px, 1fr));
    gap: 10px;
  }
  .broker {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    background: var(--surface);
  }
  .broker-head {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .broker-head .host {
    font-size: var(--fs-m);
  }
  .broker-head .leaders {
    margin-inline-start: auto;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .metric {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .metric .ml {
    width: 30px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .metric .track {
    flex: 1;
    height: 7px;
    border-radius: var(--radius-s);
    background: color-mix(in srgb, var(--text-dim) 16%, transparent);
    overflow: hidden;
  }
  .metric .fill {
    height: 100%;
  }
  .metric .fill.cpu {
    background: var(--success);
  }
  .metric .fill.ram {
    background: var(--accent);
  }
  .metric .mv {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    min-width: 80px;
    text-align: end;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .muted {
    color: var(--text-dim);
  }
  .muted.small,
  .small {
    font-size: var(--fs-s);
  }
  code {
    font-family: var(--font-mono);
  }
</style>
