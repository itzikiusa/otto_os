<script lang="ts">
  import { registry } from '../../lib/commands.svelte';
  import { plural } from '../../lib/plural';
  // Local working-tree review panel: diff against a chosen base branch, run
  // the configured review agents, show findings with checkboxes, and hand
  // selected findings off to a new agent session.
  import { onDestroy, untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { runStatus } from '../../lib/status';
  import { api, ApiError } from '../../lib/api/client';
  import { git } from '../../lib/stores/git.svelte';
  import type { Review, ReviewComment, RefsResp, RepoReviewConfigResp, Session } from '../../lib/api/types';
  import ReviewConfigModal from './ReviewConfigModal.svelte';
  import { repoReviewConfigBadge } from './gitUiHelpers';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { rel } from '../../lib/stores/now.svelte';
  import ReviewAgents from './ReviewAgents.svelte';
  import ReviewIncomplete from './ReviewIncomplete.svelte';
  import FindingsBoard from './FindingsBoard.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import { agentProviders } from '../../lib/providers';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { reviewBus } from '../../lib/events.svelte';
  import { appLive } from '../../lib/live';
  import { usePageActive } from '../../lib/pageActive.svelte'; import { watchPageActive } from '../../lib/pagePoll.svelte'; const isPageActive = usePageActive();
  import { routeReviewId } from './deepLink';
  import { summaryFallback, summaryFallbackSentence, summaryFallbackTitle } from './reviewFallback';
  import { buildBranchOptions, pickDefaultBase } from './localReviewRefs';
  import { dedupeComments, dedupeReviews, resolveRepoOwnership, selectActiveLocalReview, upsertReviewInHistory } from './reviewRepoBinding';

  interface Props { repoId: string; }
  let { repoId }: Props = $props();

  let refs = $state.raw<RefsResp | null>(null);
  let refsLoading = $state(true);
  let selectedBase = $state('');
  let review = $state.raw<Review | null>(null);
  let history = $state.raw<Review[]>([]);
  let reviewLoading = $state(true);
  let starting = $state(false);
  let cancelling = $state(false);
  let pollTimer: ReturnType<typeof setTimeout> | null = null;
  let alive = true;
  let disposed = false;
  let refsGen = 0, reviewGen = 0, pinnedGen = 0;
  onDestroy(() => {
    disposed = true;
    alive = false;
    refsGen++; reviewGen++; pinnedGen++;
    if (pollTimer !== null) { clearTimeout(pollTimer); pollTimer = null; }
    if (pinnedTimer !== null) { clearTimeout(pinnedTimer); pinnedTimer = null; }
  });
  let pollCount = $state(0);
  const MAX_POLLS = 90;
  let historyExpanded: Record<number, boolean> = $state.raw({});
  let checked: Record<string, boolean> = $state.raw({});
  let showConfig = $state(false);
  let repoCfg = $state.raw<RepoReviewConfigResp | null>(null);
  const repoCfgBadge = $derived(repoReviewConfigBadge(repoCfg));
  const ownership = $derived(resolveRepoOwnership(repoId, git.allRepos, git.repos, review?.repo_id ?? null));
  const uniqueComments = $derived(dedupeComments(review?.comments ?? []));
  const checkedIds = $derived(uniqueComments.filter((c) => !!checked[c.id]).map((c) => c.id));
  const pastRuns = $derived(review ? history.filter((r) => r.id !== review?.id) : history);

  // ---------------------------------------------------------------------------
  // Deep link to ONE review (S20-301): `#/git/<repo>/review/<review_id>`.
  // That review is shown read-only on its own instead of the clean-slate panel
  // where past findings hid in "Past reviews".
  // ---------------------------------------------------------------------------
  const focusId = $derived(routeReviewId(router.parts, repoId));
  let pinned = $state.raw<Review | null>(null);
  const pinnedOwnership = $derived(resolveRepoOwnership(repoId, git.allRepos, git.repos, pinned?.repo_id ?? null));
  let pinnedLoading = $state(false);
  let pinnedError = $state<string | null>(null);
  let pinnedTimer: ReturnType<typeof setTimeout> | null = null;
  function clearPinnedTimer(): void { if (pinnedTimer !== null) { clearTimeout(pinnedTimer); pinnedTimer = null; } }
  $effect(() => {
    const id = focusId;
    pinned = null; pinnedError = null; pinnedGen++;
    clearPinnedTimer();
    if (id) void loadPinned(id);
    return () => { pinnedGen++; clearPinnedTimer(); };
  });

  async function loadPinned(id: string, silent = false): Promise<void> {
    const gen = ++pinnedGen;
    clearPinnedTimer();
    if (!silent) pinnedLoading = true;
    try {
      const r = await api.get<Review>(`/reviews/${encodeURIComponent(id)}`);
      if (gen !== pinnedGen || focusId !== id || disposed) return;
      pinned = r;
      if (r.status === 'running' && isPageActive()) {
        pinnedTimer = setTimeout(() => { if (!disposed && gen === pinnedGen && focusId === id) void loadPinned(id, true); }, appLive.connected() ? 10_000 : 2500);
      }
    } catch (e) {
      if (gen === pinnedGen && focusId === id && !disposed && !silent) pinnedError = e instanceof ApiError && e.status === 404 ? 'This review no longer exists.' : loadErrorText(e);
    } finally {
      if (gen === pinnedGen && focusId === id && !disposed && !silent) pinnedLoading = false;
    }
  }

  /** Leave the linked review for the normal local-review panel. */
  function closePinned(): void { router.go(`git/${encodeURIComponent(repoId)}/review`); }

  // Reviewer providers from the live registry (built-ins + custom, e.g. grok).
  const PROVIDER_OPTIONS = $derived(agentProviders());

  // ---------------------------------------------------------------------------
  // Load refs once on mount, and try to load an existing local review
  // ---------------------------------------------------------------------------
  $effect(() => {
    const rid = repoId;
    alive = true;
    starting = false;
    cancelling = false;
    refs = null; selectedBase = ''; review = null; history = []; checked = {}; historyExpanded = {};
    void loadRefs(rid);
    void loadExisting(rid);
    repoCfg = null;
    void api.get<RepoReviewConfigResp>(`/repos/${encodeURIComponent(rid)}/review-config`).then((r) => { if (alive && !disposed && rid === repoId) repoCfg = r; }).catch(() => {});
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      alive = false;
      refsGen++;
      reviewGen++;
      if (pollTimer !== null) {
        clearTimeout(pollTimer);
        pollTimer = null;
      }
      document.removeEventListener('visibilitychange', onVisibility);
    };
  });

  function pausePolls(): void { if (pollTimer !== null) clearTimeout(pollTimer); pollTimer = null; clearPinnedTimer(); }
  function resumePolls(): void { if (review?.status === 'running') void poll(true); if (pinned?.status === 'running' && focusId === pinned.id) void loadPinned(pinned.id, true); }
  function onVisibility(): void { if (document.hidden || !isPageActive()) pausePolls(); else resumePolls(); }
  watchPageActive(isPageActive, pausePolls, resumePolls);

  // `review_changed` for the running local review re-reads it at once (the
  // shared review runner emits it per agent step), so the timer chain below
  // is only a safety net while the event socket is up.
  $effect(() => {
    void reviewBus.tick;
    const evId = reviewBus.reviewId;
    if (!evId) return;
    const cur = untrack(() => review);
    if (cur && cur.id === evId) void poll(true);
    const p = untrack(() => pinned);
    if (p && p.id === evId && p.status === 'running') void loadPinned(p.id, true);
  });

  /** Why the base-branch list or the review history failed to load — shown
   *  inline with Retry (a silent failure left an empty "Compare to" select). */
  let refsError = $state<string | null>(null);
  let historyError = $state<string | null>(null);

  async function loadRefs(rid: string): Promise<void> {
    const gen = ++refsGen;
    refsLoading = true;
    refsError = null;
    try {
      const read = await git.refs(rid);
      if (disposed || !alive || gen !== refsGen || rid !== repoId) return;
      if (read.error !== null) throw read.error;
      refs = read.refs;
      selectedBase = pickDefaultBase(refs, allBranches);
    } catch (e) {
      if (disposed || !alive || gen !== refsGen || rid !== repoId) return;
      refsError = loadErrorText(e);
    } finally {
      if (!disposed && alive && gen === refsGen && rid === repoId) refsLoading = false;
    }
  }

  async function loadExisting(rid: string): Promise<void> {
    const gen = ++reviewGen;
    reviewLoading = true;
    historyError = null;
    try {
      const runs = await api.get<Review[]>(`/repos/${encodeURIComponent(rid)}/local-reviews`);
      if (disposed || !alive || gen !== reviewGen || rid !== repoId) return;
      const deduped = typeof dedupeReviews === 'function' ? dedupeReviews(runs) : runs;
      history = deduped;
      // Only a still-running review is re-adopted so in-flight runs survive switching away and back.
      const running = typeof selectActiveLocalReview === 'function' ? selectActiveLocalReview(deduped) : (deduped.find((r) => r.status === 'running') ?? null);
      if (running) { review = running; schedulePoll(); } else { review = null; }
    } catch (e) {
      if (disposed || !alive || gen !== reviewGen || rid !== repoId) return;
      if (e instanceof ApiError && e.status === 404) {
        review = null;
        history = [];
      } else {
        historyError = loadErrorText(e);
      }
    } finally {
      if (!disposed && alive && gen === reviewGen && rid === repoId) reviewLoading = false;
    }
  }

  function initChecked(comments: ReviewComment[]): void {
    const next: Record<string, boolean> = {};
    const list = typeof dedupeComments === 'function' ? dedupeComments(comments) : comments;
    for (const c of list) {
      // Default: check all non-declined comments.
      next[c.id] = c.state !== 'declined';
    }
    checked = next;
  }

  function schedulePoll(): void {
    if (!alive || disposed) return;
    if (pollTimer !== null) clearTimeout(pollTimer);
    pollTimer = null;
    if ((typeof document !== 'undefined' && document.hidden) || !isPageActive()) return;
    pollTimer = setTimeout(() => void poll(), appLive.connected() ? 10_000 : 2000);
  }

  // A child <ReviewAgents> retried one agent: adopt the refreshed review and
  // resume polling so we keep tracking the re-run.
  function onAgentRetried(r: Review): void {
    if (disposed || !alive || (r.repo_id && r.repo_id !== repoId)) return;
    reviewGen++;
    review = r;
    history = upsertReviewInHistory(history, r);
    pollCount = 0;
    schedulePoll();
  }

  /** Re-read the running review. `fromBus` (an event or a re-shown window)
   *  doesn't count toward the fallback budget. */
  async function poll(fromBus = false): Promise<void> {
    const rid = repoId;
    const gen = typeof reviewGen === 'number' ? reviewGen : 0;
    const stale = () =>
      !alive ||
      (typeof disposed !== 'undefined' && disposed) ||
      rid !== repoId ||
      (typeof reviewGen === 'number' && gen !== reviewGen);
    if (stale()) return;
    // Only the TIMER safety net has a budget. A bus/visibility poll is proof
    // the review is alive: it always re-reads and resets the budget — gating
    // it too froze the panel (and re-toasted) on every event after 15 min.
    if (fromBus) {
      pollCount = 0;
    } else if (++pollCount > MAX_POLLS) {
      if (!budgetWarned) {
        budgetWarned = true;
        toasts.warn('Review is taking too long', 'Still running — it refreshes on its next update, or refresh manually.');
      }
      return;
    }
    try {
      const r = await api.get<Review>(`/repos/${encodeURIComponent(rid)}/local-review`);
      if (stale()) return;
      review = r;
      history = typeof upsertReviewInHistory === 'function' ? upsertReviewInHistory(history, r) : [r, ...history.filter((x) => x.id !== r.id)];
      if (r.status === 'running') {
        schedulePoll();
      } else {
        pollCount = 0;
        if (r.status === 'done') initChecked(r.comments);
      }
    } catch {
      if (!stale()) schedulePoll();
    }
  }

  /** The over-budget toast fires once per review, not once per event. */
  let budgetWarned = false;

  async function startReview(): Promise<void> {
    if (!selectedBase) {
      toasts.warn('Select a base branch first');
      return;
    }
    const rid = repoId;
    const gen = ++reviewGen;
    if (pollTimer !== null) clearTimeout(pollTimer);
    starting = true;
    pollCount = 0;
    budgetWarned = false;
    checked = {};
    try {
      const newRun = await api.post<Review>(`/repos/${encodeURIComponent(rid)}/local-review`, { base: selectedBase });
      if (disposed || !alive || gen !== reviewGen || rid !== repoId) return;
      review = newRun;
      history = typeof upsertReviewInHistory === 'function' ? upsertReviewInHistory(history, newRun) : [newRun, ...history.filter((x) => x.id !== newRun.id)];
      if (review.status === 'running') schedulePoll();
      if (review.status === 'done') initChecked(review.comments);
    } catch (e) {
      if (!disposed && alive && gen === reviewGen && rid === repoId) toastError('Couldn’t start review', e);
    } finally {
      if (!disposed && gen === reviewGen) starting = false;
    }
  }

  async function cancelReview(): Promise<void> {
    if (cancelling || !review || review.status !== 'running') return;
    const rid = repoId;
    const targetReviewId = review.id;
    const gen = ++reviewGen;
    if (pollTimer !== null) clearTimeout(pollTimer);
    cancelling = true;
    try {
      const updated = await api.post<Review>(`/reviews/${encodeURIComponent(targetReviewId)}/cancel`, {});
      if (disposed || !alive || gen !== reviewGen || rid !== repoId) return;
      reviewGen++;
      review = updated;
      history = upsertReviewInHistory(history, updated);
      toasts.info('Review stopped');
    } catch (e) {
      if (!disposed && alive && rid === repoId) toastError('Couldn’t stop the review', e);
    } finally {
      if (!disposed && alive && rid === repoId) {
        cancelling = false;
        if (review?.status === 'running') schedulePoll();
      }
    }
  }

  const draftedBy = $derived.by(() => {
    const ag = review?.agents ?? [];
    if (ag.length === 0) return null;
    const summ = ag[ag.length - 1];
    const reviewers = ag.length > 1 ? ag.slice(0, -1) : ag;
    const lenses = [...new Set(reviewers.map((a) => a.lens ?? a.name).filter((n) => n.trim() !== ''))];
    return { provider: summ.provider, model: summ.model, lenses };
  });

  // ---------------------------------------------------------------------------
  // Select all / none helpers
  // ---------------------------------------------------------------------------

  function allComments(): ReviewComment[] { return uniqueComments; }
  function selectAll(): void {
    const next: Record<string, boolean> = {};
    for (const c of allComments()) next[c.id] = true;
    checked = next;
  }
  function selectNone(): void {
    const next: Record<string, boolean> = {};
    for (const c of allComments()) next[c.id] = false;
    checked = next;
  }

  const allSelected = $derived.by(() => {
    const cs = allComments();
    return cs.length > 0 && cs.every((c) => checked[c.id]);
  });

  const noneSelected = $derived.by(() => {
    return allComments().every((c) => !checked[c.id]);
  });

  // ---------------------------------------------------------------------------
  // Handoff to agent
  // ---------------------------------------------------------------------------

  function openHandoffMenu(e: MouseEvent): void {
    if (checkedIds.length === 0) {
      toasts.warn('Select at least one finding to hand off');
      return;
    }
    ctxMenu.show(
      e,
      PROVIDER_OPTIONS.map((p) => ({
        label: p,
        action: () => void handoff(p),
      })),
    );
  }

  async function handoff(provider: string): Promise<void> {
    if (!review) return;
    const ids = [...checkedIds];
    if (ids.length === 0) { toasts.warn('Select at least one finding to hand off'); return; }
    const targetRepoId = repoId, targetReviewId = review.id, gen = reviewGen;
    try {
      const session = await api.post<Session>(`/reviews/${encodeURIComponent(targetReviewId)}/handoff`, { provider, comment_ids: ids });
      if (disposed || !alive || gen !== reviewGen || repoId !== targetRepoId || review?.id !== targetReviewId) {
        toasts.info(`Handed ${plural(ids.length, 'finding')} to ${provider}`, 'Started for the previous repository.');
        return;
      }
      ws.addSession(session);
      toasts.success(`Handed ${plural(ids.length, 'finding')} to ${provider}`);
    } catch (e) { if (!disposed && alive && repoId === targetRepoId) toastError('Couldn’t hand off the review', e); }
  }

  const timeAgo = (iso: string): string => rel(iso);
  function toggleHistoryRun(idx: number): void { historyExpanded = { ...historyExpanded, [idx]: !historyExpanded[idx] }; }
  const allBranches = $derived(buildBranchOptions(refs));
  $effect(() => registry.register(`local-review:${repoId}`, reviewLoading || focusId ? [] : [
    review?.status === 'running'
      ? { id: `local-review.stop.${repoId}`, title: 'Stop local review', group: 'Git', keywords: 'review findings changes', disabled: cancelling, run: cancelReview }
      : { id: `local-review.start.${repoId}`, title: 'Send local changes to review agents', group: 'Git', keywords: 'review findings changes', disabled: starting || !selectedBase || refsLoading, run: startReview },
  ]));
