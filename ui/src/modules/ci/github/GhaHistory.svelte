<script lang="ts">
  // The run page's History tab for GitHub Actions (DESIGN §7, the Jenkins
  // History tab's layout): the workflow's success rate, median duration, the
  // job that fails most and the duration bars (newest on the right), then a
  // search, the status filter and the branch / actor / event menus, and one
  // row per run (virtualized; on a phone two lines). The daemon reads the
  // newest runs (ETag) and filters them. Kept per connection: the filters and
  // the scroll (ghaViewState).
  import { untrack } from 'svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import StatusGlyph from '../../../lib/components/StatusGlyph.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { keepIfSame } from '../../../lib/quietRead';
  import { isAbortError } from '../../../lib/api/client';
  import { rel } from '../../../lib/stores/now.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { ghaApi } from '../../../lib/api/gha';
  import type { GhaHistory, GhaRunSummary } from '../../../lib/api/types';
  import { durationBars, percent } from '../jenkins/buildFacts';
  import { durationText } from '../jenkins/jenkinsModel';
  import { keepScroll } from '../argocd/keepScroll';
  import { ghaGlyph, ghaStatus, refText } from './ghaModel';
  import { NO_HISTORY_FILTER, type GhaHistoryFilter } from './ghaViewState';

  interface Props {
    connection: string;
    repo: string;
    workflow: number;
    /** Changes when one of the workflow's runs starts, moves or ends. */
    seen: string;
    filter: GhaHistoryFilter;
    onfilter: (f: GhaHistoryFilter) => void;
    scroll: number;
    onscroll: (top: number) => void;
    /** The run on screen. */
    current: number;
    onpick: (id: number) => void;
  }
  let { connection, repo, workflow, seen, filter, onfilter, scroll, onscroll, current, onpick }: Props = $props();

  const STATUS = [
    { id: '', label: 'All' },
    { id: 'success', label: 'Succeeded' },
    { id: 'failure', label: 'Failed' },
    { id: 'cancelled', label: 'Canceled' },
    { id: 'running', label: 'Running' },
  ];
  let data = $state.raw<GhaHistory | null>(null);
  let error = $state('');
  let search = $state(untrack(() => filter.q));
  const set = (p: Partial<GhaHistoryFilter>) => onfilter({ ...filter, ...p });

  // Read on open, on every change of the query (typing debounced), and quietly
  // when the pane's poll sees one of the workflow's runs change.
  const key = $derived(JSON.stringify([connection, repo, workflow, filter.status, filter.branch, filter.actor, filter.event, filter.q]));
  let ac: AbortController | null = null;
  async function load(quiet = false): Promise<void> {
    ac?.abort();
    const mine = (ac = new AbortController());
    if (!quiet) error = '';
    try {
      const { status, branch, actor, event, q } = filter;
      const next = await ghaApi.history(connection, { repo, workflow_id: workflow, status, branch, actor, event, q }, mine.signal);
      if (ac === mine) {
        data = keepIfSame(data, next);
        error = '';
      }
    } catch (e) {
      if (ac === mine && !isAbortError(e) && !(quiet && data)) error = loadErrorText(e);
    }
  }
  $effect(() => {
    void key;
    untrack(() => void load());
    return () => ac?.abort();
  });
  let shown = untrack(() => `${key}\n${seen}`);
  $effect(() => {
    const was = shown;
    shown = `${key}\n${seen}`;
    if (was !== shown && was.startsWith(`${key}\n`)) untrack(() => void load(true));
  });
  let timer: ReturnType<typeof setTimeout> | undefined;
  function typed(v: string): void {
    search = v;
    clearTimeout(timer);
    timer = setTimeout(() => set({ q: v.trim() }), 300);
  }
  function clearFilters(): void {
    clearTimeout(timer);
    search = '';
    onfilter({ ...NO_HISTORY_FILTER });
  }
  $effect(() => () => clearTimeout(timer));

  function menu(e: MouseEvent, field: 'branch' | 'actor' | 'event', values: string[], label: string): void {
    ctxMenu.show(e, [
      { label: `Any ${label}`, checked: !filter[field], action: () => set({ [field]: '' }) },
      { separator: true },
      ...values.map((v) => ({ label: v, checked: filter[field] === v, action: () => set({ [field]: v }) })),
    ], { filter: values.length > 8, filterPlaceholder: `Find a ${label}` });
  }
  const bars = $derived(durationBars((data?.runs ?? []).filter((r) => r.duration_ms !== undefined).slice(0, 40).reverse().map((r) => ({ number: r.run_number, result: ghaStatus(r).tone, duration_ms: r.duration_ms! }))));
  const phone = $derived(viewport.isPhone);
  const active = $derived(filter.status || filter.branch || filter.actor || filter.event || filter.q);
