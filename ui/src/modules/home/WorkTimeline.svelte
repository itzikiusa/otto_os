<script lang="ts">
  // Lazy Cross-Tool Work Timeline under Home (X1/X2).
  // Reuses already-accessible workspace data only, filters by task / repo / person / agent / window,
  // supports progressive loading and timezone switching, and preserves position across source return.
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { router } from '../../lib/router.svelte';
  import { listedSession } from '../../lib/paletteSessions';
  import { visibleOnThisDevice, ws } from '../../lib/stores/workspace.svelte';
  import { notifications } from '../../lib/stores/notifications.svelte';
  import { nowMinute } from '../../lib/stores/now.svelte';
  import { readTasks } from '../../lib/workspaceTasks';
  import { readHistory } from '../../lib/recentHistory';
  import { taskPicker } from '../../lib/taskTargets.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { isValidTimezone } from './briefing/prefs';
  import { threadSessions } from './homeThreads';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import {
    buildTimeline,
    filterTimeline,
    formatTimelineTime,
    type TimelineEvent,
    type TimelineWindow,
  } from './timeline/model';
  import {
    emptyTimelineSnapshots,
    fetchTimelineData,
    featureAllowed,
    resumeTimelineEvent,
  } from './timeline/sources';
  import { TIMELINE_PAGE_SIZE, timelineState } from './timeline/state.svelte';
  import { QuietReads, settleParts } from './quietReads';
  import { liveQuery } from '../../lib/live';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';

  interface Props { onclose: () => void }
  let { onclose }: Props = $props();

  const WINDOWS: { id: TimelineWindow; label: string }[] = [
    { id: '24h', label: '24h' },
    { id: '7d', label: '7d' },
    { id: '30d', label: '30d' },
    { id: 'all', label: 'All' },
  ];

  let listEl = $state<HTMLElement>();
  const tlLw = new ListWindow('.tl-row', { min: 80, overscan: 15, rowH: 92 });
  let searchEl = $state<HTMLInputElement>();
  let loading = $state(true);
  let refreshing = $state(false);
  let busyEventId = $state('');
  let error = $state('');
  let tzError = $state('');
  let statusNotice = $state('');
  let tzDraft = $state(untrack(() => timelineState.timezone));
  let loaded = $state.raw<{ scope: string; data: ReturnType<typeof emptyTimelineSnapshots> }>();
  let storageRev = $state(0);

  const scope = $derived({ user: auth.me?.id ?? '', workspace: ws.currentId ?? '' });
  const scopeKey = $derived(JSON.stringify([scope.user, scope.workspace]));
  const snap = $derived(loaded?.scope === scopeKey ? loaded.data : emptyTimelineSnapshots());

  let seq = 0;
  let ac: AbortController | null = null;
  onDestroy(() => ac?.abort());

  onMount(() => {
    const bump = () => { storageRev++; };
    // Narrow layouts wrap the filters and rows above the focused item.
    // Keep it visible without moving focus or interrupting another control.
    let frame = 0;
    const resize = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        const active = document.activeElement;
        if (router.module === 'home' && active?.hasAttribute('data-timeline-resume') && listEl?.contains(active)) {
          active.scrollIntoView({ block: 'nearest' });
        }
      });
    };
    window.addEventListener('resize', resize);
    window.addEventListener('storage', bump);
    window.addEventListener('otto:recent', bump);
    return () => {
      window.removeEventListener('resize', resize);
      cancelAnimationFrame(frame);
      window.removeEventListener('storage', bump);
      window.removeEventListener('otto:recent', bump);
    };
  });

  async function load(announce = false): Promise<void> {
    const caller = document.activeElement;
    const expected = scopeKey;
    const wsId = scope.workspace;
    const mine = ++seq;
    ac?.abort();
    ac = new AbortController();
    const signal = ac.signal;
    refreshing = true;
    error = '';
    prsAt = watchedAt = Date.now();
    try {
      const next = await fetchTimelineData(wsId, signal, snap);
      if (signal.aborted || mine !== seq || scopeKey !== expected) return;
      if (next.prsUnasked) prsAt = 0;
      next.sources = settleParts(reads, snap.sources, next.sources, false, next.prsUnasked ? ['prs'] : []);
      loaded = { scope: expected, data: next };
      loading = false;
      if (announce) statusNotice = 'Work timeline refreshed.';
      if (!announce && timelineState.returning) await restorePosition(signal, caller);
    } finally {
      if (mine === seq && scopeKey === expected) {
        loading = false;
        refreshing = false;
      }
    }
  }

  // The open timeline keeps itself current: commits, reviews, repositories and
  // workflows when they change; pull requests come from a remote, rate-limited
  // host, so at most every two minutes, and less often while it keeps failing.
  const PR_GAP_MS = 120_000;
  const REREAD_MS = 300_000;
  /** The daemon watches a repository for 15 minutes: ask again well before. */
  const WATCH_MS = 240_000;
  let prsAt = 0;
  let watchedAt = 0;
  /** Failed reads in a row, per source. */
  const reads = new QuietReads();
  let owed = $state(false);

  /** A read behind the list: no busy state, no announcement, no lost place. */
  async function follow(): Promise<boolean | void> {
    if (!scope.user || !scope.workspace) return;
    if (refreshing || timelineState.returning || loaded?.scope !== scopeKey) { owed = true; return; }
    const expected = scopeKey;
    const prev = loaded.data;
    const mine = ++seq;
    ac?.abort();
    ac = new AbortController();
    const signal = ac.signal;
    const now = Date.now();
    const keepPrs = now - prsAt < reads.gap('prs', PR_GAP_MS);
    if (!keepPrs) prsAt = now;
    const watch = now - watchedAt >= WATCH_MS;
    if (watch) watchedAt = now;
    const next = await fetchTimelineData(scope.workspace, signal, prev, keepPrs, watch);
    if (signal.aborted || mine !== seq || scopeKey !== expected) return;
    // What was read shows at once. One failed background read says nothing; the
    // second marks its source, with Retry.
    next.sources = settleParts(reads, prev.sources, next.sources, true, keepPrs || next.prsUnasked ? ['prs'] : []);
    if (next.prsUnasked) {
      // The daemon didn't answer: no miss for their host, no wait. Marked with Git.
      prsAt = 0;
      if (reads.count('git') < 2) next.sources = next.sources.map((s) => (s.id === 'prs' && prev.sources.find((p) => p.id === 'prs')) || s);
    }
    await keepPlace(() => { loaded = { scope: expected, data: next }; });
    return !reads.count('git') && !reads.count('workflows');
  }

  /** Entries that arrive above the one being read must not push it away. */
  async function keepPlace(apply: () => void): Promise<void> {
    const list = listEl;
    const top = list?.getBoundingClientRect().top ?? 0;
    const row = list && list.scrollTop > 0
      ? [...list.querySelectorAll<HTMLElement>('[data-timeline-event]')].find((el) => el.getBoundingClientRect().bottom > top)
      : undefined;
    const was = row?.getBoundingClientRect().top ?? 0;
    apply();
    if (!list || !row) return;
    await tick();
    const id = row.dataset.timelineEvent ?? '';
    const now = list.querySelector<HTMLElement>(`[data-timeline-event="${CSS.escape(id)}"]`);
    if (now) list.scrollTop += now.getBoundingClientRect().top - was;
  }

  $effect(() => {
    if (!owed || refreshing || timelineState.returning) return;
    untrack(() => { owed = false; void follow(); });
  });
  const pageActive = usePageActive();
  $effect(() => {
    const poller = liveQuery({
      run: () => follow(),
      on: ['repo_status_changed', 'review_changed', 'resource_changed'],
      match: (ev) =>
        ev.workspace_id === ws.currentId &&
        (ev.type === 'review_changed' ||
          (ev.type === 'repo_status_changed' && ev.refs === true) ||
          (ev.type === 'resource_changed' && (ev.kind === 'repo' || ev.kind === 'workflow'))),
      fallbackMs: REREAD_MS,
      safetyMs: REREAD_MS,
      minIntervalMs: 15_000,
      immediate: false,
    });
    const off = syncPollerWithPageActive(poller, pageActive);
    return () => { off(); poller.stop(); };
  });

  async function restorePosition(signal: AbortSignal, caller: Element | null): Promise<void> {
    const id = timelineState.focusedEventId;
    const index = filtered.findIndex(ev => ev.id === id);
    if (index >= timelineState.visibleCount) {
      timelineState.visibleCount = Math.ceil((index + 1) / TIMELINE_PAGE_SIZE) * TIMELINE_PAGE_SIZE;
    }
    await tick();
    if (signal.aborted || router.module !== 'home') return;
    if (index >= 0 && listEl) {
      listEl.scrollTop = timelineState.scrollTop;
      tlLw.rel = timelineState.scrollTop;
      const curWin = tlLw.range(shown.length);
      if (index < curWin.start || index >= curWin.end) {
        tlLw.rel = Math.max(0, index * tlLw.rowH - Math.floor(tlLw.viewH / 2));
      }
      await tick();
      if (signal.aborted || router.module !== 'home') return;
    }
    timelineState.returning = false;
    const target = listEl?.querySelector<HTMLButtonElement>(`[data-timeline-resume="${CSS.escape(id)}"]`);
    const missing = !target || target.disabled;
    if (missing) {
      timelineState.focusedEventId = '';
      statusNotice = 'The previous entry is no longer in these results. Try another filter or refresh.';
    }
    // Navigation can be slower than a keyboard user moving to another
    // control. Do not take focus away from a newer interaction.
    if (document.activeElement !== caller && document.activeElement !== document.body) return;
    if (listEl) listEl.scrollTop = timelineState.scrollTop;
    const control = missing ? searchEl : target;
    control?.scrollIntoView({ block: 'nearest' });
    control?.focus({ preventScroll: true });
  }

  $effect(() => {
    const visible = router.module === 'home';
    const cur = scope;
    untrack(() => {
      timelineState.syncScope(cur.user, cur.workspace);
      ac?.abort();
      seq++;
      if (!visible) return;
      busyEventId = statusNotice = tzError = '';
      loaded = undefined;
      reads.reset();
      loading = true;
      error = '';
      tzDraft = timelineState.timezone;
      if (cur.user && cur.workspace) void load(false);
      else loading = false;
    });
  });

  const built = $derived.by(() => {
    void storageRev;
    void taskPicker.revision;
    const threads = threadSessions(ws.activeSessions, ws.sessionById);
    const threadIds = new Set(threads.map((t) => t.id));
    return buildTimeline({
      scope,
      nowMs: Math.max(nowMinute(), Date.now()),
      permissions: {
        agents: featureAllowed('agents'),
        workflows: featureAllowed('workflows'),
        git: featureAllowed('git'),
        ci: featureAllowed('ci'),
        product: featureAllowed('product'),
        database: featureAllowed('database'),
        api_client: featureAllowed('api_client'),
      },
      sessions: ws.sessions.filter(s => listedSession(s) && visibleOnThisDevice(s)),
      threadIds,
      activeWorkflowRuns: ws.activeWorkflowRuns,
      workflows: snap.workflows,
      repos: snap.repos,
      commits: snap.commits,
      prs: snap.prs,
      reviews: snap.reviews,
      tasks: readTasks(scope)?.tasks ?? [],
      history: readHistory(scope),
      receipts: snap.receipts,
      notices: notifications.notices,
      sources: snap.sources,
    });
  });

  const filtered = $derived(filterTimeline(built.events, timelineState.filter, Math.max(nowMinute(), Date.now())));
  const shown = $derived(filtered.slice(0, timelineState.visibleCount));
  const tlWin = $derived(tlLw.range(shown.length));
  const remaining = $derived(Math.max(0, filtered.length - shown.length));
  const hasFilters = $derived(
    Boolean(
      timelineState.filter.task ||
      timelineState.filter.repo ||
      timelineState.filter.person ||
      timelineState.filter.agent ||
      timelineState.filter.query.trim() ||
      timelineState.filter.window !== '7d',
    ),
  );

  function setWindow(w: TimelineWindow): void {
    timelineState.filter = { ...timelineState.filter, window: w };
    timelineState.visibleCount = TIMELINE_PAGE_SIZE;
  }

  function applyTimezone(e: Event): void {
    e.preventDefault();
    const tz = tzDraft.trim();
    if (!isValidTimezone(tz)) {
      tzError = 'Enter a valid IANA timezone (for example, UTC or Europe/London).';
      return;
    }
    tzError = '';
    timelineState.setTimezone(tz);
    statusNotice = `Timeline timezone set to ${tz}.`;
  }

  async function openEvent(ev: TimelineEvent): Promise<void> {
    if (busyEventId) return;
    const expected = scopeKey;
    timelineState.focusedEventId = ev.id;
    timelineState.returning = true;
    timelineState.scrollTop = listEl?.scrollTop ?? 0;
    busyEventId = ev.id;
    error = '';
    try {
      const msg = await resumeTimelineEvent(scope, ev, snap.receipts, () => scopeKey === expected);
      if (msg && scopeKey === expected) {
        timelineState.returning = false;
        error = msg;
      }
    } finally {
      if (scopeKey === expected) busyEventId = '';
    }
  }

  function onListScroll(): void {
    if (listEl) timelineState.scrollTop = listEl.scrollTop;
  }
