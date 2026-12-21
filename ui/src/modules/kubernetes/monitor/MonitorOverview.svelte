<script lang="ts">
  import { rel } from '../../../lib/stores/now.svelte';
  import { plural } from '../../../lib/plural';
  // Monitor overview: one card per registered cluster (health badge, pods,
  // restarts by class, memory vs limits, rps / error %, version drift, and the
  // collector status line with the exact metrics-server RBAC message when it
  // is denied). Refreshes on WS `k8s_monitor_cycle` and on a window change.
  import { loadErrorText } from '../../../lib/loadError';
  import { onDestroy, untrack } from 'svelte';
  import { radioKey } from '../../../lib/radioKey';
  import { router } from '../../../lib/router.svelte';
  import { k8s } from '../../../lib/stores/k8s.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../../lib/clipboard';
  import { k8sApi } from '../../../lib/api/k8s';
  import type { K8sMonitorOverviewRow } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { formatBytes } from '../k8s-util';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import { WINDOWS, classColor, classLabel, collectorLine, fmtPct, fmtRate, healthLabel, isWindow, rbacMessage } from './monitor-util';

  let window = $state<(typeof WINDOWS)[number]>('24h');
  let rows = $state.raw<K8sMonitorOverviewRow[]>([]);
  let loading = $state(true);
  let error = $state('');
  let abort: AbortController | null = null;

  try {
    const saved = localStorage.getItem('otto_k8s_monitor_window');
    if (isWindow(saved ?? undefined)) window = saved as (typeof WINDOWS)[number];
  } catch {
    /* storage unavailable */
  }

  async function load(quiet = false): Promise<void> {
    abort?.abort();
    const ac = new AbortController();
    abort = ac;
    if (!quiet) loading = true;
    try {
      const next = await k8sApi.monitorOverview(window, ac.signal);
      if (abort !== ac || ac.signal.aborted) return;
      rows = next;
      error = '';
    } catch (e) {
      if (abort !== ac || ac.signal.aborted || (e instanceof DOMException && e.name === 'AbortError')) return;
      error = loadErrorText(e);
    } finally {
      if (abort === ac) loading = false;
    }
  }

  onDestroy(() => {
    abort?.abort();
    abort = null;
  });

  $effect(() => {
    const w = window;
    try {
      localStorage.setItem('otto_k8s_monitor_window', w);
    } catch {
      /* ignore */
    }
    untrack(() => void load());
  });

  // Live refresh after collection cycles (coalesced by the store, paused
  // while hidden). Only a NEW tick — the window effect covers mount.
  let seenTick = untrack(() => k8s.monitorTick);
  $effect(() => {
    const t = k8s.monitorTick;
    if (t === seenTick) return;
    seenTick = t;
    untrack(() => void load(true));
  });

  function open(row: K8sMonitorOverviewRow, tab = 'workloads'): void {
    router.go(`kubernetes/${encodeURIComponent(row.cluster.id)}/monitor/${tab}`);
  }

  async function copy(text: string): Promise<void> {
    try {
      // The shared helper falls back to execCommand when the async Clipboard
      // API is refused (unfocused / insecure webview) — the raw call failed there.
      await copyTextOrThrow(text);
      toasts.success('Copied', 'RBAC message copied to the clipboard.');
    } catch {
      toasts.error('Couldn’t copy', `Select the message and copy it manually: ${text}`);
    }
  }

  function restartTotal(r: K8sMonitorOverviewRow): number {
    return r.restarts.oom + r.restarts.crash + r.restarts.probe + r.restarts.unknown;
  }
  const CLASSES = ['oom', 'crash', 'probe', 'unknown'] as const;
</script>

<div class="mon-ov" data-testid="k8s-monitor-overview">
<PageHeader
  title="Monitor"
  crumbs={[{ label: 'Kubernetes', onclick: () => router.go('kubernetes') }]}
  subtitle="Pod metrics, restarts and a health digest per cluster"
