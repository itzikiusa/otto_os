<script lang="ts">
  // Usage box: the per-provider split of the last N days (box config, default 7)
  // with the totals in one quiet line; zoomed, the totals as figures and a
  // per-day cost sparkline too. Reads the same
  // /usage endpoints the Usage page does, scoped to this box so it never
  // disturbs the Usage page's own window selection.
  import { untrack } from 'svelte';
  import { radioKey } from '../../../lib/radioKey';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import ProviderIcon from '../../../lib/components/ProviderIcon.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { api } from '../../../lib/api/client';
  import { router } from '../../../lib/router.svelte';
  import type { UsageStatus, UsageSummary } from '../../../lib/api/usage.svelte';
  import { plural } from '../../../lib/plural';
  import { providerName } from '../../../lib/uiCommands/frames';
  import { home, type HomeBox } from '../home.svelte';
  import { freshness, poll, type Poller } from './poll';
  import LoadState from '../../../lib/components/LoadState.svelte';

  const USAGE_TTL_MS = 15_000;
  type UsageBundle = { status: UsageStatus; summary: UsageSummary | null };
  const usageCache = new Map<number, { ts: number; data: UsageBundle }>();

  interface Props {
    box: HomeBox;
    viewId: string;
    zoomed: boolean;
    tick: number;
    /** False while this box's Home space is not on screen (or another box
     *  is zoomed): the poller stops, the data stays (review 06 F3). */
    active?: boolean;
    /** Says after the widget's title which days it shows. */
    onnote?: (text: string) => void;
  }
  let { box, viewId, zoomed, tick, active = true, onnote }: Props = $props();

  const DAYS = [1, 7, 30] as const;
  const days = $derived(DAYS.includes(Number(box.config.days) as (typeof DAYS)[number]) ? Number(box.config.days) : 7);

  let status = $state.raw<UsageStatus | null>(null);
  let summary = $state.raw<UsageSummary | null>(null);
  /** The day window that `summary` actually belongs to (UX #132). */
  let settledDays = $state<number | null>(null);
  let loading = $state(true);
  let error = $state('');

  // Request token: a window change starts a new poller while the old one's
  // fetch may still be in flight — only the newest load may land, so the
  // box never shows 30 days of totals under a "7d" label.
  let seq = 0;
  let forceRefresh = false;

  async function fetchUsageBundle(span: number, signal?: AbortSignal): Promise<UsageBundle> {
    const fetchSummary = status === null || status.available;
    const summaryPromise = fetchSummary
      ? api.bg.get<UsageSummary>(`/usage/summary?days=${span}&otto_only=false`, signal).then(
          (value) => ({ ok: true as const, value }),
          (err: unknown) => ({ ok: false as const, err }),
        )
      : Promise.resolve(null);
    const [st, sumRes] = await Promise.all([
      api.bg.get<UsageStatus>('/usage/status', signal),
      summaryPromise,
    ]);
    let sum: UsageSummary | null = null;
    if (st.available) {
      if (sumRes) {
        if (!sumRes.ok) throw sumRes.err;
        sum = sumRes.value;
      } else {
        sum = await api.bg.get<UsageSummary>(`/usage/summary?days=${span}&otto_only=false`, signal);
      }
    }
    return { status: st, summary: sum };
  }

  async function load(signal?: AbortSignal): Promise<boolean> {
    const mine = ++seq;
    const span = days;
    const bypass = forceRefresh;
    forceRefresh = false;
    try {
      // The poller coalesces reads. A pending request belongs to that
      // poller's signal and cannot be reused when switching ranges.
      const entry = usageCache.get(span);
      const cached = !bypass && entry && Date.now() - entry.ts < USAGE_TTL_MS;
      const bundle = cached ? entry.data : await fetchUsageBundle(span, signal);
      if (signal?.aborted || mine !== seq) return false;
      if (!bundle.status.available) {
        usageCache.clear();
        if (bundle.status.enabled && bundle.status.outage_since) {
          error = 'Usage database unavailable. Otto is retrying.';
          return false;
        }
      } else if (!cached) {
        usageCache.set(span, { ts: Date.now(), data: bundle });
      }
      status = bundle.status;
      summary = bundle.summary;
      settledDays = bundle.summary ? span : null;
      error = '';
      return true;
    } catch (e) {
      if (signal?.aborted || mine !== seq) return false;
      usageCache.delete(span);
      error = loadErrorText(e);
      return false;
    } finally {
      if (mine === seq) loading = false;
    }
  }

  let poller: Poller | null = null;
  const fresh = freshness(load);
  $effect(() => {
    const key = String(days);
    if (!active) return;
    poller?.stop();
    poller = poll(fresh.run, 60_000, fresh.start(key, 60_000));
    return () => poller?.stop();
  });
  // Frame refresh only — not on mount, where the poller's first run is
  // already loading (a now() then queued a second load on every Home boot).
  let seenTick = untrack(() => tick);
  $effect(() => {
    const t = tick;
    if (t === seenTick) return;
    seenTick = t;
    forceRefresh = true;
    untrack(() => poller?.now());
  });

  const fmtUsd = (n: number): string => (n >= 100 ? `$${Math.round(n)}` : `$${n.toFixed(2)}`);
  const fmtK = (n: number): string => (n >= 1e9 ? `${(n / 1e9).toFixed(1)}B` : n >= 1e6 ? `${(n / 1e6).toFixed(1)}M` : n >= 1e3 ? `${(n / 1e3).toFixed(1)}K` : String(n));

  // Sparkline path over daily cost (oldest → newest), normalized to the box.
  const spark = $derived.by(() => {
    const d = summary?.daily ?? [];
    if (d.length < 2) return '';
    const sorted = [...d].sort((a, b) => (a.day < b.day ? -1 : a.day > b.day ? 1 : 0));
    let max = 0.0001;
    for (let i = 0; i < sorted.length; i++) {
      const c = sorted[i].cost_usd;
      if (Number.isFinite(c) && c > max) max = c;
    }
    const W = 100;
    const H = 28;
    return sorted
      .map((x, i) => {
        const c = Number.isFinite(x.cost_usd) ? Math.max(0, x.cost_usd) : 0;
        return `${i === 0 ? 'M' : 'L'}${((i / (sorted.length - 1)) * W).toFixed(1)},${(H - (c / max) * (H - 2) - 1).toFixed(1)}`;
      })
      .join(' ');
  });
  const providers = $derived([...(summary?.providers ?? [])].sort((a, b) => b.cost_usd - a.cost_usd));
  const maxProv = $derived.by(() => {
    let m = 0.0001;
    for (let i = 0; i < providers.length; i++) {
      const c = providers[i].cost_usd;
      if (Number.isFinite(c) && c > m) m = c;
    }
    return m;
  });
  const shownDays = $derived(summary && settledDays !== null ? settledDays : days);
  $effect(() => onnote?.(plural(shownDays, 'day')));
