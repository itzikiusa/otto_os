<script lang="ts">
  // System load (root): host CPU and memory, the daemon's own memory and the
  // active sessions. Mounted only while the details card's "System load" is
  // open: it fetches the last 180 minutes once and follows the
  // `usage_metrics_tick` event (throttled) — never on page open.
  import { onMount } from 'svelte';
  import { formatCount } from '../../lib/metric-format';
  import { pluralNoun } from '../../lib/plural';
  import { usage } from '../../lib/api/usage.svelte';

  let { intervalSecs }: { intervalSecs: number } = $props();

  onMount(() => {
    const unwatch = usage.watchMetrics();
    void usage.loadMetrics();
    return unwatch;
  });

  const latest = $derived(usage.metrics.at(-1) ?? null);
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
  const cpuPath = $derived(sparkPath(usage.metrics, (p) => p.cpu_pct, 100));
  const memPath = $derived(sparkPath(usage.metrics, (p) => p.mem_pct, 100));
</script>

<div class="sys" data-testid="usage-system-load">
  {#if latest}
    <p class="dc-note now">
      CPU {latest.cpu_pct.toFixed(0)} % · memory {latest.mem_pct.toFixed(0)} % ({formatCount(Math.round(latest.mem_used_mb))} of {formatCount(Math.round(latest.mem_total_mb))} MB) ·
      Otto daemon {latest.process_rss_mb.toFixed(0)} MB · {formatCount(latest.active_sessions)} active {pluralNoun(latest.active_sessions, 'session', 'sessions')}
    </p>
  {/if}
  {#if usage.metrics.length > 1}
    <div class="metrics">
      <div class="metric">
        <span class="metric-label">CPU %</span>
        <svg viewBox="0 0 {SPARK_W} {SPARK_H}" preserveAspectRatio="none" class="spark" role="img" aria-label="CPU over the last {usage.metrics.length} samples"><path d={cpuPath} /></svg>
      </div>
      <div class="metric">
        <span class="metric-label">Memory %</span>
        <svg viewBox="0 0 {SPARK_W} {SPARK_H}" preserveAspectRatio="none" class="spark" role="img" aria-label="Memory over the last {usage.metrics.length} samples"><path d={memPath} /></svg>
      </div>
    </div>
    <p class="dc-note">Last {usage.metrics.length} samples, one every {intervalSecs} s</p>
  {:else}
    <p class="dc-note">Collecting samples… one every {intervalSecs} s.</p>
  {/if}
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
