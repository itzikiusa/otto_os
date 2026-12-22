<script lang="ts">
  // The build page's History tab (DESIGN §3, §7; mockup 3): the job's summary
  // strip (success rate, median duration, the stage that fails most, duration
  // bars newest on the right), a search and a result filter, then one row per
  // build with a tick per stage — from the daemon's build-facts cache, paged.
  // Kept per connection (jenkinsViewState "history"): search, filter, scroll
  // and the row picked; the list itself stays in page memory, so a return
  // paints at once and refreshes once after the frame. Phone: stacked rows.
  import { untrack } from 'svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import StatusGlyph, { type GlyphStatus } from '../../../lib/components/StatusGlyph.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import { rel } from '../../../lib/stores/now.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import type { JenkinsBuildFacts } from '../../../lib/api/types';
  import { durationBars, percent, versionText } from './buildFacts';
  import type { BuildTabProps } from './buildTabs';
  import { pageMemory } from './jenkinsPageMemory';
  import { FRESH_MS } from './jenkinsHistoryStore.svelte';
  import { buildStatus, durationText, stageStatus } from './jenkinsModel';
  import { getJenkinsViewState, setJenkinsViewState, type HistoryResult } from './jenkinsViewState';

  let { controller, job, number, onpick }: BuildTabProps = $props();

  // svelte-ignore state_referenced_locally
  const store = pageMemory(controller).history;
  // svelte-ignore state_referenced_locally
  const kept = getJenkinsViewState(controller)?.history;
  let search = $state(kept?.search ?? '');
  let result = $state<HistoryResult>(kept?.result ?? 'all');
  const keep = (patch: Partial<NonNullable<typeof kept>>) => {
    const prev = getJenkinsViewState(controller)?.history ?? { search: '', result: 'all' as const, scroll: 0, selected: null };
    setJenkinsViewState(controller, { history: { ...prev, ...patch } });
  };

  const FILTERS: { id: HistoryResult; label: string }[] = [
    { id: 'all', label: 'All' },
    { id: 'success', label: 'Succeeded' },
    { id: 'failure', label: 'Failed' },
    { id: 'running', label: 'Running' },
    { id: 'aborted', label: 'Aborted' },
  ];
  const GLYPH: Record<string, GlyphStatus> = { running: 'running', succeeded: 'success', failed: 'failed', unstable: 'needs', aborted: 'idle', not_built: 'idle', none: 'idle' };

  const key = $derived(`${job}\n${search.trim()}\n${result}`);
  // A new build of the job, or its newest one finishing (the page re-reads
  // the job's newest page then, and every 30 s while it is open): read the
  // list again — no polling of its own.
  const newest = $derived.by(() => {
    const r = store.job === job ? store.recent?.rows[0] : undefined;
    return r ? `${r.number}:${r.building}` : '';
  });
  const data = $derived(store.tabs.get(key)?.r ?? null);
  const isCurrent = () => true;
  const load = (more = false) => void store.loadTab(controller, job, search, result, isCurrent, more);

  // First paint from memory when it holds this query; one read after the
  // frame either way (new builds since), and on every change of the query.
  // Picking a build reads nothing; the job's newest page arriving after the
  // first read (not a new build) reads nothing; a list read under FRESH_MS
  // ago (a return to the tab) is not read again.
  let timer: ReturnType<typeof setTimeout> | undefined;
  let loadRaf = 0;
  let first = true;
  let lastKey = '';
  let lastNewest = '';
  $effect(() => {
    const k = key;
    const n = newest;
    untrack(() => {
      const known = lastNewest;
      const sameKey = k === lastKey;
      lastKey = k;
      lastNewest = n;
      if (!first && sameKey && (known === '' || known === n)) return;
      const kept = first && Date.now() - (store.tabs.get(k)?.at ?? 0) < FRESH_MS;
      const delay = first ? 0 : 250;
      first = false;
      if (kept) return;
      clearTimeout(timer);
      if (loadRaf) { cancelAnimationFrame(loadRaf); loadRaf = 0; }
      timer = setTimeout(() => {
        loadRaf = requestAnimationFrame(() => { loadRaf = 0; void load(); });
      }, delay);
    });
  });
  $effect(() => () => { clearTimeout(timer); if (loadRaf) { cancelAnimationFrame(loadRaf); loadRaf = 0; } });

  const s = $derived(data?.summary);
  const bars = $derived(s ? durationBars(s.durations) : []);
  const rows = $derived(data?.rows ?? []);
  const phone = $derived(viewport.isPhone);

  // Kept scroll: restored once the rows are there, saved as it changes.
  let wrap = $state<HTMLElement | null>(null);
  let restored = false;
  // Newer builds sliding in above keep the rows in view where they were.
  let top = { key: '', n: 0 };
  $effect(() => {
    const first = rows[0]?.number ?? 0;
    const k = key;
    const list = untrack(() => wrap?.querySelector<HTMLElement>('.h-list'));
    const added = top.key === k && top.n && first > top.n ? rows.findIndex((r) => r.number <= top.n) : 0;
    top = { key: k, n: first };
    if (list && added > 0 && list.scrollTop > 0) list.scrollTop += added * (phone ? 64 : 36);
  });
  $effect(() => {
    if (restored || !wrap || rows.length === 0) return;
    restored = true;
    const list = wrap.querySelector<HTMLElement>('.h-list');
    if (list && kept?.scroll) list.scrollTop = kept.scroll;
  });
  function onScroll(e: Event): void {
    const t = e.target as HTMLElement;
    if (restored && t.classList?.contains('h-list')) keep({ scroll: t.scrollTop });
  }

  function pick(r: JenkinsBuildFacts): void {
    keep({ selected: r.number });
    if (r.number !== number) onpick(r.number);
  }

  const tickTone = (st: string) => stageStatus(st).tone;
  const resultWord = (r: JenkinsBuildFacts) => {
    const word = buildStatus(r).label;
    const failed = r.stages?.find((t) => t.status === 'failed' || t.status === 'failure' || t.status === 'paused');
    return failed && !r.building && r.result !== 'SUCCESS' ? `${word} · ${failed.name}` : r.building && failed ? `Waiting · ${failed.name}` : word;
  };