>
  {#snippet actions()}
    <div class="segmented" role="radiogroup" aria-label="Window" data-keep>
      {#each WINDOWS as w (w)}
        <button role="radio" onkeydown={radioKey} aria-checked={window === w} tabindex={window === w ? 0 : -1} onclick={() => (window = w)}>{w}</button>
      {/each}
    </div>
    <button class="btn small" onclick={() => router.go('kubernetes/monitor/fleet')} title="One dashboard over every cluster — restarts, memory, req/s, latency — read from ClickHouse only" data-testid="k8s-monitor-fleet-link"><Icon name="chart" size={12} /> Fleet dashboard</button>
    <button class="icon-btn" data-icon="refresh" data-label="Refresh overview" data-overflow="1" onclick={() => void load()} title="Refresh" aria-label="Refresh overview"><Icon name="refresh" size={14} /></button>
  {/snippet}
</PageHeader>
<PageBody>
<div class="mon-ov-body">

  {#if loading && !rows.length}
    <div class="grid"><Skeleton rows={3} height={140} /></div>
  {:else if error && !rows.length}
    <LoadState what="the overview" {error} empty onretry={() => void load()} />
  {:else if !rows.length}
    <EmptyState icon="helm" title="No clusters yet" body="Add a cluster in the Kubernetes console first, then enable monitoring on it here. Pod-level metrics come from your services’ own endpoints." actionLabel="Open clusters" onaction={() => router.go('kubernetes')} />
  {:else}
    <div class="grid" data-testid="k8s-monitor-grid">
      {#each rows as r (r.cluster.id)}
        {@const h = healthLabel(r.health)}
        {@const total = restartTotal(r)}
        {@const rbac = rbacMessage(r.status?.metrics_server)}
        <!-- One real button (the name) opens the cluster; its ::after stretches
             over the card so the whole card stays clickable, while Enable /
             Copy sit above it as sibling buttons — no nested interactives. -->
        <div class="card cluster" class:off={!r.enabled} data-testid="k8s-monitor-card" data-health={r.health}>
          <div class="row1">
            <span class="dot" style="background: {r.cluster.color ?? 'var(--accent)'}"></span>
            <button type="button" class="name card-open" onclick={() => open(r)} data-testid="k8s-monitor-card-open">{r.cluster.name}</button>
            <EnvBadge env={r.cluster.environment} />
            <Badge tone={h.cls === 'off' ? 'neutral' : h.cls} label={h.label} dot testid="k8s-monitor-health" />
          </div>

          {#if !r.enabled}
            <div class="off-body">
              <span class="dim">Nothing is collected for this cluster.</span>
              <button class="btn small primary" onclick={() => open(r, 'settings')}>Enable monitoring</button>
            </div>
          {:else}
            {#if r.coverage}
              <span class="note" class:bad={r.coverage.failed_probes > 0}>Metrics server {r.coverage.metrics_server}/{r.pods.total} · memory {r.coverage.memory}/{r.pods.total} pods · probes {r.coverage.probes}/{r.pods.total} pods · {r.coverage.failed_probes} failed probes</span>
            {/if}
            <div class="stats">
              <div class="stat">
                <span class="k">Pods</span>
                <span class="v mono">{r.pods.running}<span class="dim">/{r.pods.total}</span></span>
                {#if r.pods.pending || r.pods.failed || r.pods.crashloop}
                  <span class="note">
                    {#if r.pods.pending}{r.pods.pending} pending{/if}
                    {#if r.pods.failed}{r.pods.pending ? ' · ' : ''}{r.pods.failed} failed{/if}
                    {#if r.pods.crashloop}{r.pods.pending || r.pods.failed ? ' · ' : ''}{r.pods.crashloop} crashloop{/if}
                  </span>
                {/if}
              </div>
              <div class="stat">
                <span class="k">Restarts <span class="dim">({r.window})</span></span>
                <span class="v mono">{total}<span class="dim">{' '}unplanned</span></span>
                <span class="note">{plural(r.churn, 'planned replacement')}</span>
              </div>
              <div class="stat">
                <span class="k">Memory with limits</span>
                <span class="v mono">{r.mem.limit ? formatBytes(r.mem.used) : '—'}{#if r.mem.limit > 0}<span class="dim">{' / '}{formatBytes(r.mem.limit)}</span>{/if}</span>
                {#if r.mem.limit > 0}
                  <div class="bar" title="{fmtPct(r.mem.pct)} of limits"><div class="fill" class:warn={r.mem.pct >= 85} style="width: {Math.min(100, r.mem.pct)}%"></div></div>
                {/if}
              </div>
              <div class="stat">
                <span class="k">Traffic</span>
                <span class="v mono">{fmtRate(r.rps)}</span>
                <span class="note" class:bad={r.err_pct >= 1}>{fmtPct(r.err_pct, 2)} 5xx</span>
              </div>
            </div>

            {#if total > 0}
              <div class="stack" aria-label="Restarts by class">
                {#each CLASSES as c (c)}
                  {#if r.restarts[c] > 0}
                    <div class="seg-bar" style="width: {(100 * r.restarts[c]) / total}%; background: {classColor(c)}" title="{classLabel(c)}: {r.restarts[c]}"></div>
                  {/if}
                {/each}
              </div>
              <div class="legend">
                {#each CLASSES as c (c)}
                  {#if r.restarts[c] > 0}
                    <span class="lg"><i style="background: {classColor(c)}"></i>{classLabel(c)} {r.restarts[c]}</span>
                  {/if}
                {/each}
              </div>
            {/if}

            {#if r.drift.length}
              <div class="drift" title={r.drift.map((d) => `${d.workload}: ${d.versions.join(', ')}`).join('\n')}>
                <Icon name="branch" size={12} /> {plural(r.drift.length, 'workload')} running mixed versions
              </div>
            {/if}

            <div class="status dim" title={r.status?.last_error || ''}>{collectorLine(r.status, r.enabled, rel)}</div>
            {#if rbac}
              <div class="rbac">
                <span>metrics-server blocked by RBAC — ask your cluster admin to grant it:</span>
                <code>{rbac}</code>
                <button class="btn small rbac-copy" onclick={() => void copy(rbac)}>Copy</button>
              </div>
            {:else if r.status?.metrics_server === 'ok'}
              <div class="dim tiny">metrics-server: CPU + memory per container available</div>
            {:else if r.status?.metrics_server === 'disabled'}
              <div class="dim tiny">metrics-server probing is off (Settings)</div>
            {/if}
          {/if}
        </div>
      {/each}
    </div>
  {/if}
</div>
</PageBody>
</div>

<style>
  .mon-ov {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(320px, 1fr));
    gap: 12px;
  }
  .cluster {
    position: relative;
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    cursor: pointer;
    transition: border-color var(--dur-fast) ease-out, background var(--dur-fast) ease-out;
  }
  .cluster:hover,
  .cluster:has(.card-open:focus-visible) {
    border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
    background: color-mix(in srgb, var(--accent) 4%, var(--surface));
  }
  .cluster.off {
    opacity: 0.85;
  }
  .row1 {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .dot {
    width: 9px;
    height: 9px;
    border-radius: 50%;
    flex-shrink: 0;
  }
  .name {
    font-weight: 600;
    font-size: var(--fs-m);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1;
    min-width: 0;
  }
  .card-open {
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    font-weight: 600;
    text-align: start;
    cursor: pointer;
  }
  /* Stretched hit area: the whole card opens the cluster. */
  .card-open::after {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: inherit;
  }
  /* Controls and tooltipped lines sit above the stretched area. */
  .cluster :global(.btn),
  .cluster .drift,
  .cluster .status,
  .cluster code {
    position: relative;
    z-index: 1;
  }
  .off-body {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .stats {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px 14px;
  }
  .stat {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .k {
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .v {
    direction: ltr;
    text-align: start;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  :global([dir='rtl']) .v {
    text-align: end;
  }
  .note {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .note.bad {
    color: var(--danger);
  }
  .bar {
    height: 4px;
    border-radius: 2px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    background: var(--accent);
  }
  .fill.warn {
    background: var(--status-exited);
  }
  .stack {
    display: flex;
    height: 6px;
    border-radius: var(--radius-s);
    overflow: hidden;
    background: var(--surface-2);
  }
  .legend {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .lg i {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 2px;
    margin-inline-end: 4px;
    vertical-align: middle;
  }
  .drift {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .status {
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .rbac {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
    padding: 8px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    border: 1px solid color-mix(in srgb, var(--warning) 30%, var(--border));
  }
  .rbac code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    word-break: break-word;
    user-select: all;
  }
  .rbac-copy {
    align-self: flex-start;
  }
  .dim {
    color: var(--text-dim);
  }
  .tiny {
    font-size: var(--fs-xs);
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (max-width: 640px) {
    .stats {
      grid-template-columns: 1fr;
    }
  }
</style>
