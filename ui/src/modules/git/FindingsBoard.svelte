<script lang="ts">
  import { onDestroy } from 'svelte';
  import { plural } from '../../lib/plural';
  import FindingEvidenceTimeline from './FindingEvidenceTimeline.svelte';
  // The Review Findings workflow board. For a completed review it lists the
  // persisted Finding rows (GET /reviews/{id}/findings) as expandable cards — a
  // status chip + severity chip + category + path:Lstart–Lend + reviewer +
  // artifact chips (commit/test/Jira), the 7 action buttons (FindingActions), and
  // on expand the evidence/reasoning/suggested-fix + the event timeline
  // (GET /findings/{id}). Filters by status + severity; a header with counts and a
  // Proof Pack button. Subscribes to the finding WS bus and refetches on match —
  // the same pattern ReviewPanel uses for review_changed.
  import { sentenceCase, severityLabel } from '../../lib/labels';
  import Badge from '../../lib/components/Badge.svelte';
  import type { BadgeTone } from '../../lib/status';
  import Icon from '../../lib/components/Icon.svelte';
  import { api, listFindings, getFinding } from '../../lib/api/client';
  import type {
    Finding,
    FindingDetail,
    FindingStatus,
    FindingSeverity,
    ReviewAgentState,
  } from '../../lib/api/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { isHttpUrl } from '../../lib/safeUrl';
  import { findingBus } from '../../lib/events.svelte';
  import FindingActions from './FindingActions.svelte';
  import ProofPackView from './ProofPackView.svelte';
  import FindingsBulkBar from './FindingsBulkBar.svelte';
  import FindingWorkbenchPanel from './FindingWorkbenchPanel.svelte';
  import PriorFindings from './PriorFindings.svelte';
  import { canBulk, groupFindings, moveFocus, type GroupBy } from './findingsTriage';
  import { dedupeFindings, findingMatchesOwner } from './reviewRepoBinding';
  import { fromApiFinding, loadWorkbenchSnapshot } from './reviewFindingsModel';
  import { expireDueAcceptedRisks } from './reviewGovernance';
  import { extractUnsafeFixBlocks, type UnsafeFixAnnotation } from './reviewFixEvidence';
  import { acceptFinding, falsePositiveFinding } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toastError } from '../../lib/toastError';
  import { announceShown } from '../../lib/announce.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { git } from '../../lib/stores/git.svelte';
  import { router } from '../../lib/router.svelte';
  import { buildIdeRoute } from './gitQuickJump';

  interface Props {
    reviewId: string;
    workspaceId: string;
    /** Reviewed repository id — verified against each finding before enabling actions. */
    repoId?: string;
    readOnly?: boolean;
    /** True when the reviewed repository's workspace ownership could not be verified. */
    actionsDisabled?: boolean;
    /** Human-readable explanation shown when actions are disabled for ownership. */
    actionsDisabledReason?: string | null;
    /** Actual reviewed head commit SHA (OT-15.20, OT-15.24). */
    reviewedRevision?: string;
    /** Actual reviewed base commit SHA (OT-15.20, OT-15.24). */
    reviewedBaseRevision?: string | null;
    /** Source branch of the reviewed PR / branch (OT-15.11). */
    sourceBranch?: string | null;
    /** Changed paths from the reviewed diff (OT-15.13, OT-15.16). */
    diffPaths?: readonly string[];
    /** Omitted paths from coverage (OT-15.16). */
    omittedPaths?: readonly string[];
    /** Actual per-file line counts at reviewed head (or `null` when unknown — OT-15.20). */
    fileLineBounds?: Readonly<Record<string, number | null>>;
    /** Actual per-file line counts at reviewed base (or `null` when unknown — OT-15.20). */
    baseFileLineBounds?: Readonly<Record<string, number | null>>;
    /** Review agent rows for lens-cost analytics (OT-15.17). */
    reviewAgents?: readonly ReviewAgentState[];
    /** Optional release tag for cross-release recurrence tracking (OT-15.25). */
    releaseTag?: string | null;
  }
  let {
    reviewId,
    workspaceId,
    repoId = '',
    readOnly = false,
    actionsDisabled = false,
    actionsDisabledReason = null,
    reviewedRevision = 'HEAD',
    reviewedBaseRevision = null,
    sourceBranch = null,
    diffPaths = [],
    omittedPaths = [],
    fileLineBounds = {},
    baseFileLineBounds = {},
    reviewAgents = [],
    releaseTag = null,
  }: Props = $props();

  const ownershipVerified = $derived(!actionsDisabled && workspaceId.trim() !== '');
  const boardActionsDisabled = $derived(readOnly || !ownershipVerified);
  function canActOnFinding(f: Finding): boolean {
    if (boardActionsDisabled) return false;
    return findingMatchesOwner(f, { repoId: repoId || null, workspaceId, reviewId });
  }
  function findingDisabledReason(f: Finding): string | null {
    if (!ownershipVerified) {
      return actionsDisabledReason ?? 'Repository workspace ownership could not be verified — finding actions are disabled.';
    }
    if (!findingMatchesOwner(f, { repoId: repoId || null, workspaceId, reviewId })) {
      return 'This finding belongs to a different repository or workspace — actions are disabled.';
    }
    return null;
  }

  let findings: Finding[] = $state.raw([]);
  let loading = $state(true);
  /** Failed list load — inline with Retry, never "No tracked findings". */
  let loadError = $state<string | null>(null);
  /** Failed silent refetch (WS bus) — the findings stay, with a stale bar + Retry. */
  let reloadError = $state<string | null>(null);
  /** Per-finding failed detail/timeline load → "Couldn’t load the timeline · Retry". */
  let detailError: Record<string, boolean> = $state.raw({});
  let expanded: Record<string, boolean> = $state.raw({});
  let details: Record<string, FindingDetail> = $state.raw({});
  let detailLoading: Record<string, boolean> = $state.raw({});

  // Filters
  let statusFilter: FindingStatus | 'all' = $state('all');
  let sevFilter: FindingSeverity | 'all' = $state('all');

  let showProofPack = $state(false);
  let showWorkbench = $state(false);
  let unsafeBlockedByFinding: Record<string, string> = $state.raw({});

  const STATUSES: FindingStatus[] = ['open', 'accepted', 'fixed', 'verified', 'false_positive', 'waived'];
  const SEVERITIES: FindingSeverity[] = ['critical', 'high', 'medium', 'low', 'info'];

  // Initial + reviewId-change load (also hydrate saved unsafe-fix blocks so
  // reload enforces & displays saved rationales even while Workbench is closed — OT-15.07).
  $effect(() => {
    const snap = loadWorkbenchSnapshot<{ unsafeAnnotations?: UnsafeFixAnnotation[] }>(
      `otto.review.workbench.v1.${reviewId}`,
    );
    unsafeBlockedByFinding = extractUnsafeFixBlocks(snap.meta?.unsafeAnnotations);
    void load(reviewId);
    return () => { gen++; };
  });

  // WS bus: refetch when a finding under THIS review changed / an action started.
  // (Keep this read-only of findingBus + reviewId; reload mutates state in an
  // effect, never in a derived.)
  $effect(() => {
    const _tick = findingBus.tick;
    if (_tick > 0 && findingBus.reviewId && findingBus.reviewId === reviewId) {
      void reload();
    }
  });

  // Eagerly hydrate canonical finding details (trigger_condition, source_lens,
  // report_order, diff_side, reviewed_revision) whenever Workbench opens so
  // clustering, precision analytics, and brief export never depend on manual
  // card expansion (OT-15.05, OT-15.06, OT-15.15, OT-15.24).
  async function ensureDetailsLoaded(): Promise<Record<string, FindingDetail>> {
    const missing = findings.filter((f) => !details[f.id]).map((f) => f.id);
    if (missing.length > 0) {
      await Promise.all(missing.map((id) => loadDetail(id, true)));
    }
    return details;
  }

  $effect(() => {
    if (!showWorkbench || findings.length === 0) return;
    const missing = findings.filter((f) => !details[f.id] && !detailLoading[f.id]);
    if (missing.length > 0) {
      void Promise.all(missing.map((f) => loadDetail(f.id, true)));
    }
  });

  // OT-15.12: Idempotently expire due accepted/waived risks on load/refresh
  // even before opening Workbench (preserving later review dates untouched).
  const autoExpiredKeys = new Set<string>();
  $effect(() => {
    if (boardActionsDisabled || findings.length === 0) return;
    const snap = loadWorkbenchSnapshot<{ riskDates?: Record<string, string> }>(
      `otto.review.workbench.v1.${reviewId}`,
    );
    const riskDates = snap.meta?.riskDates ?? {};
    if (Object.keys(riskDates).length === 0) return;
    const today = new Date().toISOString().slice(0, 10);
    const eligible = findings
      .filter((f) => (f.status === 'waived' || f.status === 'accepted') && Boolean(riskDates[f.id]?.trim()))
      .filter((f) => !autoExpiredKeys.has(`${f.id}:${riskDates[f.id]}:${today}`));
    if (eligible.length === 0) return;
    const anchored = eligible.map((f) =>
      fromApiFinding(f, {
        revision: reviewedRevision,
        baseRevision: reviewedBaseRevision,
        detail: details[f.id] ?? null,
        sourceBranch,
      }),
    );
    for (const f of eligible) autoExpiredKeys.add(`${f.id}:${riskDates[f.id]}:${today}`);
    const mine = gen;
    const targetReviewId = reviewId;
    void expireDueAcceptedRisks(anchored, riskDates, today, (fid, payload) =>
      api.post<Finding>(`/findings/${encodeURIComponent(fid)}/reopen`, payload),
    )
      .then(({ results }) => {
        if (mine !== gen || reviewId !== targetReviewId) return;
        for (const updated of results) patchFinding(updated);
      })
      .catch(() => {
        for (const f of eligible) autoExpiredKeys.delete(`${f.id}:${riskDates[f.id]}:${today}`);
      });
  });

  // Generation guard: switching reviews quickly must never let the previous
  // review's (slower) answer land on this board.
  let gen = 0;
  const detailGen = new Map<string, number>();
  async function load(rid: string): Promise<void> {
    const mine = ++gen;
    loading = true;
    selected = {};
    detailLoading = {};
    detailError = {};
    detailGen.clear();
    try {
      const next = await listFindings(rid);
      if (mine !== gen || rid !== reviewId) return;
      findings = dedupeFindings(next);
      loadError = null;
    } catch (e) {
      if (mine === gen && rid === reviewId) loadError = loadErrorText(e);
    } finally {
      if (mine === gen && rid === reviewId) loading = false;
    }
  }

  /** Silent refetch (no loading flicker) — used by the WS bus. */
  async function reload(): Promise<void> {
    const mine = gen;
    const targetReviewId = reviewId;
    const targetRepoId = repoId;
    try {
      const next = await listFindings(targetReviewId);
      if (mine !== gen || reviewId !== targetReviewId || repoId !== targetRepoId) return;
      findings = dedupeFindings(next);
      loadError = null;
      reloadError = null;
      // Refresh any open detail so its timeline reflects the new events.
      for (const id of Object.keys(expanded)) {
        if (expanded[id] && details[id]) void loadDetail(id, true);
      }
    } catch (e) {
      // Non-blocking: keep what is on screen and say the refresh failed.
      if (mine === gen && reviewId === targetReviewId && repoId === targetRepoId) reloadError = loadErrorText(e);
    }
  }

  function patchFinding(f: Finding): void {
    if (f.review_id && f.review_id !== reviewId) return;
    if (repoId && f.repo_id && f.repo_id !== repoId) return;
    findings = findings.map((x) => (x.id === f.id ? f : x));
  }

  function toggle(id: string): void {
    const open = !expanded[id];
    expanded = { ...expanded, [id]: open };
    if (open && !details[id] && !detailLoading[id]) void loadDetail(id);
  }

  async function loadDetail(id: string, silent = false): Promise<void> {
    const boardMine = gen;
    const req = (detailGen.get(id) ?? 0) + 1;
    detailGen.set(id, req);
    const current = () => boardMine === gen && detailGen.get(id) === req;
    if (!silent) detailLoading = { ...detailLoading, [id]: true };
    try {
      const d = await getFinding(id);
      if (!current()) return;
      details = { ...details, [id]: d };
      patchFinding(d.finding);
      if (detailError[id]) detailError = { ...detailError, [id]: false };
    } catch {
      // Non-blocking — the card still shows the summary fields it already has;
      // a silent (WS-driven) refresh failure keeps the last good timeline.
      if (!silent && current()) detailError = { ...detailError, [id]: true };
    } finally {
      if (!silent && current()) detailLoading = { ...detailLoading, [id]: false };
    }
  }

  // --- derived (pure) --------------------------------------------------------
  const statusCounts = $derived.by(() => {
    const m: Record<string, number> = {};
    for (const f of findings) m[f.status] = (m[f.status] ?? 0) + 1;
    return m;
  });
  const sevCounts = $derived.by(() => {
    const m: Record<string, number> = {};
    for (const f of findings) m[f.severity] = (m[f.severity] ?? 0) + 1;
    return m;
  });
  const filtered = $derived.by(() =>
    findings.filter(
      (f) =>
        (statusFilter === 'all' || f.status === statusFilter) &&
        (sevFilter === 'all' || f.severity === sevFilter),
    ),
  );

  // --- triage at scale: groups, multi-select, keyboard -----------------------
  let groupBy: GroupBy = $state('file');
  const GROUPS: [GroupBy, string][] = [['file', 'By file'], ['severity', 'By severity']];
  const groups = $derived(groupFindings(filtered, groupBy));
  /** The cards in on-screen order (what j / k walk). */
  const ordered = $derived(groups.flatMap((g) => g.items));
  let selected: Record<string, boolean> = $state.raw({});
  const visibleIds = $derived(new Set(filtered.map((f) => f.id)));
  const selectedList = $derived(filtered.filter((f) => selected[f.id] && canActOnFinding(f)));
  const hiddenSelectedCount = $derived(findings.filter((f) => selected[f.id] && canActOnFinding(f) && !visibleIds.has(f.id)).length);
  let focusIdx = $state(-1);
  let showKeys = $state(false);
  let listEl: HTMLElement | null = $state(null);

  function toggleSelect(id: string): void {
    if (boardActionsDisabled) return;
    const f = findings.find((x) => x.id === id);
    if (f && !canActOnFinding(f)) return;
    selected = { ...selected, [id]: !selected[id] };
  }
  function clearSelection(keepIds?: string[]): void {
    if (!keepIds || keepIds.length === 0) {
      selected = {};
      return;
    }
    const next: Record<string, boolean> = {};
    for (const id of keepIds) next[id] = true;
    selected = next;
  }
  const triagingIds = new Set<string>();
  let boardDestroyed = false;
  onDestroy(() => { boardDestroyed = true; });
  /** One-key triage on the focused card: a = accept, d = not a problem. */
  async function quick(f: Finding, action: 'accept' | 'false_positive'): Promise<void> {
    const allowed = typeof canActOnFinding === 'function' ? canActOnFinding(f) : !readOnly;
    if (!allowed || !canBulk(f, action) || triagingIds.has(f.id)) return;
    const mine = typeof gen === 'number' ? gen : 0;
    const targetReviewId = typeof reviewId === 'string' ? reviewId : '';
    const targetRepoId = typeof repoId === 'string' ? repoId : '';
    const targetWorkspaceId = typeof workspaceId === 'string' ? workspaceId : '';
    const stillBound = (): boolean =>
      !boardDestroyed
      && (typeof gen !== 'number' || mine === gen)
      && (typeof reviewId !== 'string' || reviewId === targetReviewId)
      && (typeof repoId !== 'string' || repoId === targetRepoId)
      && (typeof workspaceId !== 'string' || workspaceId === targetWorkspaceId)
      && (typeof canActOnFinding === 'function' ? canActOnFinding(f) : !readOnly);
    const title = f.title || f.body.split('\n')[0];
    if (action === 'false_positive' && !(await confirmer.ask(`Mark “${title}” not a problem? Its draft comment is declined.`, { title: 'Not a problem', confirmLabel: 'Not a problem', danger: false }))) return;
    if (!stillBound() || triagingIds.has(f.id)) return;
    triagingIds.add(f.id);
    try {
      const updated = await (action === 'accept' ? acceptFinding(f.id) : falsePositiveFinding(f.id, 'Keyboard triage: not a problem'));
      if (stillBound()) patchFinding(updated);
    } catch (e) {
      if (stillBound()) toastError(action === 'accept' ? 'Couldn’t accept the finding' : 'Couldn’t dismiss the finding', e);
    } finally {
      triagingIds.delete(f.id);
    }
  }
  function ideRouteFor(f: Finding): string | null {
    if (!f.path) return null;
    const repoPath = git.allRepos.find((r) => r.id === f.repo_id)?.path ?? git.repos.find((r) => r.id === f.repo_id)?.path;
    return buildIdeRoute(repoPath, f.path, f.line);
  }

  function openFindingLocation(f: Finding, copyOnly = false): void {
    const label = loc(f);
    if (!label) return;
    if (copyOnly) {
      void copyWithToast(label, 'Location');
      return;
    }
    const route = ideRouteFor(f);
    if (route) router.go(route);
    else void copyWithToast(label, 'Location');
  }

  function onListKey(e: KeyboardEvent): void {
    if (e.metaKey || e.ctrlKey || e.altKey || (e.target as HTMLElement).closest('input, textarea, select')) return;
    const f = ordered[focusIdx];
    if (e.key === 'j' || e.key === 'k') {
      focusIdx = moveFocus(focusIdx, e.key, ordered.length);
      listEl?.querySelector<HTMLElement>(`[data-finding-id="${ordered[focusIdx]?.id}"] .fb-card-head`)?.focus();
    } else if ((e.key === 'Enter' || e.key === ' ') && f) {
      toggle(f.id);
    } else if (e.key === 'o' && f) {
      openFindingLocation(f);
    } else if (!boardActionsDisabled && e.key === 'x' && f) toggleSelect(f.id);
    else if (!boardActionsDisabled && e.key === 'a' && f) void quick(f, 'accept');
    else if (!boardActionsDisabled && e.key === 'd' && f) void quick(f, 'false_positive');
    else if (e.key === '?') showKeys = !showKeys;
    else return;
    e.preventDefault();
  }

  // --- helpers ---------------------------------------------------------------
  function loc(f: Finding): string {
    if (!f.path) return '';
    if (f.line == null) return f.path;
    if (f.line_end != null && f.line_end !== f.line) return `${f.path}:L${f.line}–L${f.line_end}`;
    return `${f.path}:L${f.line}`;
  }
  // Wire values (`false_positive`) never go on screen — lib/labels words them.
  const statusLabel = sentenceCase;

  /** Finding status / severity → the shared Badge tone. */
  const STATUS_TONE: Record<string, BadgeTone> = { accepted: 'accent', fixed: 'warn', verified: 'ok' };
  function statusTone(st: string): BadgeTone {
    return STATUS_TONE[st] ?? 'neutral';
  }
  const SEV_TONE: Record<string, BadgeTone> = { critical: 'bad', high: 'bad', medium: 'warn', low: 'info' };
  function sevTone(sev: string): BadgeTone {
    return SEV_TONE[sev] ?? 'neutral';
  }