</script>

<div class="hist" use:keepScroll={{ top: scroll, ready: !!data?.runs.length, onscroll, inner: '.vlist' }} data-testid="gha-history">
  {#if data && data.total > 0}
    <div class="strip">
      <div class="h-card"><b>{percent(data.success_rate)}</b><span>succeeded · {data.total} runs read</span></div>
      <div class="h-card"><b>{data.median_duration_ms !== undefined ? durationText(data.median_duration_ms) : '—'}</b><span>median duration</span></div>
      <div class="h-card">
        {#if data.most_failing_job}<b dir="auto">{data.most_failing_job.name}</b><span>fails most often · {data.most_failing_job.failures} of {data.most_failing_job.of} failed runs</span>
        {:else}<b>—</b><span>no failing job</span>{/if}
      </div>
      <div class="h-card">
        <div class="bars" aria-hidden="true">{#each bars as bar (bar.number)}<i class="bar tone-{bar.result}" style:block-size="{Math.round(bar.h * 100)}%"></i>{/each}</div>
        <span>duration, newest on the right</span>
      </div>
    </div>
  {/if}

  <div class="filters">
    <input class="input search" type="search" dir="auto" aria-label="Search runs" placeholder="Search runs: title, branch, commit, person, number" value={search} oninput={(e) => typed(e.currentTarget.value)} data-testid="gha-history-search" />
    <div class="segmented" role="group" aria-label="Status">
      {#each STATUS as s (s.id)}
        <button type="button" class:active={filter.status === s.id} aria-pressed={filter.status === s.id} onclick={() => set({ status: s.id })}>{s.label}</button>
      {/each}
    </div>
    <button type="button" class="btn small" class:on={!!filter.branch} aria-haspopup="menu" onclick={(e) => menu(e, 'branch', data?.branches ?? [], 'branch')}>{filter.branch || 'Branch'}<Icon name="chevronDown" size={12} /></button>
    <button type="button" class="btn small" class:on={!!filter.actor} aria-haspopup="menu" onclick={(e) => menu(e, 'actor', data?.actors ?? [], 'person')}>{filter.actor || 'Who'}<Icon name="chevronDown" size={12} /></button>
    <button type="button" class="btn small" class:on={!!filter.event} aria-haspopup="menu" onclick={(e) => menu(e, 'event', data?.events ?? [], 'event')}>{filter.event || 'Event'}<Icon name="chevronDown" size={12} /></button>
    {#if active}<button type="button" class="btn link small" onclick={clearFilters}>Clear</button>{/if}
    {#if data}<span class="count">{data.runs.length} of {data.scanned} runs</span>{/if}
  </div>

  {#if error && !data}
    <div class="pad"><LoadState variant="compact" what="the history" {error} onretry={() => void load()} empty /></div>
  {:else if !data}
    <div class="pad"><LoadState variant="compact" what="the history" loading empty rows={6} /></div>
  {:else if data.runs.length === 0}
    <p class="note">{active ? 'No run matches.' : 'This workflow has not run yet.'}</p>
  {:else}
    {#if error}<p class="note">Couldn’t refresh: {error}</p>{/if}
    <VirtualList items={data.runs} estimateHeight={phone ? 64 : 36} class="h-list" key={(r: GhaRunSummary) => r.id}>
      {#snippet row(r: GhaRunSummary)}
        {@const st = ghaStatus(r)}
        <button type="button" class="h-row" class:phone class:sel={r.id === current} aria-current={r.id === current ? 'true' : undefined} onclick={() => r.id !== current && onpick(r.id)} data-testid="gha-history-row">
          {#if phone}
            <span class="l1"><StatusGlyph status={ghaGlyph(r)} size={14} /><b>#{r.run_number}</b><span class="ell" dir="auto">{r.display_title}</span></span>
            <span class="l2 dim">{st.label} · <span class="mono" dir="ltr">{refText(r)}</span> · {r.actor?.login ?? ''} · {rel(Date.parse(r.created_at), { compact: true })}</span>
          {:else}
            <span class="l1"><StatusGlyph status={ghaGlyph(r)} size={14} /><b>#{r.run_number}</b></span>
            <span class="ell">{st.label}</span>
            <span class="ell" dir="auto" title={r.display_title}>{r.display_title}</span>
            <span class="ell mono" dir="ltr">{refText(r)}</span>
            <span class="ell dim">{r.event}</span>
            <span class="ell dim">{r.actor?.login ?? ''}</span>
            <span class="dim">{r.duration_ms !== undefined ? durationText(r.duration_ms) : ''}</span>
            <span class="dim">{rel(Date.parse(r.created_at), { compact: true })}</span>
          {/if}
        </button>
      {/snippet}
    </VirtualList>
  {/if}
</div>

<style>
  .hist {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-block-size: 0;
  }
  .strip {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
    gap: 8px;
    padding: 10px 16px 4px;
  }
  .h-card {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
    padding: 8px 12px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-m);
  }
  .h-card b {
    font-size: var(--fs-l);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .h-card span {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .bars {
    display: flex;
    align-items: flex-end;
    gap: 2px;
    block-size: 26px;
  }
  .bar {
    flex: 1;
    max-inline-size: 8px;
    border-radius: 1px;
    background: var(--separator);
  }
  .bar.tone-success {
    background: var(--success);
  }
  .bar.tone-danger {
    background: var(--danger);
  }
  .bar.tone-warning {
    background: var(--warning);
  }
  .filters {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 8px 16px;
  }
  .search {
    flex: 1 1 220px;
    min-inline-size: 0;
  }
  .segmented {
    max-inline-size: 100%;
    overflow-x: auto;
  }
  .on {
    color: var(--accent-text);
    border-color: var(--accent-line);
  }
  .count,
  .dim {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .count {
    margin-inline-start: auto;
  }
  .note {
    margin: 0;
    padding: 6px 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .pad {
    padding: 6px 16px;
  }
  .hist :global(.h-list) {
    flex: 1;
    min-block-size: 0;
  }
  .h-row {
    display: grid;
    grid-template-columns: 80px 100px minmax(120px, 2fr) minmax(100px, 1.4fr) 90px minmax(70px, 1fr) 80px 70px;
    align-items: center;
    gap: 8px;
    inline-size: 100%;
    block-size: 36px;
    padding: 0 16px;
    border: 0;
    border-block-end: 1px solid var(--separator);
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .h-row:hover {
    background: var(--hover);
  }
  .h-row.sel {
    background: var(--sel-fill);
  }
  .h-row.phone {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    justify-content: center;
    gap: 4px;
    block-size: 64px;
  }
  .l1,
  .l2 {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .l2 {
    display: block;
  }
  .ell {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (pointer: coarse) {
    .filters :global(.btn),
    .segmented button {
      min-block-size: 44px;
    }
  }
</style>
