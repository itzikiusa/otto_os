<script lang="ts">
  // On-demand Morning Briefing (X9/X10): lazily mounted only when opted into from Home.
  import TimezoneList from '../../lib/pick/TimezoneList.svelte';
  import { onDestroy, tick, untrack } from 'svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { lightMode, lightRouteAllowed } from '../../lib/lightMode.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { router } from '../../lib/router.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws, visibleOnThisDevice } from '../../lib/stores/workspace.svelte';
  import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
  import { notifications } from '../../lib/stores/notifications.svelte';
  import { runtimeWaiting } from '../../lib/stores/runtimeAttention.svelte';
  import { nowMinute } from '../../lib/stores/now.svelte';
  import { listedSession } from '../../lib/paletteSessions';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { liveQuery } from '../../lib/live';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  import { BRIEFING_LIVE, briefingCue } from './briefing/live';
  import { settleReviews } from './briefing/reviewStatus';
  import { QuietReads, settleSource } from './quietReads';
  import { today } from './today.svelte';
  import {
    composeBriefing,
    defaultBriefingPrefs,
    formatBriefingTime,
    isValidClock,
    isValidTimezone,
    readBriefingPrefs,
    writeBriefingPrefs,
    type BriefingItem,
    type BriefingPrefs,
    type BriefingSourceId,
  } from './briefingModel';
  import {
    emptySnapshots,
    fetchBriefingApprovals,
    fetchBriefingBuilds,
    fetchBriefingIncidents,
    fetchBriefingInsights,
    fetchBriefingReviews,
    fetchBriefingRoutines,
    fetchBriefingUpdates,
    fetchBriefingUsage,
    openBriefingTarget,
  } from './briefing/sources';

  interface Props { onclose: () => void }
  let { onclose }: Props = $props();

  const SNOOZE_MS = 15 * 60_000;
  let rootEl = $state<HTMLElement>();
  let refreshBtn = $state<HTMLButtonElement>();
  let loading = $state(true);
  let busySource = $state<BriefingSourceId | 'all' | ''>('');
  let actionError = $state('');
  let statusNotice = $state('');
  let prefError = $state('');
  let lastRefreshedAt = $state(0);

  const scope = $derived({ user: auth.me?.id ?? '', workspace: ws.currentId ?? '' });
  const scopeKey = $derived(`${scope.user}:${scope.workspace}`);

  let prefs = $state<BriefingPrefs>(defaultBriefingPrefs());
  let sinceAt = $state(Date.now() - 24 * 60 * 60 * 1000);
  let tzDraft = $state('UTC');
  let quietEnabledDraft = $state(false);
  let quietStartDraft = $state('22:00');
  let quietEndDraft = $state('08:00');
  let snap = $state(emptySnapshots());

  let runSeq = 0;
  const sourceSeq: Record<BriefingSourceId, number> = { approvals: 0, updates: 0, routines: 0, reviews: 0, builds: 0, incidents: 0, insights: 0, usage: 0 };
  let controllers: Partial<Record<BriefingSourceId, AbortController>> = {};

  function abortSource(id: BriefingSourceId): AbortSignal {
    controllers[id]?.abort();
    const ac = new AbortController();
    controllers[id] = ac;
    return ac.signal;
  }
  function abortAll(): void {
    for (const ac of Object.values(controllers)) ac?.abort();
    controllers = {};
  }
  onDestroy(abortAll);

  const canFeature = (feature: Parameters<typeof auth.can>[0], lightRoute?: string): boolean =>
    auth.can(feature, 'view') && (!lightMode.active || !lightRoute || lightRouteAllowed(lightRoute));

  const isCurrent = (expected: string, source: BriefingSourceId, seq: number, signal: AbortSignal) =>
    !signal.aborted && scopeKey === expected && sourceSeq[source] === seq;

  /** Failed reads in a row, per source: one background failure is not worth a
   *  word, the second marks the source (its data stays, with Retry). */
  const reads = new QuietReads();

  // Pull request lists come from a remote, rate-limited host: never more often
  // than this, whatever happens locally ("Check all repos" reads many more),
  // and less often while the host keeps failing.
  const PR_GAP_MS = 120_000;
  const PR_GAP_ALL_MS = 900_000;
  let prsAt = 0;
  let allRepos = false;

  /** Resolves false when the daemon couldn't be read, nothing when a newer
   *  read took over. */
  async function loadOne(id: BriefingSourceId, expected: string, fullReviews = false, quiet = false): Promise<boolean | void> {
    const seq = ++sourceSeq[id];
    const signal = abortSource(id);
    const wsId = ws.currentId ?? '';
    const current = (): boolean => isCurrent(expected, id, seq, signal);
    let part = id as string;
    if (id === 'approvals') {
      const next = await fetchBriefingApprovals(wsId, canFeature('mcp', 'mcp'), snap.approvals.data, signal);
      if (!current()) return;
      snap.approvals = settleSource(reads, id, snap.approvals, next, quiet);
    } else if (id === 'updates') {
      const next = await fetchBriefingUpdates();
      if (!current()) return;
      snap.notices = settleSource(reads, id, snap.notices, next, quiet);
    } else if (id === 'routines') {
      const next = await fetchBriefingRoutines(wsId, canFeature('scheduled_tasks', 'scheduled-tasks'), snap.scheduled.data, snap.agents.data, signal);
      if (!current()) return;
      snap.scheduled = settleSource(reads, id, snap.scheduled, next.scheduled, quiet);
      snap.agents = settleSource(reads, 'agents', snap.agents, next.agents, quiet);
      if (reads.count('agents')) part = 'agents';
    } else if (id === 'reviews') {
      const keepPrs = quiet && Date.now() - prsAt < reads.gap('prs', fullReviews ? PR_GAP_ALL_MS : PR_GAP_MS);
      if (!keepPrs) prsAt = Date.now();
      const next = await fetchBriefingReviews(wsId, canFeature('git', 'git'), snap.reviews.data, signal, fullReviews, keepPrs);
      if (!current()) return;
      if (next.unread && !keepPrs) prsAt = 0; // their host was never asked
      snap.reviews = settleReviews(reads, snap.reviews, next, quiet, keepPrs);
    } else if (id === 'builds') {
      const next = await fetchBriefingBuilds(canFeature('ci', 'ci'), snap.builds.data, signal);
      if (!current()) return;
      snap.builds = settleSource(reads, id, snap.builds, next.builds, quiet);
      snap.receipts = next.receipts;
    } else if (id === 'incidents') {
      const next = await fetchBriefingIncidents(canFeature('kubernetes', 'kubernetes'), snap.incidents.data, signal);
      if (!current()) return;
      snap.incidents = settleSource(reads, id, snap.incidents, next, quiet);
    } else if (id === 'insights') {
      const next = await fetchBriefingInsights(canFeature('insights', 'insights'), snap.insights.data);
      if (!current()) return;
      snap.insights = settleSource(reads, id, snap.insights, next, quiet);
    } else if (id === 'usage') {
      const next = await fetchBriefingUsage(canFeature('usage', 'usage'), snap.usage.data, signal);
      if (!current()) return;
      snap.usage = settleSource(reads, id, snap.usage, next, quiet);
    }
    return !reads.count(part);
  }

  // The open briefing keeps itself current, source by source (briefing/live.ts):
  // no busy state and no announcement. A cue that lands during a refresh the
  // person asked for is read right after it.
  let owed = $state.raw<ReadonlySet<BriefingSourceId>>(new Set());
  async function follow(id: BriefingSourceId): Promise<boolean | void> {
    if (!scope.user || !scope.workspace) return;
    if (loading || busySource === 'all' || busySource === id) { owed = new Set([...owed, id]); return; }
    const expected = scopeKey;
    const focused = rootEl?.contains(document.activeElement) ? document.activeElement : null;
    const ok = await loadOne(id, expected, id === 'reviews' && allRepos, true);
    if (scopeKey !== expected) return;
    // Pull requests that couldn't be read are not up to date.
    if (ok && !(id === 'reviews' && reads.count('prs'))) lastRefreshedAt = Date.now();
    await tick();
    // The row being used was resolved elsewhere and is gone: stay in the panel.
    if (focused && !focused.isConnected && document.activeElement === document.body) void focusAfterRemoval();
    return ok;
  }
  $effect(() => {
    if (!owed.size || loading || busySource) return;
    untrack(() => {
      const ids = [...owed];
      owed = new Set();
      for (const id of ids) void follow(id);
    });
  });
  const pageActive = usePageActive();
  $effect(() => {
    const pollers = BRIEFING_LIVE.map((source) => liveQuery({
      run: () => follow(source.id),
      on: source.on,
      match: (ev) => briefingCue(source, ev, ws.currentId),
      fallbackMs: source.everyMs,
      safetyMs: source.everyMs,
      minIntervalMs: source.gapMs,
      immediate: false,
    }));
    const offs = pollers.map((poller) => syncPollerWithPageActive(poller, pageActive));
    return () => { for (const off of offs) off(); for (const poller of pollers) poller.stop(); };
  });

  async function retrySource(id: BriefingSourceId, fullReviews = false): Promise<void> {
    const expected = scopeKey;
    busySource = id;
    actionError = '';
    if (id === 'reviews') allRepos = fullReviews;
    try {
      await loadOne(id, expected, fullReviews);
      if (scopeKey === expected) {
        lastRefreshedAt = Date.now();
        statusNotice = fullReviews
          ? 'Checked all workspace repositories for pull requests and reviews.'
          : `Refreshed ${briefing.sources.find((s) => s.id === id)?.label ?? id}.`;
      }
    } finally {
      if (scopeKey === expected && busySource === id) busySource = '';
    }
  }

  async function loadAll(announce = false): Promise<void> {
    const expected = scopeKey;
    const mine = ++runSeq;
    busySource = 'all';
    actionError = '';
    allRepos = false;
    try {
      const ids: BriefingSourceId[] = ['approvals', 'updates', 'routines', 'reviews', 'builds', 'incidents', 'insights', 'usage'];
      await Promise.all(ids.map((id) => loadOne(id, expected)));
      if (mine === runSeq && scopeKey === expected) {
        lastRefreshedAt = Date.now();
        loading = false;
        if (announce) statusNotice = 'Morning briefing refreshed.';
      }
    } finally {
      if (mine === runSeq && scopeKey === expected) {
        loading = false;
        if (busySource === 'all') busySource = '';
      }
    }
  }

  $effect(() => {
    const key = scopeKey;
    const currentScope = scope;
    untrack(() => {
      abortAll();
      runSeq++;
      loading = true;
      busySource = 'all';
      actionError = statusNotice = prefError = '';
      snap = emptySnapshots();
      owed = new Set();
      reads.reset();
      const now = Date.now();
      const loaded = readBriefingPrefs(currentScope, now);
      sinceAt = loaded.lastOpenedAt ?? (now - 24 * 60 * 60 * 1000);
      const stamped: BriefingPrefs = { ...loaded, lastOpenedAt: now };
      prefs = stamped;
      tzDraft = stamped.timezone;
      quietEnabledDraft = stamped.quietHours.enabled;
      quietStartDraft = stamped.quietHours.start;
      quietEndDraft = stamped.quietHours.end;
      if (currentScope.user && currentScope.workspace) writeBriefingPrefs(currentScope, stamped, now);
      if (key && currentScope.workspace) void loadAll(false);
      else { loading = false; busySource = ''; }
    });
  });

  const exitedSessions = $derived.by(() => {
    if (!canFeature('agents', 'agents') || !scope.workspace) return [];
    return ws.sessions.filter((s) => {
      const st = ws.statusMap[s.id] ?? s.status;
      return st === 'exited' && s.workspace_id === scope.workspace && s.kind === 'agent' && !ws.needsYou[s.id] && listedSession(s) && visibleOnThisDevice(s);
    });
  });

  const liveApprovals = $derived.by(() => {
    if (snap.approvals.status !== 'ok') return snap.approvals;
    const live = mcpCpApi.attention?.active;
    if (live && approvalFeed.owner === scope.user) {
      return { ...snap.approvals, data: live.filter((a) => !a.workspace_id || !scope.workspace || a.workspace_id === scope.workspace) };
    }
    return snap.approvals;
  });

  const liveNotices = $derived(snap.notices.status === 'ok' ? { ...snap.notices, data: notifications.notices } : snap.notices);

  const briefing = $derived(composeBriefing({
    scope,
    nowMs: Math.max(nowMinute(), lastRefreshedAt || Date.now()),
    sinceAt,
    prefs,
    sharedSnoozeUntil: (k) => approvalFeed.until(k),
    approvals: liveApprovals,
    waitingSessions: canFeature('agents', 'agents') ? today.waiting : [],
    waitingThreads: canFeature('agents', 'agents') ? today.waitingThreads : [],
    runtimeWaiting: canFeature('agents', 'agents') ? runtimeWaiting() : [],
    exitedSessions,
    activeWorkflowRuns: canFeature('workflows', 'workflows') ? ws.activeWorkflowRuns : [],
    notices: liveNotices,
    scheduled: snap.scheduled,
    personalAgents: snap.agents,
    reviews: snap.reviews,
    builds: snap.builds,
    receipts: snap.receipts,
    incidents: snap.incidents,
    insights: snap.insights,
    usage: snap.usage,
  }));

  function updatePrefs(next: BriefingPrefs, announcement: string): boolean {
    if (!writeBriefingPrefs(scope, next, Date.now())) {
      actionError = 'Couldn’t save briefing preference on this device.';
      return false;
    }
    prefs = next;
    actionError = '';
    statusNotice = announcement;
    return true;
  }

  async function focusAfterRemoval(): Promise<void> {
    await tick();
    const nextBtn = rootEl?.querySelector<HTMLButtonElement>('[data-briefing-action="review"]:enabled');
    (nextBtn ?? refreshBtn)?.focus({ preventScroll: true });
  }

  async function snoozeItem(item: BriefingItem): Promise<void> {
    actionError = '';
    if (item.sharedSnooze) {
      if (!approvalFeed.setLater(item.snoozeKey, true)) { actionError = 'Couldn’t save snooze on this device.'; return; }
      statusNotice = `Snoozed “${item.title}” for 15 minutes.`;
      await focusAfterRemoval();
      return;
    }
    const next: BriefingPrefs = { ...prefs, snoozed: { ...prefs.snoozed, [item.id]: { revision: item.revision, until: Date.now() + SNOOZE_MS } } };
    if (updatePrefs(next, `Snoozed “${item.title}” for 15 minutes.`)) await focusAfterRemoval();
  }

  async function restoreSnoozed(item: BriefingItem): Promise<void> {
    actionError = '';
    if (item.sharedSnooze) {
      if (!approvalFeed.setLater(item.snoozeKey, false)) { actionError = 'Couldn’t restore snoozed item on this device.'; return; }
      statusNotice = `Restored “${item.title}”.`;
      await focusAfterRemoval();
      return;
    }
    const nextSnoozed = { ...prefs.snoozed };
    delete nextSnoozed[item.id];
    if (updatePrefs({ ...prefs, snoozed: nextSnoozed }, `Restored “${item.title}”.`)) await focusAfterRemoval();
  }

  async function dismissItem(item: BriefingItem): Promise<void> {
    actionError = '';
    const next: BriefingPrefs = { ...prefs, dismissed: { ...prefs.dismissed, [item.id]: item.revision } };
    if (updatePrefs(next, `Dismissed “${item.title}” until it changes.`)) await focusAfterRemoval();
  }

  async function restoreDismissed(item: BriefingItem): Promise<void> {
    const nextDismissed = { ...prefs.dismissed };
    delete nextDismissed[item.id];
    if (updatePrefs({ ...prefs, dismissed: nextDismissed }, `Restored “${item.title}”.`)) await focusAfterRemoval();
  }

  async function reviewItem(item: BriefingItem): Promise<void> {
    const expected = scopeKey;
    actionError = '';
    const err = await openBriefingTarget(item, snap.receipts, () => scopeKey === expected);
    if (err && scopeKey === expected) actionError = err;
  }

  function savePreferences(e: Event): void {
    e.preventDefault();
    const tz = tzDraft.trim();
    if (!isValidTimezone(tz)) { prefError = 'Enter a valid IANA timezone (for example, UTC or America/New_York).'; return; }
    if (quietEnabledDraft && (!isValidClock(quietStartDraft) || !isValidClock(quietEndDraft))) { prefError = 'Quiet hours must use 24-hour HH:MM times.'; return; }
    prefError = '';
    updatePrefs({ ...prefs, timezone: tz, quietHours: { enabled: quietEnabledDraft, start: quietStartDraft, end: quietEndDraft } }, 'Briefing preferences saved on this device.');
  }

  const reviewScope = $derived(snap.reviews.data.scope);
  const hasUncheckedRepos = $derived(
    Boolean(reviewScope && (reviewScope.checkedPrRepos < reviewScope.totalPrRepos || reviewScope.checkedLocalRepos < reviewScope.totalLocalRepos)),
  );

  const badgeToneOf = (status: string): 'ok' | 'warn' | 'bad' | 'neutral' =>
    status === 'ok' ? 'ok' : status === 'error' ? 'bad' : status === 'stale' || status === 'unavailable' || status === 'partial' ? 'warn' : 'neutral';
  const statusWord = (status: string): string =>
    status === 'ok' ? 'Ready' : status === 'partial' ? 'Partial' : status === 'stale' ? 'Stale' : status === 'unavailable' ? 'Unavailable' : 'Failed';