</script>

<div class="lrp">
  {#if focusId}
    <!-- One linked review, read-only (S20-301). -->
    <section class="lrp-pinned" data-testid="linked-review" aria-label="Linked review">
      <header class="lrp-pinned-head">
        <div class="lrp-pinned-title">
          <h3>Review findings</h3>
          <p class="dim">A review linked from another page · read-only</p>
        </div>
        <button type="button" class="btn small" onclick={closePinned}>Show local reviews</button>
      </header>
      {#if pinnedLoading && !pinned}
        <Skeleton rows={3} height={36} label="the linked review" />
      {:else if pinnedError}
        <LoadState what="the review" error={pinnedError} empty onretry={() => focusId && void loadPinned(focusId)} />
      {:else if pinned}
        <p class="lrp-pinned-meta dim">
          <StatusBadge status={runStatus(pinned.status)} />
          <span>{timeAgo(pinned.created_at)}</span>
          {#if pinned.summary_fallback}<span title={summaryFallbackTitle(summaryFallback(pinned.agents), 'these findings')}>· findings ranked mechanically ({summaryFallback(pinned.agents).provider} summary not used)</span>{/if}
        </p>
        {#if pinned.status === 'running'}
          <p class="dim">This review is still running — findings appear here automatically when it finishes.</p>
        {:else}
          <FindingsBoard reviewId={pinned.id} {repoId} workspaceId={pinnedOwnership.workspaceId ?? ''} readOnly />
        {/if}
      {/if}
    </section>
  {:else}
  <!-- Base selector + run button -->
  <div class="lrp-toolbar">
    <label class="lrp-label" for="lrp-base">Compare to</label>
    {#if refsLoading}
      <div class="lrp-select-loading"><Skeleton rows={1} height={28} label="branches" /></div>
    {:else if refsError}
      <LoadState what="branches" error={refsError} empty variant="compact" onretry={() => void loadRefs(repoId)} />
    {:else}
      <select id="lrp-base" class="lrp-select" bind:value={selectedBase} disabled={starting}>
        {#each allBranches as b (b.value)}
          <option value={b.value}>{b.label}</option>
        {/each}
        {#if allBranches.length === 0}
          <option value="">No branches found</option>
        {/if}
      </select>
    {/if}
    <!-- The view's one primary until a finished review offers "Send to agent". -->
    <button
      class="btn small"
      class:primary={review?.status !== 'done'}
      disabled={starting || review?.status === 'running' || !selectedBase || refsLoading}
      onclick={startReview}
    >
      {#if starting}
        <span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span> Starting…
      {:else}
        <Icon name="zap" size={12} />
        {review?.status === 'done' ? 'Review again' : 'Review changes'}
      {/if}
    </button>
    <button class="btn small ghost lrp-cfg-btn" onclick={() => (showConfig = true)}>
      <Icon name="gear" size={12} /> Configure agents…
      {#if repoCfgBadge !== ''}
        <span class="chip lrp-cfg-chip" title="This repository has its own review config">{repoCfgBadge}</span>
      {/if}
    </button>
  </div>

  <!-- Body -->
  {#if reviewLoading}
    <Skeleton rows={4} height={36} label="local reviews" />
  {:else if historyError && !review}
    <LoadState what="past local reviews" error={historyError} empty onretry={() => void loadExisting(repoId)} />
  {:else if !review}
    {#if pastRuns.length > 0}
      <p class="lrp-idle-note"><strong>No active review.</strong> Review your current changes, or inspect an earlier run below.</p>
    {:else}
      <EmptyState icon="zap" title="No active review" body="Use Review changes to run review agents on your uncommitted work." />
    {/if}
  {:else if review.status === 'running'}
    <div class="lrp-running-header">
      <span class="spinner" style="--spinner-size: 18px" aria-hidden="true"></span>
      <span class="lrp-running-title">Reviewing…</span>
      <span class="grow"></span>
      <button
        class="btn small ghost"
        disabled={cancelling}
        onclick={cancelReview}
        data-testid="local-review-cancel"
      >
        <Icon name="stop" size={12} /> {cancelling ? 'Stopping…' : 'Stop review'}
      </button>
    </div>
    {#if review.agents && review.agents.length > 0}
      <ReviewAgents {review} view="running" workspaceId={ownership.workspaceId ?? ''} onretried={onAgentRetried} />
    {:else}
      <p class="dim" style="font-size: var(--fs-s);padding:8px 0">Agents starting…</p>
    {/if}
  {:else if review.status === 'cancelled'}
    <div class="lrp-error card" data-testid="local-review-cancelled">
      <Icon name="x" size={14} />
      <span class="lrp-error-msg">Review canceled.</span>
      <button class="btn small" disabled={starting} onclick={startReview}>
        {starting ? 'Starting…' : 'Run again'}
      </button>
    </div>
  {:else if review.status === 'error'}
    <ReviewIncomplete {review} />
    <div class="lrp-retry">
      <button class="btn small" disabled={starting} onclick={startReview}>
        {starting ? 'Starting…' : 'Try again'}<!-- ui-guards: allow — re-runs the review (an action), not a failed load -->
      </button>
    </div>
  {:else}
    <!-- done -->
    {#if review.summary_fallback}
      <p class="lrp-fallback-note dim" title={summaryFallbackTitle(summaryFallback(review.agents), 'these findings')}>
        <Icon name="warning" size={12} /> {summaryFallbackSentence(summaryFallback(review.agents))}</p>
    {/if}
    <div class="lrp-findings-section">
      <h3 class="lrp-findings-title">Findings</h3>
      <FindingsBoard reviewId={review.id} {repoId} workspaceId={ownership.workspaceId ?? ''} actionsDisabled={!ownership.verified} actionsDisabledReason={ownership.reason} />
    </div>

    <!-- Per-agent breakdown: open each agent's session + its own findings,
         shared with the PR review (same Open / Retry). -->
    {#if review.agents.length > 1}
      <ReviewAgents {review} view="done" workspaceId={ownership.workspaceId ?? ''} onretried={onAgentRetried} />
    {/if}
    {#if uniqueComments.length === 0}
      <p class="dim" style="font-size: var(--fs-s); padding: 16px 0">
        No findings — your changes look clean vs <strong>{selectedBase || 'base'}</strong>.
      </p>
    {:else}
      {#if draftedBy}
        <p class="lrp-attrib dim">
          <ProviderIcon provider={draftedBy.provider} size={12} />
          <span>
            Drafted by Otto’s review ({draftedBy.provider}{draftedBy.model ? ` · ${draftedBy.model}` : ''}){draftedBy.lenses.length > 0 ? ` from ${draftedBy.lenses.join(', ')}` : ''}. Select findings to hand off to an agent.
          </span>
        </p>
      {/if}
      <div class="lrp-findings-header">
        <span class="lrp-findings-count">{plural(uniqueComments.length, 'finding')}</span>
        <div class="lrp-sel-btns">
          <button class="btn small ghost" onclick={selectAll} disabled={allSelected}>Select all</button>
          <button class="btn small ghost" onclick={selectNone} disabled={noneSelected}>None</button>
        </div>
      </div>

      <div class="lrp-list">
        {#each uniqueComments as c (c.id)}
          <div class="lrp-comment card">
            <input
              id="lrp-chk-{c.id}"
              type="checkbox"
              class="lrp-chk"
              aria-label={`Select ${c.severity} finding: ${c.body}`}
              checked={!!checked[c.id]}
              onchange={(e) => { checked = { ...checked, [c.id]: (e.target as HTMLInputElement).checked }; }}
            />
            <div class="lrp-comment-body">
              <label class="lrp-comment-head lrp-comment-head-toggle" for="lrp-chk-{c.id}">
                <span class="severity-chip sev-{c.severity}">{c.severity}</span>
                {#if c.path !== null}
                  <span class="mono lrp-loc">{c.path}{c.line !== null ? `:${c.line}` : ''}</span>
                {/if}
              </label>
              <p class="lrp-comment-text">{c.body}</p>
            </div>
          </div>
        {/each}
      </div>

      <!-- Bottom handoff bar -->
      <div class="lrp-handoff-bar">
        <span class="dim" style="font-size: var(--fs-s)">{checkedIds.length} of {uniqueComments.length} selected</span>
        <button
          class="btn primary"
          disabled={checkedIds.length === 0}
          onclick={openHandoffMenu}
        >
          Send to agent ({checkedIds.length}) <Icon name="chevronDown" size={14} />
        </button>
      </div>
    {/if}
  {/if}

  <!-- Past local reviews history: all stored runs except the active one -->
  {#if pastRuns.length > 0}
    {@const headerOpen = !!historyExpanded['_header' as unknown as number]}
    <div class="lrp-history">
      <button
        class="lrp-history-toggle"
        onclick={() => { historyExpanded = { ...historyExpanded, ['_header' as unknown as number]: !headerOpen }; }}
        aria-expanded={headerOpen}
      >
        <Icon name={headerOpen ? 'chevronDown' : 'chevronRight'} size={12} /> Past reviews ({pastRuns.length})
      </button>
      {#if headerOpen}
        <div class="lrp-history-list">
          {#each pastRuns as run, i (run.id)}
            {@const isOpen = !!historyExpanded[i]}
            <div class="lrp-history-run card">
              <button
                class="lrp-history-run-header"
                onclick={() => toggleHistoryRun(i)}
                aria-expanded={isOpen}
              >
                <span class="dim" style="font-size: var(--fs-xs)">{timeAgo(run.created_at)}</span>
                <StatusBadge status={runStatus(run.status)} />
                {#if run.agents && run.agents.length > 0}
                  <span class="dim" style="font-size:var(--fs-xs)">{run.agents.filter(a => a.status === 'done').length}/{run.agents.length} agents</span>
                {/if}
                <span class="dim" style="font-size:var(--fs-xs)">{plural(run.comments.length, 'finding')}</span>
                <span class="grow"></span>
                <span class="dim" aria-hidden="true"><Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} /></span>
              </button>
              {#if isOpen}
                <div class="lrp-history-run-body">
                  {#if run.comments.length === 0}
                    <p class="dim" style="font-size: var(--fs-xs);padding:4px 0">No findings for this run.</p>
                  {:else}
                    {#each run.comments as c (c.id)}
                      <div class="lrp-comment card lrp-history-comment">
                        <div class="lrp-comment-body">
                          <div class="lrp-comment-head">
                            <span class="severity-chip sev-{c.severity}">{c.severity}</span>
                            {#if c.path !== null}
                              <span class="mono lrp-loc">{c.path}{c.line !== null ? `:${c.line}` : ''}</span>
                            {/if}
                          </div>
                          <p class="lrp-comment-text">{c.body}</p>
                        </div>
                      </div>
                    {/each}
                  {/if}
                </div>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
  {/if}
</div>

{#if showConfig}
  <ReviewConfigModal {repoId} onclose={() => (showConfig = false)} onupdated={(rc) => (repoCfg = rc)} />
{/if}

<style>
  .lrp-pinned { display: flex; flex-direction: column; gap: 8px; }
  .lrp-pinned-head {
    display: flex;
    align-items: flex-start;
    gap: 12px;
    padding-bottom: 8px;
    border-block-end: 1px solid var(--separator);
  }
  .lrp-pinned-title { flex: 1; min-width: 0; }
  .lrp-pinned-title h3 { margin: 0; font-size: var(--fs-m); }
  .lrp-pinned-title p { margin: 2px 0 0; font-size: var(--fs-s); overflow-wrap: anywhere; }
  .lrp-pinned-meta { display: flex; align-items: center; gap: 6px; margin: 0; font-size: var(--fs-s); }
  .lrp-idle-note { margin: 4px 0; color: var(--text-dim); font-size: var(--fs-s); line-height: 1.5; }
  .lrp-idle-note strong { color: var(--text); font-weight: 500; }
  .lrp {
    padding: 12px 0 32px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .lrp-fallback-note {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 8px 0 0;
    font-size: var(--fs-s);
  }
  .lrp-fallback-note > :global(svg) {
    color: var(--warning);
    flex-shrink: 0;
  }

  /* Findings workflow board section */
  .lrp-findings-section {
    margin: 4px 0 8px;
    padding-top: 10px;
    border-top: 1px solid var(--border);
  }
  .lrp-findings-title {
    font-size: var(--fs-s);
    font-weight: 600;
    margin: 0 0 4px;
  }

  /* Toolbar */
  .lrp-toolbar {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    padding-bottom: 8px;
    border-bottom: 1px solid var(--border);
    margin-bottom: 4px;
  }
  .lrp-label {
    font-size: var(--fs-s);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .lrp-select {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 4px 8px;
    min-width: 180px;
    max-width: 260px;
  }
  .lrp-select-loading {
    width: 200px;
    max-width: 100%;
  }
  .lrp-cfg-btn { margin-inline-start: auto; }
  .lrp-cfg-chip { margin-inline-start: 6px; max-width: 140px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

  /* Running */
  .lrp-running-header {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px 0 8px;
  }
  .lrp-running-title {
    font-size: var(--fs-m);
    font-weight: 600;
  }

  /* Error */
  .lrp-error {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px 14px;
    color: var(--danger);
    margin-top: 8px;
  }
  .lrp-error-msg { flex: 1; min-width: 0; overflow-wrap: anywhere; font-size: var(--fs-s); }
  .lrp-retry { margin-block-start: 8px; }

  /* Findings */
  .lrp-findings-header {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 8px;
    flex-wrap: wrap;
  }
  .lrp-attrib {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 4px 0 0;
    font-size: var(--fs-xs);
  }
  .lrp-findings-count {
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .lrp-sel-btns {
    display: flex;
    gap: 4px;
  }
  .lrp-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  /* Comment card with checkbox: text stays selectable; toggle lives on the
     checkbox and header label rather than locking the whole card. */
  .lrp-comment {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    padding: 10px 14px;
  }
  .lrp-comment:hover {
    background: var(--hover);
  }
  .lrp-chk {
    margin-top: 2px;
    flex-shrink: 0;
    cursor: pointer;
  }
  .lrp-comment-body {
    flex: 1;
    min-width: 0;
  }
  .lrp-comment-head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 4px;
    flex-wrap: wrap;
  }
  .lrp-comment-head-toggle {
    cursor: pointer;
  }
  .lrp-comment-text {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.55;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .lrp-loc {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    /* Findings must retain their complete file identity on touch as well as
       desktop. Wrap the path instead of hiding its filename behind ellipsis. */
    overflow-wrap: anywhere;
    white-space: normal;
    max-width: 100%;
    direction: ltr;
  }

  /* Handoff bar at bottom */
  /* Pinned to the bottom of the scrolling tab so the one "Send to agent"
     action stays in reach however long the findings list is. */
  .lrp-handoff-bar {
    position: sticky;
    bottom: 0;
    z-index: 2;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 0;
    margin-top: 8px;
    border-top: 1px solid var(--border);
    background: var(--bg);
  }

  /* Severity chips */
  .severity-chip {
    display: inline-block;
    padding: 2px 6px;
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    text-transform: uppercase;
  }
  .sev-info {
    background: var(--info-soft);
    color: var(--info);
  }
  .sev-warn {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .sev-bug {
    background: var(--danger-soft);
    color: var(--danger);
  }

  .grow { flex: 1; }
  .dim { color: var(--text-dim); }
  .mono { font-family: var(--font-mono); }

  /* History section */
  .lrp-history {
    margin-top: 16px;
    border-top: 1px solid var(--border);
    padding-top: 10px;
  }
  .lrp-history-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: none;
    cursor: pointer;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    padding: 0;
    line-height: 1.4;
  }
  .lrp-history-toggle:hover {
    color: var(--text);
  }
  .lrp-history-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 8px;
  }
  .lrp-history-run {
    padding: 0;
    overflow: hidden;
  }
  .lrp-history-run-header {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    background: none;
    border: none;
    cursor: pointer;
    padding: 8px 12px;
    text-align: start;
    flex-wrap: wrap;
  }
  .lrp-history-run-header:hover {
    background: var(--hover);
  }
  .lrp-history-run-body {
    padding: 4px 8px 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .lrp-history-comment {
    opacity: 0.85;
    user-select: text;
  }

  /* ── Mobile + tablet (≤1024px) ──────────────────────────────────────────────
     The panel is a single vertical flow inside RepoView's own scroll container,
     so the main risks are dense button rows overflowing and small touch targets.
     The toolbar + findings header already wrap; here we give the base <select>
     and the action buttons real width/height on a phone, and let the "Compare
     to" note drop to its own line instead of being pinned to the far edge. */
  @media (max-width: 1024px) {
    .lrp-select { min-width: 0; flex: 1 1 160px; max-width: 100%; }
    .lrp-handoff-bar { flex-wrap: wrap; }
    .lrp-toolbar > button,
    .lrp-sel-btns > button,
    .lrp-handoff-bar > button,
    .lrp-history-toggle { min-block-size: var(--hit-min); }
    .lrp-history-toggle { padding-block: 6px; }
  }
  @media (max-width: 640px) {
    .lrp-cfg-note { margin-inline-start: 0; flex-basis: 100%; }
    .lrp-handoff-bar { gap: 8px; }
    .lrp-handoff-bar > button { flex: 1 1 auto; }
    .lrp-loc { max-width: 100%; }
    .lrp-chk { width: 18px; height: 18px; }
  }
</style>