</script>

<section class="tl" data-card="timeline" data-testid="work-timeline" aria-labelledby="timeline-heading">
  <header class="tl-head">
    <div class="tl-title-col">
      <div class="tl-title-row">
        <h3 id="timeline-heading">Work timeline</h3>
        <Badge tone="neutral" label={timelineState.timezone} />
      </div>
      <p class="tl-sub">Chronological activity across sessions, threads, workflows, Git, pull requests and saved tasks in this workspace.</p>
    </div>
    <div class="tl-head-actions">
      <button type="button" class="btn small" disabled={refreshing} onclick={() => void load(true)}>
        <Icon name="refresh" size={12} />{refreshing ? 'Refreshing…' : 'Refresh'}
      </button>
      <button type="button" class="icon-btn" title="Close work timeline" aria-label="Close work timeline" onclick={onclose}>
        <Icon name="x" size={14} />
      </button>
    </div>
  </header>

  <p class:sr-only={!statusNotice} class:tl-sub={!!statusNotice} role="status">{statusNotice}</p>
  {#if error}<p class="tl-error" use:announceShown={error}>{error}</p>{/if}

  <div class="tl-controls">
    <div class="tl-windows" role="group" aria-label="Time window">
      {#each WINDOWS as w (w.id)}
        <button
          type="button"
          class="btn small"
          class:ghost={timelineState.filter.window !== w.id}
          aria-pressed={timelineState.filter.window === w.id}
          onclick={() => setWindow(w.id)}
        >{w.label}</button>
      {/each}
    </div>
    <input
      type="search"
      class="input tl-search"
      bind:this={searchEl}
      dir="auto"
      aria-label="Search work timeline"
      placeholder="Search events, actors or repos"
      bind:value={timelineState.filter.query}
    />
  </div>

  <div class="tl-facets">
    <label class="tl-facet">
      <span>Task</span>
      <select class="input" aria-label="Filter by task" bind:value={timelineState.filter.task}>
        <option value="">All tasks</option>
        {#each built.facets.tasks as t (t)}<option value={t}>{t}</option>{/each}
      </select>
    </label>
    <label class="tl-facet">
      <span>Repository</span>
      <select class="input" aria-label="Filter by repository" bind:value={timelineState.filter.repo}>
        <option value="">All repos</option>
        {#each built.facets.repos as r (r)}<option value={r}>{r}</option>{/each}
      </select>
    </label>
    <label class="tl-facet">
      <span>Person</span>
      <select class="input" aria-label="Filter by person" bind:value={timelineState.filter.person}>
        <option value="">All people</option>
        {#each built.facets.persons as p (p)}<option value={p}>{p}</option>{/each}
      </select>
    </label>
    <label class="tl-facet">
      <span>Agent</span>
      <select class="input" aria-label="Filter by agent" bind:value={timelineState.filter.agent}>
        <option value="">All agents</option>
        {#each built.facets.agents as a (a)}<option value={a}>{a}</option>{/each}
      </select>
    </label>
    {#if hasFilters}
      <button type="button" class="btn small ghost" onclick={() => timelineState.resetFilters()}>Reset filters</button>
    {/if}
  </div>

  {#if built.sources.some((s) => s.status === 'error')}
    <div class="tl-source-errs">
      {#each built.sources.filter((s) => s.status === 'error') as s (s.id)}
        <LoadState variant="compact" what={s.label} error={s.detail || `${s.label} couldn’t load.`} empty={false} onretry={() => void load(true)} />
      {/each}
    </div>
  {/if}

  {#if loading && built.events.length === 0}
    <LoadState what="work timeline" variant="compact" loading empty />
  {:else if filtered.length === 0}
    <p class="tl-empty">
      {hasFilters ? 'No events match these filters in the selected window.' : 'No activity recorded in this workspace for this window.'}
    </p>
  {:else}
    <div bind:this={listEl} class="tl-list-wrap" onscroll={onListScroll}>
      <ol class="tl-list" {@attach tlLw.attach}>
        {#if tlWin.top}<li class="tl-spacer" style:height="{tlWin.top}px" aria-hidden="true"></li>{/if}
        {#each shown.slice(tlWin.start, tlWin.end) as ev (ev.id)}
          <li class="tl-row" class:focused={timelineState.focusedEventId === ev.id} data-timeline-event={ev.id}>
            <div class="tl-row-main">
              <div class="tl-row-top">
                <Badge tone={ev.tone} label={ev.sourceLabel} />
                <span class="tl-action">{ev.action}</span>
                <time class="tl-time" datetime={ev.at && Number.isFinite(ev.at) && Math.abs(ev.at) <= 8.64e15 ? new Date(ev.at).toISOString() : undefined}>{ev.timeLabel && ev.at ? ev.timeLabel + ' ' : ''}{formatTimelineTime(ev.at, timelineState.timezone) || 'Time unavailable'}</time>
              </div>
              <strong class="tl-title" dir="auto">{ev.title}</strong>
              <p class="tl-detail" dir="auto">{ev.detail}</p>
              <div class="tl-meta">
                <span>{ev.sourceKind === 'pr' ? 'PR author' : 'Actor'}: {ev.actor}</span>
                {#if ev.repo}<span>Repo: {ev.repo}</span>{/if}
                {#each ev.tasks as taskName (taskName)}
                  <Badge tone="info" label={'Task: ' + taskName} />
                {/each}
                {#if ev.missingSource}
                  <Badge tone="warn" label="Source unavailable" />
                {/if}
              </div>
            </div>
            <div class="tl-row-actions">
              <button
                type="button"
                class="btn small"
                data-timeline-resume={ev.id}
                disabled={Boolean(ev.missingSource) || busyEventId === ev.id}
                aria-label={'Resume ' + ev.title + (ev.sourceKind === 'pr' ? ' · ' + ev.action : '')}
                onclick={() => void openEvent(ev)}
              >
                {busyEventId === ev.id ? 'Opening…' : ev.missingSource ? 'Unavailable' : 'Resume'}
              </button>
            </div>
          </li>
        {/each}
        {#if tlWin.bottom}<li class="tl-spacer" style:height="{tlWin.bottom}px" aria-hidden="true"></li>{/if}
      </ol>
    </div>
    {#if remaining > 0}
      <div class="tl-more">
        <button type="button" class="btn small ghost" onclick={() => timelineState.loadMore()}>
          Load more ({remaining} remaining)
        </button>
      </div>
    {/if}
  {/if}

  <details class="tl-tz">
    <summary>Timezone ({timelineState.timezone})</summary>
    <form class="tl-tz-form" onsubmit={applyTimezone}>
      <label class="tl-facet">
        <span>Display timezone (IANA)</span>
        <input type="text" class="input" dir="ltr" bind:value={tzDraft} placeholder="UTC" />
      </label>
      <button type="submit" class="btn small">Apply timezone</button>
      {#if tzError}<p class="tl-error" use:announceShown={tzError}>{tzError}</p>{/if}
    </form>
  </details>
</section>

<style>
  .tl { display: flex; flex-direction: column; gap: var(--sp-4); padding: var(--sp-5); border: 1px solid var(--border); border-radius: var(--radius-l); background: var(--surface); box-shadow: var(--shadow-card); min-inline-size: 0; }
  .tl-head { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--sp-4); flex-wrap: wrap; }
  .tl-title-col { display: flex; flex-direction: column; gap: var(--sp-1); flex: 1 1 200px; min-inline-size: 0; }
  .tl-title-row { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; }
  .tl-title-row h3 { margin: 0; font-size: var(--fs-l); font-weight: 600; color: var(--text); }
  .tl-sub { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .tl-head-actions { display: flex; align-items: center; gap: var(--sp-2); flex: none; }
  .tl-error { margin: 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
  .tl-spacer { list-style: none; padding: 0; margin: 0; border: 0; }
  .tl-controls { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-3); }
  .tl-windows { display: flex; align-items: center; gap: var(--sp-1); flex-wrap: wrap; }
  .tl-search { flex: 1 1 180px; min-inline-size: 0; }
  .tl-facets { display: flex; flex-wrap: wrap; gap: var(--sp-2); align-items: flex-end; }
  .tl-facet { display: flex; flex-direction: column; gap: var(--sp-1); font-size: var(--fs-xs); color: var(--text-dim); flex: 1 1 120px; min-inline-size: 0; }
  .tl-source-errs { display: flex; flex-direction: column; gap: var(--sp-2); }
  .tl-empty { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .tl-list-wrap { max-block-size: 460px; overflow-y: auto; }
  .tl-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--sp-2); }
  .tl-row { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--sp-3); flex-wrap: wrap; padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); min-inline-size: 0; }
  .tl-row.focused { border-color: var(--accent-text); }
  .tl-row-main { display: flex; flex-direction: column; gap: var(--sp-1); flex: 1 1 220px; min-inline-size: 0; }
  .tl-row-top { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; font-size: var(--fs-xs); color: var(--text-dim); }
  .tl-action { font-weight: 500; color: var(--text); }
  .tl-time { margin-inline-start: auto; font-variant-numeric: tabular-nums; }
  .tl-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); overflow-wrap: anywhere; }
  .tl-detail { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; }
  .tl-meta { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); font-size: var(--fs-xs); color: var(--text-dim); }
  .tl-row-actions { display: flex; align-items: center; margin-inline-start: auto; }
  .tl-more { display: flex; justify-content: flex-start; }
  .tl-tz { border: 1px solid var(--border); border-radius: var(--radius-m); padding: var(--sp-3); background: var(--surface-2); }
  .tl-tz summary { cursor: pointer; font-size: var(--fs-xs); font-weight: 600; color: var(--text); }
  .tl-tz-form { display: flex; flex-wrap: wrap; gap: var(--sp-3); align-items: flex-end; margin-block-start: var(--sp-3); }
  @media (max-width: 640px), (pointer: coarse) {
    .tl { padding: var(--sp-4); }
    .tl button, .tl select, .tl input, .tl summary { min-block-size: var(--hit-min); }
    .tl-row-actions { margin-inline-start: 0; inline-size: 100%; }
  }
</style>
