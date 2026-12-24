<script lang="ts">
  import { onDestroy } from 'svelte';
  import { plural } from '../../lib/plural';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  // The Review Findings workflow board. For a completed review it lists the
  // persisted Finding rows (GET /reviews/{id}/findings), each once, as expandable
  // cards — severity + title + status, then category + path:Lstart–Lend +
  // reviewer + artifact chips (commit/test/Jira) beside the actions
  // (FindingActions), and on expand the evidence/reasoning/suggested-fix + the event timeline
  // (GET /findings/{id}). Filters by status + severity; a header with counts and a
  // Proof Pack button. Refetches on the finding events of this review.
  import { sentenceCase, severityLabel } from '../../lib/labels';
  import Badge from '../../lib/components/Badge.svelte';
  import type { BadgeTone } from '../../lib/status';
  import Icon from '../../lib/components/Icon.svelte';
  import { listFindings, getFinding } from '../../lib/api/client';
  import type {
    Finding,
    FindingDetail,
    FindingStatus,
    FindingSeverity,
  } from '../../lib/api/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { isHttpUrl } from '../../lib/safeUrl';
  import { appLive } from '../../lib/live';
  import { QuietRefresh } from '../../lib/quietRefresh';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import FindingActions from './FindingActions.svelte';
  import ProofPackView from './ProofPackView.svelte';
  import FindingsBulkBar from './FindingsBulkBar.svelte';
  import PriorFindings from './PriorFindings.svelte';
  import { canBulk, groupFindings, moveFocus, type GroupBy } from './findingsTriage';
  import { acceptFinding, falsePositiveFinding } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toastError } from '../../lib/toastError';
  import { copyWithToast } from '../../lib/clipboard';
  import { git } from '../../lib/stores/git.svelte';
  import { router } from '../../lib/router.svelte';
  import { buildIdeRoute } from './gitQuickJump';

  interface Props {
    reviewId: string;
    workspaceId: string;
    readOnly?: boolean;
    /** Hand findings to a new agent session: the selected ones, or with none
     *  selected every open or accepted one. Absent: no "Send to agent". */
    onhandoff?: (e: MouseEvent, findings: Finding[]) => void;
    /** Tracked findings (null while loading, 0 when they can't be read) and how many are selected. */
    onstate?: (s: { total: number | null; picked: number }) => void;
  }
  let { reviewId, workspaceId, readOnly = false, onhandoff, onstate }: Props = $props();

  let findings: Finding[] = $state.raw([]);
  let loading = $state(true);
  /** Failed list load — inline with Retry, never "No tracked findings". */
  let loadError = $state<string | null>(null);
  /** Failed silent refetch (an event) — the findings stay, with a stale bar + Retry. */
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
  let showFilters = $state(false);

  const STATUSES: FindingStatus[] = ['open', 'accepted', 'fixed', 'verified', 'false_positive', 'waived'];
  const SEVERITIES: FindingSeverity[] = ['critical', 'high', 'medium', 'low', 'info'];

  // Initial + reviewId-change load.
  $effect(() => {
    void load(reviewId);
    return () => { gen++; };
  });

  // A finding under THIS review changed, an action started, or an agent of it
  // was run again; and once after the event socket was down.
  const isPageActive = usePageActive();
  const quiet = new QuietRefresh(() => reload(), isPageActive, 400);
  const offs = [
    appLive.on(['finding_updated', 'finding_action_started'], (ev) => { if (ev.review_id === reviewId) quiet.request(); }),
    appLive.on(['review_changed'], (ev) => { if (ev.review_id === reviewId && ev.status !== 'running') quiet.request(); }),
    appLive.onResync(() => quiet.request()),
  ];
  $effect(() => { if (isPageActive()) quiet.resume(); });
  onDestroy(() => {
    for (const off of offs) off();
    quiet.stop();
    onstate?.({ total: null, picked: 0 });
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
      if (mine !== gen) return;
      findings = next;
      loadError = null;
    } catch (e) {
      if (mine === gen) loadError = loadErrorText(e);
    } finally {
      if (mine === gen) loading = false;
    }
  }

  /** Silent refetch (no loading flicker) — used by the events above. */
  async function reload(): Promise<void> {
    const mine = gen;
    try {
      const next = await listFindings(reviewId);
      if (mine !== gen) return;
      findings = next;
      loadError = null;
      reloadError = null;
      // Refresh any open detail so its timeline reflects the new events.
      for (const id of Object.keys(expanded)) {
        if (expanded[id] && details[id]) void loadDetail(id, true);
      }
    } catch (e) {
      // Non-blocking: keep what is on screen and say the refresh failed.
      if (mine === gen) reloadError = loadErrorText(e);
    }
  }

  function patchFinding(f: Finding): void {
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

  const filterOn = $derived(statusFilter !== 'all' || sevFilter !== 'all');

  // --- triage at scale: groups, multi-select, keyboard -----------------------
  let groupBy: GroupBy = $state('file');
  const GROUPS: [GroupBy, string][] = [['file', 'By file'], ['severity', 'By severity']];
  const groups = $derived(groupFindings(filtered, groupBy));
  /** The cards in on-screen order (what j / k walk). */
  const ordered = $derived(groups.flatMap((g) => g.items));
  let selected: Record<string, boolean> = $state.raw({});
  const visibleIds = $derived(new Set(filtered.map((f) => f.id)));
  const selectedList = $derived(filtered.filter((f) => selected[f.id]));
  const hiddenSelectedCount = $derived(findings.filter((f) => selected[f.id] && !visibleIds.has(f.id)).length);
  const sendable = $derived(selectedList.length ? selectedList : ordered.filter((f) => f.status === 'open' || f.status === 'accepted'));
  $effect(() => {
    onstate?.({ total: loading ? null : loadError ? 0 : findings.length, picked: findings.filter((f) => selected[f.id]).length });
  });
  let focusIdx = $state(-1);
  let showKeys = $state(false);
  let listEl: HTMLElement | null = $state(null);

  function toggleSelect(id: string): void {
    if (readOnly) return;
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
    if (readOnly || !canBulk(f, action) || triagingIds.has(f.id)) return;
    const title = f.title || f.body.split('\n')[0];
    if (action === 'false_positive' && !(await confirmer.ask(`Mark “${title}” not a problem? Its draft comment is declined.`, { title: 'Not a problem', confirmLabel: 'Not a problem', danger: false }))) return;
    if (boardDestroyed || readOnly || triagingIds.has(f.id)) return;
    triagingIds.add(f.id);
    try {
      const updated = await (action === 'accept' ? acceptFinding(f.id) : falsePositiveFinding(f.id, 'Keyboard triage: not a problem'));
      if (!boardDestroyed) patchFinding(updated);
    } catch (e) {
      if (!boardDestroyed) toastError(action === 'accept' ? 'Couldn’t accept the finding' : 'Couldn’t dismiss the finding', e);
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
    } else if (!readOnly && e.key === 'x' && f) toggleSelect(f.id);
    else if (!readOnly && e.key === 'a' && f) void quick(f, 'accept');
    else if (!readOnly && e.key === 'd' && f) void quick(f, 'false_positive');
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
  function transitionLabel(from: string | null, to: string | null): string {
    if (from && to) return ` · ${statusLabel(from)} → ${statusLabel(to)}`;
    return '';
  }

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

<div class="fb" data-workspace-id={workspaceId}>
  <!-- Header: counts, selection, filter, Proof Pack, hand-off. A host that
       takes over when nothing is tracked (onstate) says so itself. -->
  {#if findings.length > 0 || !onstate}
  <div class="fb-header">
    <span class="fb-count">{plural(findings.length, 'finding')}</span>
    {#if statusCounts['verified']}
      <Badge tone="ok" label={`${statusCounts['verified']} verified`} />
    {/if}
    {#if statusCounts['open']}
      <Badge label={`${statusCounts['open']} open`} />
    {/if}
    <span class="grow"></span>
    {#if findings.length > 0}
      {#if !readOnly}
        <button class="btn small ghost" disabled={filtered.length === 0 || selectedList.length === filtered.length}
          onclick={() => (selected = Object.fromEntries(filtered.map((f) => [f.id, true])))}>Select all</button>
      {/if}
      <button class="btn small ghost" aria-expanded={showFilters || filterOn} disabled={filterOn} onclick={() => (showFilters = !showFilters)}
        title={filterOn ? 'A filter is on: clear it to hide this row' : 'Filter by status or severity, and group'}>Filter</button>
    {/if}
    <button class="btn small ghost" onclick={() => (showProofPack = true)} disabled={findings.length === 0}>
      Proof Pack
    </button>
    {#if onhandoff && !readOnly && findings.length > 0}
      <button class="btn small" aria-haspopup="menu" disabled={sendable.length === 0} onclick={(e) => onhandoff?.(e, sendable)}
        title={selectedList.length ? 'One new agent session with the selected findings' : 'One new agent session with every open finding'}>
        Send to agent ({sendable.length}) <Icon name="chevronDown" size={12} />
      </button>
    {/if}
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
      {#if !onstate}<p class="dim fb-empty">No tracked findings for this review yet.</p>{/if}
    {/snippet}
    <!-- Filters -->
    {#if showFilters || filterOn}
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
    </div>
    {/if}
      {#if showKeys}
        <p class="dim fb-keys" data-testid="findings-keys">Focus a finding, then: <kbd>j</kbd>/<kbd>k</kbd> move · <kbd>Enter</kbd>/<kbd>Space</kbd> expand · <kbd>o</kbd> open{#if !readOnly} · <kbd>x</kbd> select · <kbd>a</kbd> accept · <kbd>d</kbd> not a problem{/if} · <kbd>?</kbd> this hint</p>
      {/if}

    {#if !readOnly}
      <FindingsBulkBar selected={selectedList} hiddenCount={hiddenSelectedCount} onupdated={patchFinding} onclear={clearSelection} />
    {/if}
    <!-- Finding cards, grouped; j/k/x/a/d triage the focused card. -->
    <div class="fb-list" bind:this={listEl}>
      {#each groups as g (g.key)}
        <h4 class="fb-group" class:mono={groupBy === 'file' && g.key !== ''} dir="auto">{g.label} <span class="dim">· {g.items.length}</span></h4>
      {#each g.items as f (f.id)}
        {@const isOpen = !!expanded[f.id]}
        {@const detail = details[f.id]}
        <div class="fb-card card" class:fb-regressed={f.regressed} class:fb-focused={ordered[focusIdx]?.id === f.id} data-finding-id={f.id}>
          <div class="fb-card-top">
          {#if !readOnly}
            <input type="checkbox" class="fb-select" checked={!!selected[f.id]} onchange={() => toggleSelect(f.id)}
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
            <span class="fb-title" title={f.title || f.body.split('\n')[0]}>{f.title || f.body.split('\n')[0]}</span>
            <Badge tone={statusTone(f.status)} label={statusLabel(f.status)} />
            {#if f.regressed}<Badge tone="warn" label="Regressed" />{/if}
            {#if f.requires_human_approval && !f.approved_at}
              <Badge tone="warn" label="Needs approval" />
            {/if}
            <span class="dim fb-caret" aria-hidden="true"><Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} /></span>
          </button>
          </div>

          {#snippet meta()}<div class="fb-meta">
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
            {#if f.reviewer}<span class="dim fb-reviewer">{f.status === 'open' ? 'found by' : '·'} {f.reviewer}</span>{/if}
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
          </div>{/snippet}
          {#if readOnly}{@render meta()}{:else}<FindingActions finding={f} lead={meta} onupdated={patchFinding} />{/if}

          {#if isOpen}
            <div class="fb-detail">
              {#if f.evidence}
                <div class="fb-field">
                  <div class="fb-field-head">
                    <span class="fb-field-label">Evidence</span>
                    <button
                      type="button"
                      class="btn small ghost fb-copy-btn"
                      aria-label="Copy evidence"
                      title="Copy evidence"
                      onclick={() => void copyWithToast(f.evidence!, 'Evidence')}
                    ><Icon name="copy" size={12} /> Copy</button>
                  </div>
                  <pre class="fb-pre">{f.evidence}</pre>
                </div>
              {/if}
              {#if f.agent_reasoning_summary}
                <div class="fb-field">
                  <span class="fb-field-label">Agent reasoning</span>
                  <p class="fb-field-text">{f.agent_reasoning_summary}</p>
                </div>
              {/if}
              {#if f.suggested_fix}
                <div class="fb-field">
                  <div class="fb-field-head">
                    <span class="fb-field-label">Suggested fix</span>
                    <button
                      type="button"
                      class="btn small ghost fb-copy-btn"
                      aria-label="Copy suggested fix"
                      title="Copy suggested fix"
                      onclick={() => void copyWithToast(f.suggested_fix!, 'Suggested fix')}
                    ><Icon name="copy" size={12} /> Copy</button>
                  </div>
                  <pre class="fb-pre">{f.suggested_fix}</pre>
                </div>
              {/if}
              {#if !f.evidence && !f.agent_reasoning_summary && !f.suggested_fix}
                <p class="fb-field-text">{f.body}</p>
              {/if}

              <!-- Timeline -->
              <div class="fb-field">
                <span class="fb-field-label">Timeline</span>
                {#if detailLoading[f.id] && !detail}
                  <Skeleton rows={2} height={14} label="the timeline" />
                {:else if detail && detail.events.length > 0}
                  <ul class="fb-timeline">
                    {#each detail.events as ev (ev.id)}
                      <li class="fb-event">
                        <span class="fb-event-kind">{statusLabel(ev.kind)}</span>
                        <span class="dim fb-event-meta">{ev.actor}{transitionLabel(ev.from_status, ev.to_status)}</span>
                      </li>
                    {/each}
                  </ul>
                {:else if detail}
                  <p class="dim" style="font-size: var(--fs-xs)">No events yet.</p>
                {:else if detailError[f.id]}
                  <LoadState variant="compact" what="the timeline" error="Try again." empty onretry={() => void loadDetail(f.id)} />
                {/if}
              </div>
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
  .fb-title { flex: 1 1 200px; font-size: var(--fs-s); font-weight: 600; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fb-caret { display: inline-flex; flex-shrink: 0; }
  .fb-meta {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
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
  .fb-field { display: flex; flex-direction: column; gap: 2px; }
  .fb-field-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .fb-copy-btn {
    padding: 0 6px;
    height: 22px;
    font-size: var(--fs-xs);
  }
  .fb-field-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .fb-field-text { margin: 0; font-size: var(--fs-s); line-height: 1.5; white-space: pre-wrap; }
  .fb-pre {
    margin: 0;
    padding: 6px 8px;
    background: var(--surface-2);
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-x: auto;
    max-height: 200px;
  }
  .fb-timeline { list-style: none; margin: 0; padding: 0; }
  .fb-event { font-size: var(--fs-xs); line-height: 1.55; display: flex; gap: 6px; flex-wrap: wrap; }
  .fb-event-kind { font-weight: 600; text-transform: capitalize; }

  .grow { flex: 1; }
  .dim { color: var(--text-dim); }
  .mono { font-family: var(--font-mono); }



  @media (max-width: 1024px) {
    .fb-loc { max-width: 100%; }
    .fb-filter-button { min-block-size: var(--hit-min); }
    .fb-select { inline-size: 20px; block-size: 20px; }
  }
</style>