</script>

<section bind:this={rootEl} class="mb" data-card="briefing" data-testid="morning-briefing" aria-labelledby="briefing-heading">
  <header class="mb-head">
    <div class="mb-title-col">
      <div class="mb-title-row">
        <h3 id="briefing-heading">Morning briefing</h3>
        <Badge tone="neutral" label="On-demand" />
        {#if briefing.inQuietHours}<Badge tone="info" label="Quiet hours" />{/if}
      </div>
      <p class="mb-meta">
        <span>Since {formatBriefingTime(sinceAt, prefs.timezone)}</span>
        <span aria-hidden="true">·</span>
        <span>{prefs.timezone}</span>
        {#if lastRefreshedAt}<span aria-hidden="true">·</span><span>Updated {formatBriefingTime(lastRefreshedAt, prefs.timezone)}</span>{/if}
      </p>
    </div>
    <div class="mb-head-actions">
      <button bind:this={refreshBtn} type="button" class="btn small" disabled={busySource === 'all'} onclick={() => void loadAll(true)}>
        <Icon name="refresh" size={12} />{busySource === 'all' ? 'Refreshing…' : 'Refresh'}
      </button>
      <button type="button" class="icon-btn" title="Close morning briefing" aria-label="Close morning briefing" onclick={onclose}>
        <Icon name="x" size={14} />
      </button>
    </div>
  </header>

  <p class="sr-only" role="status">{statusNotice}</p>
  {#if actionError}<p class="mb-error" use:announceShown={actionError}>{actionError}</p>{/if}

  {#if loading && !lastRefreshedAt}
    <LoadState what="morning briefing" variant="compact" loading empty />
  {:else}
    <div class="mb-sources" role="region" aria-label="Briefing sources">
      {#each briefing.sources.filter((s) => s.status !== 'disabled') as src (src.id)}
        <div class="mb-src" data-briefing-source={src.id} data-status={src.status}>
          <span class="mb-src-name">{src.label}</span>
          <Badge tone={badgeToneOf(src.status)} label={statusWord(src.status)} />
          {#if src.status === 'partial'}
            {#if src.detail}<span class="mb-src-detail" dir="auto">{src.detail}</span>{/if}
            {#if src.id === 'reviews'}
              {#if hasUncheckedRepos}
                <button type="button" class="btn small ghost" disabled={busySource === 'all' || busySource === 'reviews'} onclick={() => void retrySource('reviews', true)}>
                  {busySource === 'reviews' ? 'Checking…' : 'Check all repos'}
                </button>
              {/if}
              <button type="button" class="btn small ghost" onclick={() => router.go('git')}>Open Git</button>
            {/if}
          {:else if src.retryable && src.status !== 'ok'}
            <LoadState
              variant="compact"
              what={src.label}
              loading={busySource === src.id}
              error={src.detail || `${src.label} is ${src.status}.`}
              empty={false}
              onretry={() => void retrySource(src.id)}
            />
          {:else if src.detail}
            <span class="mb-src-detail" dir="auto">{src.detail}</span>
          {/if}
        </div>
      {/each}
    </div>

    <div class="mb-block" data-briefing-section="actionable">
      <h4 class="mb-sub">Needs review <span class="mb-count">{briefing.actionable.length}</span></h4>
      {#if briefing.actionable.length === 0}
        {#if briefing.cleanSlate}
          <p class="mb-quiet">Nothing unresolved needs your review in this workspace.</p>
        {:else}
          <p class="mb-degraded" data-testid="briefing-incomplete-note">
            No actionable items were returned in the checked scope, but one or more sources are partial, unavailable, stale, or failed. Check the remaining scope or retry those sources before assuming a clean slate.
          </p>
        {/if}
      {:else}
        <ul class="mb-list">
          {#each briefing.actionable as item (item.id)}
            <li class="mb-row" data-briefing-item={item.id}>
              <div class="mb-row-main">
                <div class="mb-row-top">
                  <strong class="mb-row-title" dir="auto">{item.title}</strong>
                  <Badge tone={item.tone} label={item.badge} />
                  {#if item.sinceLastVisit}<Badge tone="info" label="New" />{/if}
                  {#if item.stale}<Badge tone="warn" label="Stale" />{/if}
                </div>
                <p class="mb-row-detail" dir="auto">{item.detail}</p>
                <p class="mb-row-ev">
                  <span>{item.evidence}</span>
                  {#if item.at}<span aria-hidden="true">·</span><span>{formatBriefingTime(item.at, prefs.timezone)}</span>{/if}
                </p>
              </div>
              <div class="mb-row-actions">
                <button type="button" class="btn small" data-briefing-action="review" aria-label={'Review ' + item.title} onclick={() => void reviewItem(item)}>Review</button>
                <button type="button" class="btn small ghost" aria-label={'Snooze ' + item.title + ' for 15 minutes'} onclick={() => void snoozeItem(item)}>Snooze 15 min</button>
                <button type="button" class="btn small ghost" aria-label={'Dismiss ' + item.title} onclick={() => void dismissItem(item)}>Dismiss</button>
              </div>
            </li>
          {/each}
        </ul>
      {/if}
    </div>

    {#if briefing.usage.length > 0}
      <div class="mb-block" data-briefing-section="usage">
        <h4 class="mb-sub">Remaining usage &amp; quota</h4>
        <ul class="mb-list">
          {#each briefing.usage as u (u.id)}
            <li class="mb-row" data-briefing-usage={u.id}>
              <div class="mb-row-main">
                <div class="mb-row-top">
                  <strong class="mb-row-title" dir="auto">{u.title}</strong>
                  <Badge tone={u.tone} label={u.badge} />
                </div>
                <p class="mb-row-detail" dir="auto">{u.detail}</p>
              </div>
              <div class="mb-row-actions">
                <button type="button" class="btn small ghost" aria-label={'Open Usage for ' + u.title} onclick={() => void reviewItem(u)}>Open Usage</button>
              </div>
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if briefing.completed.length > 0}
      <details class="mb-fold" data-briefing-section="completed">
        <summary>Completed &amp; resolved overnight ({briefing.completed.length})</summary>
        <ul class="mb-list">
          {#each briefing.completed as item (item.id)}
            <li class="mb-row" data-briefing-completed={item.id}>
              <div class="mb-row-main">
                <div class="mb-row-top">
                  <strong class="mb-row-title" dir="auto">{item.title}</strong>
                  <Badge tone={item.tone} label={item.badge} />
                </div>
                <p class="mb-row-detail" dir="auto">{item.detail}</p>
                <p class="mb-row-ev">
                  <span>{item.evidence}</span>
                  {#if item.at}<span aria-hidden="true">·</span><span>{formatBriefingTime(item.at, prefs.timezone)}</span>{/if}
                </p>
              </div>
              <div class="mb-row-actions">
                <button type="button" class="btn small ghost" aria-label={'Inspect ' + item.title} onclick={() => void reviewItem(item)}>Inspect</button>
              </div>
            </li>
          {/each}
        </ul>
      </details>
    {/if}

    {#if briefing.snoozed.length > 0 || briefing.dismissed.length > 0}
      <details class="mb-fold" data-briefing-section="triage">
        <summary>Snoozed &amp; dismissed ({briefing.snoozed.length + briefing.dismissed.length})</summary>
        <ul class="mb-list">
          {#each briefing.snoozed as row (row.item.id)}
            <li class="mb-row" data-briefing-snoozed={row.item.id}>
              <div class="mb-row-main">
                <div class="mb-row-top">
                  <strong class="mb-row-title" dir="auto">{row.item.title}</strong>
                  <Badge tone="neutral" label={'Until ' + formatBriefingTime(row.until, prefs.timezone)} />
                </div>
                <p class="mb-row-ev">{row.item.evidence}</p>
              </div>
              <div class="mb-row-actions">
                <button type="button" class="btn small" aria-label={'Show ' + row.item.title + ' now'} onclick={() => void restoreSnoozed(row.item)}>Show now</button>
              </div>
            </li>
          {/each}
          {#each briefing.dismissed as item (item.id)}
            <li class="mb-row" data-briefing-dismissed={item.id}>
              <div class="mb-row-main">
                <div class="mb-row-top">
                  <strong class="mb-row-title" dir="auto">{item.title}</strong>
                  <Badge tone="neutral" label="Dismissed" />
                </div>
                <p class="mb-row-ev">{item.evidence}</p>
              </div>
              <div class="mb-row-actions">
                <button type="button" class="btn small" aria-label={'Restore ' + item.title} onclick={() => void restoreDismissed(item)}>Restore</button>
              </div>
            </li>
          {/each}
        </ul>
      </details>
    {/if}

    <details class="mb-fold mb-prefs">
      <summary>Timezone &amp; quiet hours</summary>
      <form class="mb-pref-form" onsubmit={savePreferences}>
        <p class="mb-pref-note">Briefings are on-demand only on this device. Otto never sends automatic messages or starts agent runs when you open or refresh a briefing.</p>
        <div class="mb-pref-grid">
          <label class="mb-field">
            <span>Timezone (IANA)</span>
            <input type="text" class="input" dir="ltr" bind:value={tzDraft} placeholder="UTC" list="mb-tz-list" />
          </label>
          <TimezoneList id="mb-tz-list" />
          <label class="mb-check">
            <input type="checkbox" bind:checked={quietEnabledDraft} />
            <span>Mark quiet hours</span>
          </label>
          {#if quietEnabledDraft}
            <label class="mb-field">
              <span>Quiet start (HH:MM)</span>
              <input type="text" class="input" dir="ltr" bind:value={quietStartDraft} placeholder="22:00" />
            </label>
            <label class="mb-field">
              <span>Quiet end (HH:MM)</span>
              <input type="text" class="input" dir="ltr" bind:value={quietEndDraft} placeholder="08:00" />
            </label>
          {/if}
        </div>
        {#if prefError}<p class="mb-error" use:announceShown={prefError}>{prefError}</p>{/if}
        <div class="mb-pref-actions"><button type="submit" class="btn small">Save preferences</button></div>
      </form>
    </details>
  {/if}
</section>

<style>
  .mb { display: flex; flex-direction: column; gap: var(--sp-4); padding: var(--sp-5); border: 1px solid var(--border); border-radius: var(--radius-l); background: var(--surface); box-shadow: var(--shadow-card); min-inline-size: 0; }
  .mb-head { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--sp-4); flex-wrap: wrap; }
  .mb-title-col { display: flex; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; flex: 1 1 200px; }
  .mb-title-row { display: flex; align-items: center; gap: var(--sp-3); flex-wrap: wrap; }
  .mb-title-row h3 { margin: 0; font-size: var(--fs-l); font-weight: 600; color: var(--text); }
  .mb-meta { margin: 0; display: flex; flex-wrap: wrap; gap: var(--sp-2); font-size: var(--fs-xs); color: var(--text-dim); }
  .mb-head-actions { display: flex; align-items: center; gap: var(--sp-2); flex: none; }
  .mb-error { margin: 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
  .mb-sources { display: flex; flex-wrap: wrap; gap: var(--sp-2); padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); }
  .mb-src { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; padding: var(--sp-1) var(--sp-2); font-size: var(--fs-xs); color: var(--text); min-inline-size: 0; }
  .mb-src-name { font-weight: 500; }
  .mb-src-detail { color: var(--text-dim); overflow-wrap: anywhere; }
  .mb-block { display: flex; flex-direction: column; gap: var(--sp-3); min-inline-size: 0; }
  .mb-sub { margin: 0; display: flex; align-items: baseline; gap: var(--sp-2); font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .mb-count { font-size: var(--fs-s); font-weight: 500; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .mb-quiet { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .mb-degraded { margin: 0; padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); font-size: var(--fs-s); color: var(--warning); overflow-wrap: anywhere; }
  .mb-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--sp-2); }
  .mb-row { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--sp-3); flex-wrap: wrap; padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); min-inline-size: 0; }
  .mb-row-main { display: flex; flex-direction: column; gap: var(--sp-1); flex: 1 1 220px; min-inline-size: 0; }
  .mb-row-top { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; min-inline-size: 0; }
  .mb-row-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); overflow-wrap: anywhere; }
  .mb-row-detail, .mb-row-ev { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; }
  .mb-row-ev { display: flex; flex-wrap: wrap; gap: var(--sp-2); }
  .mb-row-actions { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; margin-inline-start: auto; }
  .mb-fold { border: 1px solid var(--border); border-radius: var(--radius-m); padding: var(--sp-3); background: var(--surface-2); }
  .mb-fold summary { cursor: pointer; font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .mb-fold .mb-list { margin-block-start: var(--sp-3); }
  .mb-pref-form { display: flex; flex-direction: column; gap: var(--sp-3); margin-block-start: var(--sp-3); }
  .mb-pref-note { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .mb-pref-grid { display: flex; flex-wrap: wrap; gap: var(--sp-3); align-items: flex-end; }
  .mb-field { display: flex; flex-direction: column; gap: var(--sp-1); font-size: var(--fs-xs); color: var(--text-dim); flex: 1 1 140px; min-inline-size: 0; }
  .mb-check { display: inline-flex; align-items: center; gap: var(--sp-2); font-size: var(--fs-s); color: var(--text); min-block-size: 32px; }
  .mb-pref-actions { display: flex; justify-content: flex-start; }
  @media (max-width: 640px), (pointer: coarse) {
    .mb { padding: var(--sp-4); }
    .mb button, .mb summary, .mb input { min-block-size: var(--hit-min); }
    .mb-row-actions { margin-inline-start: 0; inline-size: 100%; }
  }
</style>