</script>

<div class="hist" bind:this={wrap} onscrollcapture={onScroll} data-testid="jk-history">
  {#if s && s.builds > 0}
    <div class="strip">
      <div class="h-card"><b>{percent(s.success_rate)}</b><span>succeeded · last {s.builds} builds</span></div>
      <div class="h-card"><b>{s.median_duration_ms !== undefined ? durationText(s.median_duration_ms) : '—'}</b><span>median duration</span></div>
      <div class="h-card">
        {#if s.failing_stage}<b dir="auto">{s.failing_stage.name}</b><span>fails most often · {s.failing_stage.failures} of {s.failing_stage.of_failures} failures</span>
        {:else}<b>—</b><span>no failing stage</span>{/if}
      </div>
      <div class="h-card">
        <div class="bars" aria-hidden="true">
          {#each bars as bar (bar.number)}<i class="bar tone-{buildStatus({ result: bar.result, building: false }).tone}" style:block-size="{Math.round(bar.h * 100)}%"></i>{/each}
        </div>
        <span>duration, newest on the right</span>
      </div>
    </div>
  {/if}

  <div class="filters">
    <input
      class="input search"
      type="search"
      dir="auto"
      aria-label="Search builds"
      placeholder="Search builds: version, branch, commit, person, parameter"
      bind:value={search}
      oninput={(e) => keep({ search: e.currentTarget.value })}
      data-testid="jk-history-search"
    />
    <div class="segmented" role="group" aria-label="Result">
      {#each FILTERS as f (f.id)}
        <button type="button" class:active={result === f.id} aria-pressed={result === f.id} onclick={() => { result = f.id; keep({ result: f.id }); }}>{f.label}</button>
      {/each}
    </div>
    {#if data}<span class="count">{data.rows.length} of {data.total}{data.more_in_jenkins ? '+' : ''} builds{store.tabRefreshing ? ' · checking for new builds' : ''}</span>{/if}
  </div>
  {#if data?.refresh_error}<p class="note">Jenkins did not answer; showing what Otto has. {data.refresh_error}</p>{/if}

  {#if store.tabError && !data}
    <div class="pad"><LoadState variant="compact" what="the history" error={store.tabError} onretry={() => load()} empty /></div>
  {:else if !data}
    <div class="pad"><LoadState variant="compact" what="the history" loading empty rows={4} /></div>
  {:else if rows.length === 0}
    <p class="note">{search.trim() || result !== 'all' ? 'No builds match.' : 'No builds of this job yet.'}</p>
  {:else}
    {#if !phone}
      <div class="h-row head" aria-hidden="true">
        <span>Build</span><span>Version</span><span>Result</span><span>Branch</span><span>Commit</span><span>Started by</span><span>When</span><span>Duration</span><span>Stages</span>
      </div>
    {/if}
    <VirtualList items={rows} estimateHeight={phone ? 64 : 36} class="h-list" key={(r) => r.number}>
      {#snippet row(r)}
        {@const st = buildStatus(r)}
        <button type="button" class="h-row" class:phone class:sel={r.number === number} aria-current={r.number === number ? 'true' : undefined} onclick={() => pick(r)} data-testid="jk-history-row-{r.number}">
          {#if phone}
            <span class="l1"><StatusGlyph status={GLYPH[st.key]} /> <b>#{r.number}</b> <span class="mono">{versionText(r)}</span> <span class="dim">{resultWord(r)}</span></span>
            <span class="l2 dim">{[r.started_by, rel(r.timestamp, { compact: true }), r.building ? '' : durationText(r.duration_ms)].filter(Boolean).join(' · ')}</span>
          {:else}
            <span class="c-num"><StatusGlyph status={GLYPH[st.key]} /> <b>#{r.number}</b></span>
            <span class="mono ell">{versionText(r)}</span>
            <span class="ell">{resultWord(r)}</span>
            <span class="mono ell" dir="auto">{r.branch ?? ''}</span>
            <span class="mono">{r.commit?.slice(0, 7) ?? ''}</span>
            <span class="ell" dir="auto">{r.started_by ?? ''}</span>
            <span class="dim">{rel(r.timestamp)}</span>
            <span class="dim">{r.building ? '' : durationText(r.duration_ms)}</span>
          {/if}
          <span class="ticks" aria-label={r.stages ? r.stages.map((t) => `${t.name}: ${stageStatus(t.status).label}`).join(', ') : undefined}>
            {#each r.stages ?? [] as t, i (i)}<i class="tick tone-{tickTone(t.status)}" title="{t.name} · {stageStatus(t.status).label}"></i>{/each}
          </span>
        </button>
      {/snippet}
    </VirtualList>
    {#if data.next_offset !== undefined}
      <div class="pad"><button type="button" class="btn small" disabled={store.tabMore} onclick={() => load(true)}>{store.tabMore ? 'Loading older builds…' : 'Load older builds'}</button></div>
    {/if}
  {/if}
</div>

<style>
  .hist {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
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
    min-width: 0;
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
  .filters {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 8px 16px;
  }
  .search {
    flex: 1 1 220px;
    min-width: 0;
  }
  .segmented {
    max-width: 100%;
    overflow-x: auto;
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
    min-height: 0;
  }
  .h-row {
    display: grid;
    grid-template-columns: 90px minmax(80px, 1.2fr) minmax(90px, 1.4fr) minmax(80px, 1.2fr) 70px minmax(70px, 1fr) 90px 80px minmax(80px, 1fr);
    align-items: center;
    gap: 8px;
    inline-size: 100%;
    block-size: 36px;
    padding: 0 16px;
    border: 0;
    border-bottom: 1px solid var(--separator);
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
  .h-row:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .h-row.head {
    block-size: 28px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: default;
  }
  .h-row.head:hover {
    background: transparent;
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
  .l2,
  .c-num {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .ell {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ticks {
    display: flex;
    gap: 2px;
    min-width: 0;
    overflow: hidden;
  }
  .tick {
    flex: none;
    inline-size: 6px;
    block-size: 12px;
    border-radius: 1px;
    background: var(--separator);
  }
  .tone-success {
    background: var(--success);
  }
  .tone-danger {
    background: var(--danger);
  }
  .tone-warning {
    background: var(--warning);
  }
  .tone-info {
    background: var(--info);
  }
</style>