</script>

{#snippet range()}
  <div class="segmented" role="radiogroup" aria-label="Window">
    {#each DAYS as d (d)}
      <button type="button" role="radio" aria-checked={d === days} tabindex={d === days ? 0 : -1} onkeydown={radioKey} onclick={() => home.updateBoxConfig(viewId, box.id, { days: d })}>{d}d</button>
    {/each}
  </div>
{/snippet}

<div class="usage">
  {#if zoomed}<div class="bar"><span class="spacer"></span>{@render range()}</div>{/if}
  {#if loading && !summary}
    <Skeleton rows={3} />
  {:else if error && !summary}
    <LoadState what="Usage" error={error} empty onretry={() => poller?.now()} />
  {:else if status && !status.available}
    <EmptyState icon="chart" title="Usage engine is off" body="Enable the embedded ClickHouse engine on the Usage page.">
      <button class="btn small" onclick={() => router.go('usage')}>Open Usage</button>
    </EmptyState>
  {:else if summary}
    {#if error}
      <LoadState what="Usage" variant="compact" {error} empty={false} onretry={() => poller?.now()} />
    {/if}
    {#if zoomed}
    <div class="stats">
      <div class="stat"><span class="n">{fmtUsd(summary.total_cost_usd)}</span><span class="l">spend</span></div>
      <div class="stat"><span class="n">{fmtK(summary.total_tokens)}</span><span class="l">tokens</span></div>
      <div class="stat"><span class="n">{fmtK(summary.total_output_tokens)}</span><span class="l">output</span></div>
      <div class="stat"><span class="n">{fmtK(summary.total_events)}</span><span class="l">events</span></div>
    </div>
    {/if}
    {#if zoomed && spark}
      <svg class="spark" viewBox="0 0 100 28" preserveAspectRatio="none" aria-label="Daily spend">
        <path d={spark} fill="none" stroke="var(--accent)" stroke-width="1.5" vector-effect="non-scaling-stroke" />
      </svg>
    {/if}
    <ul class="provs">
      {#each providers as p (p.provider)}
        <li>
          {#if zoomed}<ProviderIcon provider={p.provider} size={12} />{/if}
          <span class="pn ellipsis">{providerName(p.provider)}</span>
          <span class="meter"><i style:width="{(p.cost_usd / maxProv) * 100}%"></i></span>
          <span class="pc">{fmtUsd(p.cost_usd)}</span>
        </li>
      {:else}
        <li class="dim">No usage recorded in this window.</li>
      {/each}
    </ul>
  {/if}
  <!-- The widget at rest: the totals in one line, and the days beside them
       once the widget is pointed at or holds focus. -->
  {#if !zoomed}
    <div class="foot">
      {#if summary}
        <span class="dim ellipsis" title="Spend, tokens, output tokens and events">{fmtUsd(summary.total_cost_usd)} spend, {fmtK(summary.total_tokens)} tokens, {fmtK(summary.total_output_tokens)} output, {fmtK(summary.total_events)} events</span>
      {/if}
      <span class="spacer"></span>
      <span class="reveal">{@render range()}</span>
    </div>
  {/if}
</div>

<style>
  .usage {
    display: flex;
    flex-direction: column;
    gap: 8px;
    height: 100%;
    min-height: 0;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
  }
  .spacer {
    flex: 1;
  }
  .dim {
    color: var(--text-dim);
  }
  .foot {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: none;
    margin-block-start: auto;
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .foot .dim { min-width: 0; }
  .reveal { flex: none; }
  @media (hover: hover) {
    .reveal { opacity: 0; transition: opacity var(--dur-fast) ease-out; }
    :global(.hbox:is(:hover, :focus-within)) .reveal { opacity: 1; }
  }
  @media (pointer: coarse), (max-width: 640px) {
    .foot { flex-wrap: wrap; }
    .foot .dim { white-space: normal; }
    .segmented button { min-block-size: 44px; min-inline-size: 44px; }
  }
  /* Widget figures: number over label, split by hairlines — no tile fills
     (the calm desktop-widget look shared by every Home box). */
  .stats {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 0;
  }
  .stat {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    min-width: 0;
    padding: 2px 12px;
    border-inline-start: 1px solid var(--separator);
  }
  .stat:first-child {
    padding-inline-start: 2px;
    border-inline-start: none;
  }
  .n {
    font-size: var(--fs-xl);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    line-height: 1.1;
  }
  .l {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .spark {
    width: 100%;
    height: 34px;
    flex: none;
  }
  .provs {
    list-style: none;
    margin: 0;
    padding: 0;
    overflow-y: auto;
    min-height: 0;
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-s);
  }
  .provs li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 2px 4px;
  }
  .pn {
    min-width: 0;
    width: 90px;
  }
  .meter {
    flex: 1;
    height: 6px;
    border-radius: 999px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .meter i {
    display: block;
    height: 100%;
    background: var(--accent);
  }
  .pc {
    min-width: 54px;
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
