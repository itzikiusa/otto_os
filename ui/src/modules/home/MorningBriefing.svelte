<script lang="ts">
  // Home's Catch up: what changed since the last visit, in Home's one row style
  // (HomeRow). Mounted, and its sources read, only while its tab is open. A
  // source is mentioned only when it didn't answer in full.
  import { onDestroy, tick, untrack, type Snippet } from 'svelte';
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
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { liveQuery } from '../../lib/live';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  import { BRIEFING_LIVE, briefingCue } from './briefing/live';
  import { settleReviews } from './briefing/reviewStatus';
  import { QuietReads, settleSource } from './quietReads';
  import HomeFold from './HomeFold.svelte';
  import HomeRow from './HomeRow.svelte';
  import { homeTime } from './homeTime.svelte';
  import { today } from './today.svelte';
  import {
    composeBriefing,
    defaultBriefingPrefs,
    formatBriefingTime,
    readBriefingPrefs,
    writeBriefingPrefs,
    type BriefingCategory,
    type BriefingItem,
    type BriefingPrefs,
    type BriefingSourceId,
    type BriefingTone,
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

  const SNOOZE_MS = 15 * 60_000;
  let rootEl = $state<HTMLElement>();
  let refreshBtn = $state<HTMLButtonElement>();
  let loading = $state(true);
  let busySource = $state<BriefingSourceId | 'all' | ''>('');
  let actionError = $state('');
  let statusNotice = $state('');
  let lastRefreshedAt = $state(0);

  const scope = $derived({ user: auth.me?.id ?? '', workspace: ws.currentId ?? '' });
  const scopeKey = $derived(`${scope.user}:${scope.workspace}`);

  let saved = $state<BriefingPrefs>(defaultBriefingPrefs());
  // Time zone and quiet hours are Home's, shared with Timeline (homeTime).
  const prefs = $derived<BriefingPrefs>({ ...saved, timezone: homeTime.timezone, quietHours: homeTime.quietHours });
  let sinceAt = $state(Date.now() - 24 * 60 * 60 * 1000);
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
    // While pull requests can't be read, not everything is up to date.
    if (ok && !reads.count('prs')) lastRefreshedAt = Date.now();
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
        if (announce) statusNotice = 'Catch up refreshed.';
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
      actionError = statusNotice = '';
      snap = emptySnapshots();
      owed = new Set();
      reads.reset();
      const now = Date.now();
      const loaded = readBriefingPrefs(currentScope, now);
      sinceAt = loaded.lastOpenedAt ?? (now - 24 * 60 * 60 * 1000);
      const stamped: BriefingPrefs = { ...loaded, lastOpenedAt: now };
      saved = stamped;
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
    saved = next;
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

  const reviewScope = $derived(snap.reviews.data.scope);
  const hasUncheckedRepos = $derived(
    Boolean(reviewScope && (reviewScope.checkedPrRepos < reviewScope.totalPrRepos || reviewScope.checkedLocalRepos < reviewScope.totalLocalRepos)),
  );

  const statusWord = (status: string): string =>
    status === 'partial' ? 'Partial' : status === 'stale' ? 'Stale' : status === 'unavailable' ? 'Unavailable' : 'Failed';
  /** Only what a person may have to act on: a source that answered says nothing. */
  const unsettledSources = $derived(briefing.sources.filter((s) => s.status !== 'ok' && s.status !== 'disabled'));

  const ICONS: Record<BriefingCategory, IconName> = {
    approval: 'shield', waiting: 'terminal', review: 'pr', build: 'pipeline', incident: 'warning',
    routine: 'clock', receipt: 'send', insight: 'gauge', completed: 'check', usage: 'chart',
  };
  const toneOf = (tone: BriefingTone) => (tone === 'bad' ? 'danger' : tone === 'warn' ? 'warning' : tone === 'ok' ? 'success' : '') as 'danger' | 'warning' | 'success' | '';
</script>

{#snippet row(item: BriefingItem, buttons: Snippet<[BriefingItem]>, until = 0)}
  <HomeRow icon={ICONS[item.category]} tone={toneOf(item.tone)} says={item.badge} title={item.title} onclick={() => void reviewItem(item)}>
    {#snippet marks()}
      {#if until}<Badge tone="neutral" label={'Until ' + formatBriefingTime(until, prefs.timezone)} />{/if}
      {#if item.sinceLastVisit && item.group === 'actionable'}<Badge tone="info" label="New" />{/if}
      {#if item.stale}<Badge tone="warn" label="Stale" />{/if}
    {/snippet}
    {#snippet sub()}
      <span class="mb-text" dir="auto">{item.detail}</span>
      {#if item.group !== 'usage'}
        <span class="mb-text">{item.evidence}{item.at ? `, ${formatBriefingTime(item.at, prefs.timezone)}` : ''}</span>
      {/if}
    {/snippet}
    {#snippet actions()}{@render buttons(item)}{/snippet}
  </HomeRow>
{/snippet}
{#snippet review(item: BriefingItem)}
  <button type="button" class="btn small ghost" title="Snooze 15 min" aria-label={'Snooze ' + item.title + ' for 15 minutes'} onclick={() => void snoozeItem(item)}>Snooze</button>
  <button type="button" class="btn small ghost" aria-label={'Dismiss ' + item.title} onclick={() => void dismissItem(item)}>Dismiss</button>
  <button type="button" class="btn small" data-briefing-action="review" aria-label={'Review ' + item.title} onclick={() => void reviewItem(item)}>Review</button>
{/snippet}
{#snippet openUsage(item: BriefingItem)}
  <button type="button" class="btn small" aria-label={'Open Usage for ' + item.title} onclick={() => void reviewItem(item)}>Open Usage</button>
{/snippet}
{#snippet inspect(item: BriefingItem)}
  <button type="button" class="btn small" aria-label={'Inspect ' + item.title} onclick={() => void reviewItem(item)}>Inspect</button>
{/snippet}
{#snippet showNow(item: BriefingItem)}
  <button type="button" class="btn small" aria-label={'Show ' + item.title + ' now'} onclick={() => void restoreSnoozed(item)}>Show now</button>
{/snippet}
{#snippet restore(item: BriefingItem)}
  <button type="button" class="btn small" aria-label={'Restore ' + item.title} onclick={() => void restoreDismissed(item)}>Restore</button>
{/snippet}

<section bind:this={rootEl} class="mb" data-card="briefing" data-testid="morning-briefing" aria-labelledby="briefing-heading">
  <header class="mb-head">
    <div class="mb-when">
      <h3 id="briefing-heading">Since {formatBriefingTime(sinceAt, prefs.timezone)}</h3>
      <p>{prefs.timezone}{lastRefreshedAt ? `, updated ${formatBriefingTime(lastRefreshedAt, prefs.timezone)}` : ''}</p>
      {#if briefing.inQuietHours}<Badge tone="info" label="Quiet hours" />{/if}
    </div>
    <button bind:this={refreshBtn} type="button" class="btn small ghost" disabled={busySource === 'all'} onclick={() => void loadAll(true)}>
      <Icon name="refresh" size={12} />{busySource === 'all' ? 'Refreshing…' : 'Refresh'}
    </button>
  </header>

  <p class="sr-only" role="status">{statusNotice}</p>
  {#if actionError}<p class="mb-error" use:announceShown={actionError}>{actionError}</p>{/if}

  {#if loading && !lastRefreshedAt}
    <LoadState what="what changed" variant="compact" loading empty />
  {:else}
    {#if unsettledSources.length}
      <div class="mb-sources" role="region" aria-label="Catch up sources">
        {#each unsettledSources as src (src.id)}
          <div class="mb-src" data-briefing-source={src.id} data-status={src.status}>
            <Badge tone={src.status === 'error' ? 'bad' : 'warn'} label={`${src.label}: ${statusWord(src.status)}`} />
            {#if src.status === 'partial'}
              {#if src.detail}<span class="mb-text" dir="auto">{src.detail}</span>{/if}
              {#if src.id === 'reviews'}
                {#if hasUncheckedRepos}
                  <button type="button" class="btn small ghost" disabled={busySource === 'all' || busySource === 'reviews'} onclick={() => void retrySource('reviews', true)}>
                    {busySource === 'reviews' ? 'Checking…' : 'Check all repos'}
                  </button>
                {/if}
                <button type="button" class="btn small ghost" onclick={() => router.go('git')}>Open Git</button>
              {/if}
            {:else if src.retryable}
              <LoadState
                variant="compact"
                what={src.label}
                loading={busySource === src.id}
                error={src.detail || `${src.label} is ${src.status}.`}
                empty={false}
                onretry={() => void retrySource(src.id)}
              />
            {:else if src.detail}
              <span class="mb-text" dir="auto">{src.detail}</span>
            {/if}
          </div>
        {/each}
      </div>
    {/if}

    <div data-briefing-section="actionable">
      <h4>Needs review{briefing.actionable.length ? ` (${briefing.actionable.length})` : ''}</h4>
      {#if briefing.actionable.length === 0}
        {#if briefing.cleanSlate}
          <p class="mb-quiet">Nothing unresolved needs your review in this workspace.</p>
        {:else}
          <p class="mb-quiet mb-degraded" data-testid="briefing-incomplete-note">
            Nothing to review in what was checked, but not every source answered in full. Retry the sources above before you count on it.
          </p>
        {/if}
      {:else}
        <ul>
          {#each briefing.actionable as item (item.id)}
            <li data-briefing-item={item.id}>{@render row(item, review)}</li>
          {/each}
        </ul>
      {/if}
    </div>

    {#if briefing.completed.length > 0}
      <div data-briefing-section="completed">
        <HomeFold title="Completed and resolved ({briefing.completed.length})">
          <ul>
            {#each briefing.completed as item (item.id)}
              <li data-briefing-completed={item.id}>{@render row(item, inspect)}</li>
            {/each}
          </ul>
        </HomeFold>
      </div>
    {/if}

    {#if briefing.usage.length > 0}
      <div data-briefing-section="usage">
        <HomeFold title="Remaining usage and quota ({briefing.usage.length})">
          <ul>
            {#each briefing.usage as u (u.id)}
              <li data-briefing-usage={u.id}>{@render row(u, openUsage)}</li>
            {/each}
          </ul>
        </HomeFold>
      </div>
    {/if}

    {#if briefing.snoozed.length > 0 || briefing.dismissed.length > 0}
      <div data-briefing-section="triage">
        <HomeFold title="Snoozed and dismissed ({briefing.snoozed.length + briefing.dismissed.length})">
          <ul>
            {#each briefing.snoozed as held (held.item.id)}
              <li data-briefing-snoozed={held.item.id}>{@render row(held.item, showNow, held.until)}</li>
            {/each}
            {#each briefing.dismissed as item (item.id)}
              <li data-briefing-dismissed={item.id}>{@render row(item, restore)}</li>
            {/each}
          </ul>
        </HomeFold>
      </div>
    {/if}
  {/if}
</section>

<style>
  .mb { display: flex; flex-direction: column; gap: var(--sp-6); min-inline-size: 0; }
  .mb-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-4); flex-wrap: wrap; }
  .mb-when { display: flex; align-items: baseline; flex-wrap: wrap; gap: var(--sp-2) var(--sp-4); min-inline-size: 0; }
  h3, h4 { margin: 0; font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .mb-when p { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .mb-error { margin: 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
  .mb-sources { display: flex; flex-direction: column; gap: var(--sp-3); }
  .mb-src { display: flex; align-items: center; gap: var(--sp-3); flex-wrap: wrap; font-size: var(--fs-s); color: var(--text-dim); min-inline-size: 0; }
  .mb-text { min-inline-size: 0; overflow-wrap: anywhere; }
  .mb-quiet { margin: 0; padding-block: var(--sp-5); font-size: var(--fs-m); color: var(--text-dim); }
  .mb-degraded { color: var(--warning); overflow-wrap: anywhere; }
  ul { list-style: none; margin: 0; padding: 0; }
  @media (max-width: 640px), (pointer: coarse) {
    .mb button { min-block-size: 44px; }
  }
</style>
