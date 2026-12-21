<script module lang="ts">
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  const ReportQualityModal = lazyComponent(() => import('./ReportQualityModal.svelte'));
</script>

<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  import { announceShown } from '../../../lib/announce.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import SavedCoverage from './SavedCoverage.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import type {
    SecurityScanDetail,
    SecurityScanProgress,
    SecuritySeverity,
  } from '../../../lib/api/types';
  import type { SecurityRelevanceFilter } from './projectSecurity.svelte';
  import { goCoverageGap } from './reportEvidence';
  import { toasts } from '../../../lib/toast.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import {
    assessUncommittedReport,
    createOwnerRoutedExpirySink,
    dispatchDueExpiryNotifications,
    enqueueOwnerNotification,
    extractDatabaseSnapshots,
    loadOwnershipConfig,
    routeUnresolvedOwnership,
    saveTrackedExpiryScan,
    subscribeReportQualityStore,
    type ExpiryNotification,
  } from './reportQuality';
  import { reportedAreas } from './securityReportHistory';
  import {
    engineLabel,
    formatElapsedMs,
    repoDisplayName, reachLabels, type ReachFilter,
    severityLabel,
    SEVERITY_ORDER,
    stageLabel,
    type FindingsSummary,
    type ScannedScopeSummary,
  } from './securityViewModel';

  interface Props {
    detail: SecurityScanDetail;
    projectId?: string;
    base?: string;
    scannedScope: ScannedScopeSummary | null;
    summary: FindingsSummary;
    isTruncated: boolean;
    liveProgress: SecurityScanProgress | null;
    severity: string;
    engineFilter: string;
    repoFilter: string;
    relevanceFilter: SecurityRelevanceFilter;
    onReviewGaps: (filter?: ReachFilter) => void;
    reachFilter: ReachFilter;
    onToggleSeverity: (level: SecuritySeverity) => void;
    onToggleEngine: (engine: string) => void;
    onToggleRepo: (repoPath: string) => void;
    onToggleMitigated: () => void;
    onContinuity?: () => void;
  }

  let {
    detail,
    projectId = 'default',
    base = '',
    scannedScope,
    summary,
    isTruncated,
    liveProgress,
    severity,
    engineFilter,
    repoFilter,
    relevanceFilter,
    onReviewGaps, reachFilter,
    onToggleSeverity,
    onToggleEngine,
    onToggleRepo,
    onToggleMitigated,
    onContinuity,
  }: Props = $props();

  const states = ['called', 'flow_reported', 'no_call_found', 'dependency_only', 'unassessed', 'partial'] as const;
  const notes = $derived((detail.scan.skipped ?? []).map(note => ({ note, gap: goCoverageGap(note) })));
  const livePercent = $derived(
    liveProgress && liveProgress.total_steps > 0
      ? Math.min(100, Math.max(0, Math.round((liveProgress.completed_steps / liveProgress.total_steps) * 100)))
      : null,
  );
  const isLive = $derived(detail.scan.status === 'queued' || detail.scan.status === 'running');
  let scopeOpen = $state(false);
  let qualityOpen = $state(false);
  let qualityRev = $state(0);
  $effect(() => subscribeReportQualityStore(() => { qualityRev += 1; }));
  const uncommitted = $derived(assessUncommittedReport(detail));
  const dbSnapshots = $derived(extractDatabaseSnapshots(detail));
  const deliveredExpiryKeys = new Set<string>();
  const ownershipCfg = $derived.by(() => {
    void qualityRev;
    return loadOwnershipConfig(projectId);
  });
  const dueExpiryNotes = $derived.by(() => {
    if (detail.scan.status !== 'completed') return [];
    const routed = routeUnresolvedOwnership(detail, ownershipCfg.rules, ownershipCfg.repository_maintainer);
    const ownerMap = new Map<string, string>();
    for (const r of routed) {
      if (!r.routed_to_maintainer) ownerMap.set(r.trace.finding_fingerprint, r.assigned_owner);
    }
    const collected: ExpiryNotification[] = [];
    dispatchDueExpiryNotifications(
      detail,
      { notify: (n) => { collected.push(n); } },
      {
        leadDays: 14,
        ownerByFingerprint: ownerMap,
        fallbackMaintainer: ownershipCfg.repository_maintainer,
      },
    );
    return collected;
  });

  // Track expiring suppressions for background time-based checks and route
  // due reminders to the resolved owner's notification surface; only fire a
  // toast on the viewer's screen when the viewer IS the resolved owner (OT-18.06).
  $effect(() => {
    if (detail.scan.status !== 'completed') return;
    saveTrackedExpiryScan(projectId, detail);
    const routed = routeUnresolvedOwnership(detail, ownershipCfg.rules, ownershipCfg.repository_maintainer);
    const ownerMap = new Map<string, string>();
    for (const r of routed) {
      if (!r.routed_to_maintainer) ownerMap.set(r.trace.finding_fingerprint, r.assigned_owner);
    }
    const viewerIdentity = auth.me?.username || auth.me?.id || null;
    const sink = createOwnerRoutedExpirySink({
      viewerIdentity,
      onOwnerDispatch: (recipient, note) => {
        enqueueOwnerNotification({
          id: `${note.trace.report_id}:${note.trace.finding_fingerprint}:${note.expires_at}:${note.urgency}`,
          recipient,
          viewer: viewerIdentity,
          channel: 'owner_inbox',
          delivered_at: new Date().toISOString(),
          report_id: note.trace.report_id,
          finding_fingerprint: note.trace.finding_fingerprint,
          rule: note.trace.rule,
          expires_at: note.expires_at,
          urgency: note.urgency,
          message: note.message,
          acknowledged: false,
        });
      },
      onViewerToast: (note) => {
        if (note.urgency === 'expired' || note.urgency === 'critical_24h') {
          toasts.warn(
            `Exception ${note.urgency === 'expired' ? 'expired' : 'expiring soon'} · ${note.recipient}`,
            note.message,
          );
        }
      },
    });
    dispatchDueExpiryNotifications(detail, sink, {
      leadDays: 14,
      ownerByFingerprint: ownerMap,
      fallbackMaintainer: ownershipCfg.repository_maintainer,
      deliveredKeys: deliveredExpiryKeys,
    });
  });
  function recordedTime(label: 'Updated' | 'Checked', value?: string) {
    const ms = value ? Date.parse(value) : NaN;
    if (!Number.isFinite(ms) || ms <= 0) return label === 'Updated' ? 'Update time unavailable' : 'Check time unavailable';
    return label + ' ' + formatDateTime(ms, {
      year: 'numeric', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit', timeZoneName: 'short',
    });
  }
  const areas = $derived(reportedAreas(detail.findings));
  const importedReport = $derived(
    detail.scan.status === 'completed'
      && detail.scan.engines.length === 0
      && detail.findings.some((f) => Boolean(f.sarif_source) || f.engine === 'sarif'),
  );
  // An import records folders without establishing that Otto ran a scan.
  const scopeLabel = $derived.by(() => {
    if (!scannedScope?.explicit) return 'Repository scope unrecorded';
    if (!importedReport || scannedScope.unavailable.size) return scannedScope.headline;
    const { scannedCount, totalProjectRoots } = scannedScope;
    return totalProjectRoots === 1
      ? 'Imported report'
      : `Imported report · ${scannedCount} of ${totalProjectRoots} repos`;
  });
  const nameInHeadline = $derived(scannedScope?.explicit && !importedReport
    && scannedScope.totalProjectRoots === 1 && !scannedScope.unavailable.size);
  const enginesByName = $derived.by(() => {
    const map = new Map<string, SecurityScanDetail['scan']['engines']>();
    for (const run of detail.scan.engines) {
      const list = map.get(run.name);
      if (list) list.push(run); else map.set(run.name, [run]);
    }
    return map;
  });
  // A failed or canceled saved report establishes nothing about the repos it
  // didn't finish: its scope line and severity row must not read like a clean scan.
  function incompleteScope(
    status: SecurityScanDetail['scan']['status'],
    scope: Pick<ScannedScopeSummary, 'explicit' | 'scannedCount' | 'repos'> | null,
    progress: Pick<SecurityScanProgress, 'roots_completed' | 'roots_total'> | null | undefined,
    saved: number,
  ): { headline: string; missing: string; counts: string } | null {
    if (status !== 'failed' && status !== 'cancelled') return null;
    const verb = status === 'failed' ? 'Failed scan' : 'Canceled scan';
    const counts = `Severity counts not established: the scan ${status === 'failed' ? 'failed' : 'was canceled'} before the report was complete.`
      + (saved ? ` ${saved} ${saved === 1 ? 'finding was' : 'findings were'} saved before it stopped.` : '');
    if (!scope?.explicit) return { headline: `${verb} · Repository scope unrecorded`, missing: '', counts };
    const total = scope.scannedCount;
    const done = progress && progress.roots_total > 0 ? Math.min(total, Math.max(0, progress.roots_completed)) : 0;
    const names = scope.repos.filter((r) => r.count === 0).map((r) => r.name);
    const missing = total < 2 || !names.length ? ''
      : `No saved results: ${names.length <= 3 ? names.join(', ') : `${names.slice(0, 2).join(', ')}, +${names.length - 2} more`}`;
    const headline = total === 1 && done === 0 && scope.repos[0]
      ? `${verb} · ${scope.repos[0].name} didn’t finish`
      : `${verb} · ${done} of ${total} ${total === 1 ? 'repo' : 'repos'} finished`;
    return { headline, missing, counts };
  }
  const incomplete = $derived(incompleteScope(detail.scan.status, scannedScope,
    detail.scan.progress ?? detail.progress, detail.findings.length));