</script>

<div
  class="fb"
  data-workspace-id={workspaceId}
  data-repo-id={repoId || null}
  data-ownership-verified={ownershipVerified ? 'true' : 'false'}
>
  <!-- Header: counts + Proof Pack -->
  <div class="fb-header">
    <span class="fb-count">{plural(findings.length, 'finding')}</span>
    {#if statusCounts['verified']}
      <Badge tone="ok" label={`${statusCounts['verified']} verified`} />
    {/if}
    {#if statusCounts['open']}
      <Badge label={`${statusCounts['open']} open`} />
    {/if}
    <span class="grow"></span>
    <button
      class="btn small ghost"
      aria-pressed={showWorkbench}
      onclick={() => (showWorkbench = !showWorkbench)}
      disabled={findings.length === 0}
    >
      Workbench
    </button>
    <button class="btn small ghost" onclick={() => (showProofPack = true)} disabled={findings.length === 0}>
      Proof Pack
    </button>
  </div>

  {#if showWorkbench && findings.length > 0}
    <FindingWorkbenchPanel
      {reviewId}
      {workspaceId}
      {repoId}
      {findings}
      {details}
      {reviewedRevision}
      {reviewedBaseRevision}
      {sourceBranch}
      {diffPaths}
      {omittedPaths}
      {reviewAgents}
      {releaseTag}
      readOnly={boardActionsDisabled}
      {ensureDetailsLoaded}
      onfindingupdated={patchFinding}
      onunsafeblockschange={(blocks) => (unsafeBlockedByFinding = blocks)}
    />
  {/if}

  {#if !readOnly && !ownershipVerified}
    {@const ownerMsg = actionsDisabledReason ?? 'Repository workspace ownership could not be verified — finding actions are disabled.'}
    <div class="fb-owner-warn" role="group" aria-label="Ownership notice" data-testid="fb-ownership-notice" use:announceShown={{ text: ownerMsg }}>
      <Icon name="warning" size={12} />
      <span>{ownerMsg}</span>
    </div>
  {/if}

  <!-- error + nothing → inline error; error + findings → the board with a stale bar. -->
  <LoadState
    what="findings"
    {loading}
    error={loadError ?? reloadError}
    empty={findings.length === 0}
    rows={3}
    onretry={() => void load(reviewId)}
  >
    {#snippet emptyView()}
      <p class="dim fb-empty">No tracked findings for this review yet.</p>
    {/snippet}
    <!-- Filters -->
    <div class="fb-filters">
      <div class="fb-filter-row" role="group" aria-label="Filter by status">
        <span class="fb-filter-label" aria-hidden="true">Status</span>
        <button class="chip fb-filter-button" aria-pressed={statusFilter === 'all'} onclick={() => (statusFilter = 'all')}>
          All
        </button>
        {#each STATUSES as s}
          {#if statusCounts[s]}
            <button
              class="chip fb-filter-button {statusTone(s)}"
              aria-pressed={statusFilter === s}
              onclick={() => (statusFilter = statusFilter === s ? 'all' : s)}
            >
              {statusLabel(s)} <span class="num">{statusCounts[s]}</span>
            </button>
          {/if}
        {/each}
      </div>
      <div class="fb-filter-row" role="group" aria-label="Filter by severity">
        <span class="fb-filter-label" aria-hidden="true">Severity</span>
        <button class="chip fb-filter-button" aria-pressed={sevFilter === 'all'} onclick={() => (sevFilter = 'all')}>
          All
        </button>
        {#each SEVERITIES as s}
          {#if sevCounts[s]}
            <button
              class="chip fb-filter-button {sevTone(s)}"
              aria-pressed={sevFilter === s}
              onclick={() => (sevFilter = sevFilter === s ? 'all' : s)}
            >
              {severityLabel(s)} <span class="num">{sevCounts[s]}</span>
            </button>
          {/if}
        {/each}
      </div>
      <div class="fb-filter-row" role="group" aria-label="Group findings">
        <span class="fb-filter-label" aria-hidden="true">Group</span>
        {#each GROUPS as [g, label] (g)}
          <button class="chip fb-filter-button" aria-pressed={groupBy === g} onclick={() => (groupBy = g)}>{label}</button>
        {/each}
        <span class="grow"></span>
        <button class="icon-btn fb-keys-btn" aria-label="Keyboard shortcuts" title="Keyboard shortcuts" aria-expanded={showKeys} onclick={() => (showKeys = !showKeys)}>?</button>
      </div>
      {#if showKeys}
        <p class="dim fb-keys" data-testid="findings-keys">Focus a finding, then: <kbd>j</kbd>/<kbd>k</kbd> move · <kbd>Enter</kbd>/<kbd>Space</kbd> expand · <kbd>o</kbd> open{#if !boardActionsDisabled} · <kbd>x</kbd> select · <kbd>a</kbd> accept · <kbd>d</kbd> not a problem{/if} · <kbd>?</kbd> this hint</p>
      {/if}
    </div>

    {#if !boardActionsDisabled}
      <FindingsBulkBar selected={selectedList} hiddenCount={hiddenSelectedCount} disabled={boardActionsDisabled} {repoId} {reviewId} onupdated={patchFinding} onclear={clearSelection} />
    {/if}
    <!-- Finding cards, grouped; j/k/x/a/d triage the focused card. -->
    <div class="fb-list" bind:this={listEl}>
      {#each groups as g (g.key)}
        <h4 class="fb-group" class:mono={groupBy === 'file' && g.key !== ''} dir="auto">{g.label} <span class="dim">· {g.items.length}</span></h4>
      {#each g.items as f (f.id)}
        {@const isOpen = !!expanded[f.id]}
        {@const detail = details[f.id]}
        {@const actionable = canActOnFinding(f)}
        {@const disabledWhy = findingDisabledReason(f)}
        <div class="fb-card card" class:fb-regressed={f.regressed} class:fb-focused={ordered[focusIdx]?.id === f.id} data-finding-id={f.id}>
          <div class="fb-card-top">
          {#if !boardActionsDisabled}
            <input type="checkbox" class="fb-select" disabled={!actionable} checked={actionable && !!selected[f.id]} onchange={() => toggleSelect(f.id)}
              title={disabledWhy ?? undefined}
              aria-label={`Select “${f.title || f.body.split('\n')[0]}”`} />
          {/if}
          <button
            class="fb-card-head"
            onclick={() => toggle(f.id)}
            onfocus={() => (focusIdx = ordered.indexOf(f))}
            onkeydown={onListKey}
            aria-expanded={isOpen}
          >
            <Badge tone={sevTone(f.severity)} label={severityLabel(f.severity)} />
            <Badge tone={statusTone(f.status)} label={statusLabel(f.status)} />
            {#if f.regressed}<Badge tone="warn" label="Regressed" />{/if}
            {#if f.requires_human_approval && !f.approved_at}
              <Badge tone="warn" label="Needs approval" />
            {/if}
            <span class="fb-title" title={f.title || f.body.split('\n')[0]}>{f.title || f.body.split('\n')[0]}</span>
            <span class="grow"></span>
            <span class="dim fb-caret" aria-hidden="true"><Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} /></span>
          </button>
          </div>

          <div class="fb-meta">
            {#if f.category}<span class="fb-cat">{f.category}</span>{/if}
            {#if loc(f)}
              {@const fIdeRoute = ideRouteFor(f)}
              <button
                type="button"
                class="mono fb-loc fb-loc-btn"
                title={fIdeRoute ? `Open ${loc(f)} in IDE (Shift-click to copy)` : `Copy ${loc(f)}`}
                onclick={(e) => openFindingLocation(f, e.shiftKey)}
              >{loc(f)}</button>
            {/if}
            {#if f.path}
              {@const fIdeRoute = ideRouteFor(f)}
              {#if fIdeRoute}
                <button
                  type="button"
                  class="btn small ghost fb-ide-btn"
                  title="Open {f.path}{f.line ? `:${f.line}` : ''} in IDE"
                  onclick={() => router.go(fIdeRoute)}
                >
                  <Icon name="ide" size={12} /> Open in IDE
                </button>
              {/if}
            {/if}
            {#if f.reviewer}<span class="dim fb-reviewer">· {f.reviewer}</span>{/if}
            {#if f.occurrence_count > 1}<span class="dim">· seen {f.occurrence_count} times</span>{/if}
            <span class="grow"></span>
            {#if f.linked_commit}<Badge tone="ok" label={`commit ${f.linked_commit.slice(0, 9)}`} />{/if}
            {#if f.linked_test}<Badge tone="ok" label="Test" title={f.linked_test} />{/if}
            {#if f.jira_key}
              {#if isHttpUrl(f.jira_url)}
                <a class="chip fb-artifact fb-jira" href={f.jira_url} target="_blank" rel="noopener noreferrer">{f.jira_key}</a>
              {:else}
                <Badge tone="ok" label={f.jira_key} />
              {/if}
            {/if}
          </div>

          {#if isOpen}
            <div class="fb-detail">
              <FindingEvidenceTimeline
                {f} {detail}
                loading={!!detailLoading[f.id]}
                error={!!detailError[f.id]}
                {reviewedRevision} {reviewedBaseRevision} {sourceBranch} {fileLineBounds} {baseFileLineBounds}
                onretry={() => void loadDetail(f.id)}
              />

              {#if unsafeBlockedByFinding[f.id]}
                <div class="fb-unsafe-warn" role="note" data-testid="fb-unsafe-fix-rationale">
                  <Icon name="warning" size={12} />
                  <span><strong>Unsafe suggested fix (auto-apply blocked):</strong> {unsafeBlockedByFinding[f.id]}</span>
                </div>
              {/if}

              <!-- Action bar -->
              {#if !readOnly}<FindingActions finding={f} disabled={!actionable} disabledReason={disabledWhy} unsafeFixBlockedReason={unsafeBlockedByFinding[f.id] ?? null} onupdated={patchFinding} />{/if}
            </div>
          {/if}
        </div>
      {/each}
      {/each}
      {#if filtered.length === 0}
        <p class="dim fb-empty">No findings match the current filters.</p>
      {/if}
    </div>
  </LoadState>
  <PriorFindings {reviewId} />
</div>

{#if showProofPack}
  <ProofPackView {reviewId} onclose={() => (showProofPack = false)} />
{/if}

<style>
  .fb {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 4px 0 8px;
  }
  .fb-header {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .fb-count { font-size: var(--fs-s); font-weight: 600; }
  .fb-owner-warn,
  .fb-unsafe-warn {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 10px;
    border-radius: var(--radius-m);
    border: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border));
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-xs);
    line-height: 1.4;
  }
  .fb-empty { font-size: var(--fs-s); padding: 12px 0; }

  /* Filters */
  .fb-filters { display: flex; flex-direction: column; gap: 6px; }
  .fb-filter-row {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
  }
  .fb-filter-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    width: 56px;
    flex-shrink: 0;
  }

  /* Cards */
  .fb-list { display: flex; flex-direction: column; gap: 8px; }
  .fb-group { margin: 6px 0 0; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); overflow-wrap: anywhere; }
  .fb-card-top { display: flex; align-items: flex-start; gap: 8px; }
  .fb-card-top .fb-card-head { flex: 1; min-width: 0; }
  .fb-select { margin-block-start: 2px; flex-shrink: 0; }
  .fb-focused { outline: 2px solid var(--accent-line); outline-offset: 1px; }
  .fb-keys { margin: 0; font-size: var(--fs-xs); }
  .fb-keys kbd { font-family: var(--font-mono); font-size: var(--fs-xs); padding: 0 4px; border: 1px solid var(--border); border-radius: var(--radius-s); }
  .fb-keys-btn { font-weight: 600; }
  .fb-card { padding: 8px 12px; }
  .fb-regressed { border-color: color-mix(in srgb, var(--warning) 45%, var(--border)); }
  .fb-card-head {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    background: none;
    border: none;
    cursor: pointer;
    padding: 0;
    text-align: start;
    flex-wrap: wrap;
    color: var(--text);
  }
  .fb-title { flex: 1 0 100%; font-size: var(--fs-s); font-weight: 600; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fb-caret { display: inline-flex; flex-shrink: 0; }
  .fb-meta {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    margin-top: 4px;
    font-size: var(--fs-xs);
  }
  .fb-cat {
    background: var(--surface-2);
    color: var(--text-dim);
    border-radius: var(--radius-s);
    padding: 2px 6px;
    text-transform: capitalize;
  }
  .fb-loc {
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: normal;
    overflow-wrap: anywhere;
    max-width: 100%;
  }
  .fb-loc-btn {
    border: none;
    background: none;
    padding: 0;
    color: var(--accent-text);
    cursor: pointer;
    text-align: start;
  }
  .fb-loc-btn:hover {
    text-decoration: underline;
  }
  .fb-reviewer { font-size: var(--fs-xs); }
  .fb-artifact {
    font-size: var(--fs-xs);
    background: color-mix(in srgb, var(--success) 16%, transparent);
    color: var(--text);
  }
  .fb-jira { text-decoration: none; }
  .fb-jira:hover { text-decoration: underline; }

  /* Expanded detail */
  .fb-detail {
    margin-top: 8px;
    padding-top: 8px;
    border-top: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .grow { flex: 1; }
  .dim { color: var(--text-dim); }
  .mono { font-family: var(--font-mono); }



  @media (max-width: 1024px) {
    .fb-loc { max-width: 100%; }
    .fb-filter-button { min-block-size: var(--hit-min); }
    .fb-select { inline-size: 20px; block-size: 20px; }
  }
</style>
