<script lang="ts">
  // System load (root): host and daemon CPU and memory plus active sessions.
  // Mounted only while expanded in Usage details or Diagnostics.
  // It fetches the last 180 minutes once and follows the
  // `usage_metrics_tick` event (throttled) — never on page open.
  import { untrack } from 'svelte';
  import { formatBytes, formatCount, formatMetric } from '../../lib/metric-format';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { pluralNoun } from '../../lib/plural';
  import { usage } from '../../lib/api/usage.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';

  let { intervalSecs }: { intervalSecs: number } = $props();
  const isPageActive = usePageActive();

  $effect(() => {
    if (!isPageActive()) return;
    return untrack(() => {
      const unwatch = usage.watchMetrics();
      if (usage.metrics.length === 0) void usage.loadMetrics();
      return unwatch;
    });
  });

  const latest = $derived(usage.metrics.at(-1) ?? null);
  // sysinfo falls back to zeroes when it cannot sample the host.
  const hostSamples = $derived(usage.metrics.filter((sample) => sample.mem_total_mb > 0));
  const SPARK_W = 300;
  const SPARK_H = 48;
  // Downsample dense 3-hour histories (~2,160 samples at 5 s) to viewport
  // resolution (<= 300 points) using bucket max so spikes stay visible while
  // cutting SVG path strings & layout work by ~7x.
  function sparkPath(points: typeof usage.metrics, pick: (p: (typeof usage.metrics)[number]) => number, max: number): string {
    const n = points.length;
    if (n === 0) return '';
    const m = Math.max(max, 1);
    if (n <= SPARK_W) {
      const step = n > 1 ? SPARK_W / (n - 1) : 0;
      const cmds = new Array<string>(n);
      for (let i = 0; i < n; i++) {
        cmds[i] = `${i === 0 ? 'M' : 'L'}${(i * step).toFixed(1)},${(SPARK_H - (pick(points[i]) / m) * SPARK_H).toFixed(1)}`;
      }
      return cmds.join(' ');
    }
    const buckets = SPARK_W;
    const step = SPARK_W / (buckets - 1);
    const cmds = new Array<string>(buckets);
    for (let b = 0; b < buckets; b++) {
      const start = Math.floor((b * n) / buckets);
      const end = Math.max(start + 1, Math.floor(((b + 1) * n) / buckets));
      let peak = pick(points[start]);
      for (let j = start + 1; j < end && j < n; j++) {
        const v = pick(points[j]);
        if (v > peak) peak = v;
      }
      cmds[b] = `${b === 0 ? 'M' : 'L'}${(b * step).toFixed(1)},${(SPARK_H - (peak / m) * SPARK_H).toFixed(1)}`;
    }
    return cmds.join(' ');
  }
  const cpuPath = $derived(sparkPath(hostSamples, (p) => p.cpu_pct, 100));
  const memPath = $derived(sparkPath(hostSamples, (p) => p.mem_pct, 100));
</script>

<div class="sys" data-testid="usage-system-load">
  <LoadState what="system load" variant="compact" empty={!latest} loading={usage.metricsFetching}
    error={usage.metricsError} onretry={() => void usage.loadMetrics()}>
    {#snippet emptyView()}<p class="dc-note">Collecting samples… one every {intervalSecs} s.</p>{/snippet}
    {#if latest}
      <p class="dc-note now">
        {#if latest.mem_total_mb > 0}
          System · {formatMetric(latest.cpu_pct, 'percent')} CPU · {formatBytes(latest.mem_used_mb * 1048576)} of {formatBytes(latest.mem_total_mb * 1048576)} RAM
        {:else}System metrics unavailable{/if}
      </p>
      <p class="dc-note now">
        {#if latest.process_rss_mb > 0}
          Otto daemon · {formatMetric(latest.process_cpu_pct, 'percent')} CPU · {formatBytes(latest.process_rss_mb * 1048576)} RAM
        {:else}Otto daemon metrics unavailable{/if}
      </p>
      <p class="dc-note">
        {formatCount(latest.active_sessions)} active {pluralNoun(latest.active_sessions, 'session', 'sessions')} · Host time <time datetime={latest.ts}>{latest.ts.slice(0, 19).replace('T', ' ')}</time>
      </p>
    {/if}
    {#if hostSamples.length > 1}
      <div class="metrics">
        <div class="metric">
          <span class="metric-label">CPU %</span>
          <svg viewBox="0 0 {SPARK_W} {SPARK_H}" preserveAspectRatio="none" class="spark" role="img" aria-label="CPU over the last {hostSamples.length} samples"><path d={cpuPath} /></svg>
        </div>
        <div class="metric">
          <span class="metric-label">Memory %</span>
          <svg viewBox="0 0 {SPARK_W} {SPARK_H}" preserveAspectRatio="none" class="spark" role="img" aria-label="Memory over the last {hostSamples.length} samples"><path d={memPath} /></svg>
        </div>
      </div>
      <p class="dc-note">System · {formatCount(hostSamples.length)} samples in the last 3 hours</p>
    {/if}
  </LoadState>
</div>

<style>
  .sys {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .now {
    font-variant-numeric: tabular-nums;
  }
  .dc-note {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .metrics {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--sp-4);
    padding-inline: var(--sp-6);
  }
  .metric {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .metric-label {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .spark {
    inline-size: 100%;
    block-size: 40px;
  }
  /* Both series are labelled; colour isn't carrying meaning here. */
  .spark path {
    fill: none;
    stroke: var(--info);
    stroke-width: 1.5;
    vector-effect: non-scaling-stroke;
  }
</style>