</script>

{#snippet goNotes()}
  {#each notes as { note, gap }, i (i)}
    {#if gap}
      <div class="go-note">
        <strong>{gap.title}</strong>
        <p>{gap.detail}</p>
        <details><summary>Show diagnostic</summary><p>{note.reason}</p></details>
      </div>
    {/if}
  {/each}
{/snippet}

{#if scannedScope}
  <div class="sec-summary-card" data-testid="security-scan-summary">
    <div class="sec-summary-top">
      {#if incomplete}
        <p class="priorities sec-muted" data-testid="security-counts-unestablished">{incomplete.counts}</p>
      {:else}
      <div class="priorities" role="group" aria-label="Filter by severity">
        {#each SEVERITY_ORDER as level (level)}
          {#if level !== 'unknown' || summary.bySeverity.unknown > 0}
            <button type="button" class="priority {level}" aria-pressed={severity === level}
              onclick={() => onToggleSeverity(level)}>
              <span>{severityLabel(level)}</span>
              <strong>{summary.bySeverity[level]}</strong>
            </button>
          {/if}
        {/each}
      </div>
      {/if}
      {#if detail.scan.status === 'completed' && summary.reachTotal > 0}
        <div class="coverage">
          <div>
            <strong>Reachability assessed for {summary.reachTotal - summary.reachReviewCount} of {summary.reachTotal}</strong>
            <span class="sec-muted">
              Dependency and source occurrences across all relevance levels
              {#if summary.crossRootCount}
                · {summary.crossRootCount} cross-repository {summary.crossRootCount === 1 ? 'trace' : 'traces'}.
              {:else if scannedScope.scannedCount > 1}
                · No cross-repository traces reported.
              {/if}
            </span>
          </div>
          {#if summary.reachReviewCount}
            <button type="button" class="btn small" onclick={() => onReviewGaps()}
              title="Show missing, dependency-only and partial evidence across all relevance levels">
              Review gaps ({summary.reachReviewCount})
            </button>
          {/if}
        </div>
      {/if}
    </div>
    {#if detail.scan.status === 'completed' && summary.reachTotal}
      <details class="evidence">
        <summary>
          Reachability evidence
          {#if summary.evidenceCounts.called} · {summary.evidenceCounts.called} called{/if}
          {#if summary.evidenceCounts.flow_reported} · {summary.evidenceCounts.flow_reported} {summary.evidenceCounts.flow_reported === 1 ? 'flow' : 'flows'}{/if}
          {#if summary.evidenceCounts.no_call_found} · {summary.evidenceCounts.no_call_found} with no call in build{/if}
          {#if summary.evidenceCounts.dependency_only} · {summary.evidenceCounts.dependency_only} dependency only{/if}
          {#if summary.evidenceCounts.unassessed} · {summary.evidenceCounts.unassessed} without call or flow evidence{/if}
        </summary>
        <div class="sec-pill-group" role="group" aria-label="Review reported evidence">
          {#each states as state (state)}
            <button class="chip" type="button" disabled={!summary.evidenceCounts[state]} aria-pressed={reachFilter === state}
              onclick={() => onReviewGaps(state)}>{reachLabels[state]} · {summary.evidenceCounts[state]}</button>
          {/each}
          {#if summary.crossRootCount}
            <button class="chip" type="button" aria-pressed={reachFilter === 'cross_repo'}
              onclick={() => onReviewGaps('cross_repo')}>Cross-repository trace · {summary.crossRootCount}</button>
          {/if}
        </div>
        <p class="sec-muted">SCA and SAST findings across all relevance levels. Choosing evidence replaces other filters.
          Partial and cross-repository traces overlap the totals. A missing call applies only to the reported build.</p>
      </details>
    {/if}
    <div class="sec-summary-top">
      <details class="sec-scope-details" bind:open={scopeOpen}>
        <summary class="sec-scope-summary">
          <strong>{incomplete?.headline ?? scopeLabel}</strong>
          {#if detail.scan.skipped?.length} · Partial coverage{/if}
          {#if incomplete}
            {#if incomplete.missing}<span class="sec-muted"> · {incomplete.missing}</span>{/if}
          {:else if scannedScope.inlinePreview && !nameInHeadline}
            <span class="sec-muted preview"> · {scannedScope.inlinePreview}</span>
          {/if}
        </summary>
        {#if scopeOpen && !isLive}
          {#if detail.scan.status === 'completed'}{@render goNotes()}{/if}
          <section class="report-versions" aria-label="Saved versions">
            <strong>Saved versions · {importedReport ? 'Imported' : detail.scan.trigger === 'scheduled' ? 'Scheduled' : detail.scan.trigger === 'manual' ? 'Manual' : 'Trigger unavailable'}</strong>
            {#each detail.scan.engines as run, i (i)}
              <div>
                <bdi>{engineLabel(run.name)} · {run.version?.version?.trim() || 'Version unavailable'}</bdi>
                <div class="sec-muted">{recordedTime('Updated', run.version?.updated_at)} · {recordedTime('Checked', run.version?.checked_at)}</div>
              </div>
            {:else}
              {#if detail.scan.engine && !importedReport}
                {@const legacy = detail.scan.engine}
                <div>
                  <bdi>Legacy scanner · {legacy.version?.trim() || 'Version unavailable'}</bdi>
                  <div class="sec-muted">{recordedTime('Updated', legacy.updated_at)} · {recordedTime('Checked', legacy.checked_at)}</div>
                </div>
              {:else}
                <span class="sec-muted">No scanner version recorded.</span>
              {/if}
            {/each}
            {#if dbSnapshots.any_snapshot_recorded}
              {#each dbSnapshots.engines as snap (snap.engine)}
                <div class="sec-muted" data-testid="db-snapshot-date">
                  {engineLabel(snap.engine)} advisory DB snapshot:
                  {#if snap.db_snapshot_date}
                    {recordedTime('Updated', snap.db_snapshot_date)}{#if snap.stale} · Stale{/if}
                  {:else}
                    Unavailable
                  {/if}
                </div>
              {/each}
            {:else}
              <span class="sec-muted" data-testid="db-snapshot-unavailable">Advisory database snapshot unavailable. Engine update dates above reflect scanner installation, not advisory DB refresh time.</span>
            {/if}
          </section>
        {/if}
        {#if scopeOpen && detail.scan.status === 'completed'}
          <div class="report-areas">
            <strong>Reported findings · {detail.findings.length} before filters and review decisions</strong>
            <dl>
              {#each areas as area (area.label)}
                <div><dt>{area.label}</dt><dd>{area.count}</dd></div>
              {/each}
            </dl>
            <p class="sec-muted">Zero means no saved rows in that category. These counts can’t confirm which checks ran.
              {#if isTruncated}This report is truncated. Counts may be incomplete.{/if}
              {#if !detail.scan.engines.length}Scanner runs weren’t recorded.{/if}
              {#if !scannedScope.explicit}Repository names come from findings or the current project.{/if}
            </p>
          </div>
        {/if}
        {#if scopeOpen && detail.scan.status === 'completed'}
          {#key detail.scan.id}
            <SavedCoverage report={detail.scan.id} roots={detail.scan.scanned_roots ?? []} />
          {/key}
        {/if}
        {#if scannedScope.repos.length > 0}
          <div class="sec-repo-chips">
            {#each scannedScope.repos as repo (repo.path)}
              <button
                type="button"
                class="chip scope-filter"
                disabled={scannedScope.unavailable.has(repo.path)}
                aria-pressed={repoFilter === repo.path}
                title={repo.path}
                onclick={() => onToggleRepo(repo.path)}
              >
                {repo.name} ({scannedScope.unavailable.has(repo.path) ? 'unavailable' : incomplete && !repo.count ? 'no saved results' : repo.count})
              </button>
            {/each}
          </div>
        {/if}
        {#if summary.byEngine.length > 0}
          <div class="sec-pill-group" role="group" aria-label="Filter by scanner">
            {#each summary.byEngine as item (item.engine)}
              <button
                type="button"
                class="chip scope-filter"
                aria-pressed={engineFilter === item.engine}
                onclick={() => onToggleEngine(item.engine)}
              >
                {item.label} · {item.count}
                {#each enginesByName.get(item.engine) ?? [] as run, i (i)}
                  {#if run.version?.version?.trim()} · {run.version.version.trim()}{/if}
                  · {run.mode} · {formatElapsedMs(run.metrics.wall_ms)}
                {/each}
              </button>
            {/each}
          </div>
        {/if}
      </details>
      {#if isTruncated}
        <Badge tone="warn" label="Truncated" title="Only part of the report is available. Counts may be incomplete." />
      {/if}
      {#if uncommitted.has_uncommitted_changes}
        <Badge tone="warn" label="Uncommitted changes" title={uncommitted.banner_detail} testid="uncommitted-report-badge" />
      {:else if uncommitted.working_tree_status === 'unavailable' && uncommitted.has_vcs_provenance}
        <Badge tone="neutral" label="Git status unavailable" title={uncommitted.banner_detail} testid="unavailable-git-status-badge" />
      {/if}
      {#if detail.scan.status === 'completed'}
        <button type="button" class="btn ghost small" onclick={() => { qualityOpen = true; }}>
          Report quality…
        </button>
      {/if}
      {#if summary.mitigatedCount > 0}
        <button type="button" class="btn ghost small" aria-label={`${summary.mitigatedCount} mitigated by runtime`} aria-pressed={relevanceFilter === 'runtime_mitigated'} onclick={onToggleMitigated}>
          {summary.mitigatedCount} mitigated<span class="preview">{' by runtime'}</span>
        </button>
      {/if}
    </div>
  </div>
{/if}

{#if detail.scan.status === 'completed'}
  {#if uncommitted.has_uncommitted_changes}
    <div class="coverage-gap" data-testid="uncommitted-report-note">
      <strong>{uncommitted.banner_title}</strong>
      <p>{uncommitted.banner_detail}</p>
    </div>
  {:else if uncommitted.working_tree_status === 'unavailable' && uncommitted.has_vcs_provenance}
    <div class="coverage-gap" data-testid="unavailable-git-status-note">
      <strong>{uncommitted.banner_title}</strong>
      <p>{uncommitted.banner_detail}</p>
    </div>
  {/if}
  {#if dueExpiryNotes.length > 0}
    <div class="coverage-gap" data-testid="expiry-reminders-banner">
      <strong>Temporary exception reminders ({dueExpiryNotes.length})</strong>
      {#each dueExpiryNotes.slice(0, 3) as note (note.trace.finding_fingerprint + note.expires_at)}
        <p>{note.message}</p>
      {/each}
    </div>
  {/if}
  {#if importedReport}
    <div class="coverage-gap" data-testid="imported-report-identity-note">
      <strong>Imported report · No stable occurrence keys</strong>
      <p>Reimported SARIF results stay open until reviewed so unmatched imports never silently hide findings.</p>
      {#if onContinuity}
        <button type="button" class="btn small ghost" onclick={onContinuity}>Review continuity…</button>
      {/if}
    </div>
  {/if}
  {#if scannedScope?.unavailable.size}
    <div class="coverage-gap">
      <strong>Repository scope changed</strong>
      <p>Some repositories from this report are unavailable in the current project. Counts cover only the remaining repositories.
        See the repository list above for details.</p>
    </div>
  {/if}
  {#if !scannedScope && notes.some(({ gap }) => gap)}
    <details class="evidence"><summary>Partial coverage</summary>{@render goNotes()}</details>
  {/if}
  {#each notes as { note, gap }, i (i)}
    {#if !gap}
      <p class={note.failed ? 'sec-error' : 'sec-muted'}>{note.failed ? note.reason : `${engineLabel(note.engine)} skipped: ${note.reason}`}</p>
    {/if}
  {/each}
{/if}

{#if isLive}
  {@const message = liveProgress?.message || (detail.scan.status === 'queued' ? 'Waiting for the scan queue and machine load' : 'Scanning project')}
  <section class="sec-progress-card" data-testid="security-live-progress" aria-label="Live scan progress">
    <div class="sec-progress-head">
      <div class="sec-progress-title">
        <Badge tone="info" live label={stageLabel(liveProgress?.stage ?? (detail.scan.status === 'queued' ? 'queued' : 'scanning'))} />
        <span use:announceShown={message}>{message}</span>
      </div>
      <div class="sec-progress-metrics">
        {#if liveProgress}
          <span>{formatElapsedMs(liveProgress.elapsed_ms)}</span>
          {#if liveProgress.roots_total > 0}
            <span>Repos: {liveProgress.roots_completed} / {liveProgress.roots_total}</span>
          {/if}
          <span>{liveProgress.findings_so_far} findings</span>
        {/if}
      </div>
    </div>
    {#if liveProgress?.current_engine || liveProgress?.current_root}
      <p class="sec-muted">
        {liveProgress.current_engine ? engineLabel(liveProgress.current_engine) : 'Scanner'}
        {liveProgress.current_root ? ` · ${repoDisplayName(liveProgress.current_root)}` : ''}
      </p>
    {/if}
    {#if livePercent !== null}
      <div
        class="sec-progress-track"
        role="progressbar"
        aria-label="Scan progress"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={livePercent}
      >
        <div class="sec-progress-fill" style:inline-size={`${livePercent}%`}></div>
      </div>
      <div class="sec-progress-foot">
        <span class="sec-muted">Step {liveProgress?.completed_steps ?? 0} of {liveProgress?.total_steps ?? 0}</span>
        <span class="sec-muted">{livePercent}%</span>
      </div>
    {:else}
      <div class="sec-progress-track" role="progressbar" aria-label="Scan preparing" aria-busy="true">
        <div class="sec-progress-indeterminate"></div>
      </div>
    {/if}
    {#if liveProgress && liveProgress.findings_so_far > 0}
      <div class="sec-pill-group">
        <Badge tone="bad" label={`Critical ${liveProgress.by_severity.critical}`} />
        <Badge tone="bad" variant="outline" label={`High ${liveProgress.by_severity.high}`} />
        <Badge tone="warn" label={`Medium ${liveProgress.by_severity.medium}`} />
        <Badge tone="info" label={`Low ${liveProgress.by_severity.low}`} />
      </div>
    {/if}
  </section>
{/if}

{#if qualityOpen}
  <LazyMount lazy={ReportQualityModal} what="report quality" quiet onerror={() => { qualityOpen = false; }} props={{ detail, projectId, base, onclose: () => { qualityOpen = false; } }} />
{/if}

<style>
  .coverage-gap {
    padding: var(--sp-4);
    background: var(--warning-soft);
    border-inline-start: 2px solid var(--warning);
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  .coverage-gap p { margin-block: var(--sp-2); }
  .go-note { font-size: var(--fs-s); margin-block: var(--sp-3); overflow-wrap: anywhere; }
  .go-note p { margin-block: var(--sp-2); color: var(--text-dim); }
  .go-note summary { cursor: pointer; }
  .sec-error { color: var(--danger); overflow-wrap: anywhere; }
  .evidence { font-size: var(--fs-s); min-inline-size: 0; }
  .evidence summary { cursor: pointer; color: var(--text); overflow-wrap: anywhere; }
  .evidence p { margin-block-start: var(--sp-3); }
  .sec-summary-card { display: grid; gap: var(--sp-4); padding-block-start: var(--sp-5); border-block-start: 1px solid var(--border); }
  .priorities, .coverage { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-4); }
  .priorities { flex: 1 1 360px; }
  .coverage { justify-content: space-between; flex: 1 1 380px; font-size: var(--fs-m); }
  .coverage > div { display: grid; gap: var(--sp-2); flex: 1 1 220px; }
  .priority {
    display: grid;
    text-align: start;
    background: transparent;
    color: var(--text-dim);
    border: 0;
    border-radius: var(--radius-s);
    gap: var(--sp-2);
    font: inherit;
    font-size: var(--fs-s);
    padding: var(--sp-3) var(--sp-4);
    cursor: pointer;
    min-inline-size: min(18%, 92px);
  }
  .priority:hover { background: var(--surface-2); }
  .priority[aria-pressed=true] { background: var(--accent-soft); color: var(--accent-text); }
  strong { font-weight: 600; }
  .priority strong { color: var(--text); font-size: var(--fs-2xl); font-variant-numeric: tabular-nums; }
  .critical strong { color: var(--danger); }
  .high strong { color: var(--warning); }
  @container security (max-width: 560px) {
    .coverage { gap: var(--sp-3); }
    .coverage > div { flex-basis: 140px; font-size: var(--fs-s); }
    .coverage button, .sec-scope-summary, .sec-summary-top > button { min-block-size: 36px; }
    .sec-scope-summary { padding-block: var(--sp-4); }
    .sec-summary-top .sec-scope-details { flex-basis: auto; }
    .preview { display: none; }
    .priority { min-inline-size: 0; padding-inline: var(--sp-2); }
    .priorities { justify-content: space-between; }
  }
  .sec-pill-group { margin-block-start: var(--sp-4); }
  .sec-progress-card {
    display: grid;
    gap: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: var(--sp-5);
  }
  .sec-summary-top,
  .sec-pill-group,
  .sec-progress-head,
  .sec-progress-title,
  .sec-progress-metrics,
  .sec-progress-foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  .sec-summary-top,
  .sec-progress-head,
  .sec-progress-foot {
    justify-content: space-between;
  }
  .sec-scope-details {
    min-inline-size: 0;
    flex: 1 1 260px;
  }
  .sec-scope-summary {
    cursor: pointer;
    overflow-wrap: anywhere;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .sec-scope-summary strong {
    font-weight: 600;
  }
  .report-versions { display: grid; gap: var(--sp-2); margin-block-start: var(--sp-4); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .report-areas { margin-block-start: var(--sp-4); font-size: var(--fs-s); }
  .report-areas dl { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 170px), 1fr)); gap: var(--sp-2) var(--sp-6); margin-block: var(--sp-3); }
  .report-areas dl div { display: flex; justify-content: space-between; gap: var(--sp-2); }
  .report-areas dd { margin: 0; font-variant-numeric: tabular-nums; }
  .scope-filter { max-inline-size: 100%; white-space: normal; overflow-wrap: anywhere; }
  .sec-repo-chips {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-3);
    margin-block-start: var(--sp-4);
  }
  .sec-progress-title {
    font-size: var(--fs-s);
    color: var(--text);
  }
  .sec-progress-metrics {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-progress-track {
    position: relative;
    block-size: 6px;
    inline-size: 100%;
    border-radius: var(--radius-s);
    background: var(--surface-3);
    overflow: hidden;
  }
  .sec-progress-fill {
    block-size: 100%;
    background: var(--accent);
    border-radius: var(--radius-s);
  }
  .sec-progress-indeterminate {
    block-size: 100%;
    inline-size: 100%;
    background: var(--accent);
    border-radius: var(--radius-s);
    animation: otto-pulse 1.4s ease-in-out infinite;
  }
  @media (prefers-reduced-motion: reduce) {
    .sec-progress-indeterminate {
      animation: none;
      opacity: var(--disabled-opacity);
    }
  }
  .sec-muted {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
