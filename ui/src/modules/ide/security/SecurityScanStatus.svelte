<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import type {
    SecurityScanDetail,
    SecurityScanProgress,
    SecuritySeverity,
  } from '../../../lib/api/types';
  import type { SecurityRelevanceFilter } from './projectSecurity.svelte';
  import {
    engineLabel,
    formatElapsedMs,
    repoDisplayName,
    severityLabel,
    SEVERITY_ORDER,
    stageLabel,
    type FindingsSummary,
    type ScannedScopeSummary,
  } from './securityViewModel';

  interface Props {
    detail: SecurityScanDetail;
    scannedScope: ScannedScopeSummary | null;
    summary: FindingsSummary;
    isTruncated: boolean;
    liveProgress: SecurityScanProgress | null;
    severity: string;
    engineFilter: string;
    repoFilter: string;
    relevanceFilter: SecurityRelevanceFilter;
    onReviewGaps: () => void;
    onToggleSeverity: (level: SecuritySeverity) => void;
    onToggleEngine: (engine: string) => void;
    onToggleRepo: (repoPath: string) => void;
    onToggleMitigated: () => void;
  }

  let {
    detail,
    scannedScope,
    summary,
    isTruncated,
    liveProgress,
    severity,
    engineFilter,
    repoFilter,
    relevanceFilter,
    onReviewGaps,
    onToggleSeverity,
    onToggleEngine,
    onToggleRepo,
    onToggleMitigated,
  }: Props = $props();

  const livePercent = $derived(
    liveProgress && liveProgress.total_steps > 0
      ? Math.min(100, Math.max(0, Math.round((liveProgress.completed_steps / liveProgress.total_steps) * 100)))
      : null,
  );
  const isLive = $derived(detail.scan.status === 'queued' || detail.scan.status === 'running');
</script>

{#if scannedScope}
  <div class="sec-summary-card" data-testid="security-scan-summary">
    <div class="sec-summary-top">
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
      {#if detail.scan.status === 'completed' && summary.reachTotal > 0}
        <div class="coverage">
          <div>
            <strong>Reachability assessed for {summary.reachTotal - summary.reachReviewCount} of {summary.reachTotal}</strong>
            <span class="sec-muted">
              Dependency and source findings
              {#if summary.crossRootCount}
                · {summary.crossRootCount} cross-repository {summary.crossRootCount === 1 ? 'trace' : 'traces'}.
              {:else if scannedScope.scannedCount > 1}
                · No cross-repository traces reported.
              {/if}
            </span>
          </div>
          {#if summary.reachReviewCount}
            <button type="button" class="btn small" onclick={onReviewGaps}
              title="Show missing, dependency-only and partial evidence across all relevance levels">
              Review gaps ({summary.reachReviewCount})
            </button>
          {/if}
        </div>
      {/if}
    </div>
    <div class="sec-summary-top">
      <details class="sec-scope-details">
        <summary class="sec-scope-summary">
          <strong>{scannedScope.headline}</strong>
          {#if scannedScope.inlinePreview}
            <span class="sec-muted preview"> · {scannedScope.inlinePreview}</span>
          {/if}
        </summary>
        {#if scannedScope.repos.length > 0}
          <div class="sec-repo-chips">
            {#each scannedScope.repos as repo (repo.path)}
              <button
                type="button"
                class="chip"
                aria-pressed={repoFilter === repo.path}
                title={repo.path}
                onclick={() => onToggleRepo(repo.path)}
              >
                {repo.name} ({repo.count})
              </button>
            {/each}
          </div>
        {/if}
        {#if summary.byEngine.length > 0}
          <div class="sec-pill-group" role="group" aria-label="Filter by scanner">
            {#each summary.byEngine as item (item.engine)}
              <button
                type="button"
                class="chip"
                aria-pressed={engineFilter === item.engine}
                onclick={() => onToggleEngine(item.engine)}
              >
                {item.label} · {item.count}
                {#each detail.scan.engines.filter(run => run.name === item.engine) as run, i (i)}
                  · {run.mode} · {formatElapsedMs(run.metrics.wall_ms)}
                {/each}
              </button>
            {/each}
          </div>
        {/if}
      </details>
      {#if isTruncated}
        <Badge tone="warn" label="Truncated" title="The scan reached its maximum findings cap." />
      {/if}
      {#if summary.mitigatedCount > 0}
        <button type="button" class="btn ghost small" aria-label={`${summary.mitigatedCount} mitigated by runtime`} aria-pressed={relevanceFilter === 'runtime_mitigated'} onclick={onToggleMitigated}>
          {summary.mitigatedCount} mitigated<span class="preview">{' by runtime'}</span>
        </button>
      {/if}
    </div>
  </div>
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

<style>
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
    font-size: var(--fs-s);
    color: var(--text);
  }
  .sec-scope-summary strong {
    font-weight: 600;
  }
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
