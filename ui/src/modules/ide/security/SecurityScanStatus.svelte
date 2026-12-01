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
    severityTone,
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
      <details class="sec-scope-details">
        <summary class="sec-scope-summary">
          <strong>{scannedScope.headline}</strong>
          {#if scannedScope.inlinePreview}
            <span class="sec-muted"> · {scannedScope.inlinePreview}</span>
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
      </details>

      {#if isTruncated}
        <Badge tone="warn" label="Truncated" title="The scan reached its maximum findings cap." />
      {/if}
    </div>

    <div class="sec-summary-pills">
      <div class="sec-pill-group" role="group" aria-label="Filter by severity">
        {#each (['critical', 'high', 'medium', 'low'] as const) as level (level)}
          <button
            type="button"
            class="chip {severityTone(level)}"
            aria-pressed={severity === level}
            onclick={() => onToggleSeverity(level)}
          >
            {severityLabel(level)} {summary.bySeverity[level]}
          </button>
        {/each}
        {#if summary.bySeverity.unknown > 0}
          <button
            type="button"
            class="chip"
            aria-pressed={severity === 'unknown'}
            onclick={() => onToggleSeverity('unknown')}
          >
            Unknown {summary.bySeverity.unknown}
          </button>
        {/if}
        {#if summary.mitigatedCount > 0}
          <button
            type="button"
            class="chip info"
            aria-pressed={relevanceFilter === 'runtime_mitigated'}
            onclick={onToggleMitigated}
          >
            {summary.mitigatedCount} mitigated by runtime
          </button>
        {/if}
      </div>

      {#if summary.byEngine.length > 0}
        <div class="sec-pill-group" role="group" aria-label="Filter by scanner">
          {#each summary.byEngine as item (item.engine)}
            <button
              type="button"
              class="chip"
              aria-pressed={engineFilter === item.engine}
              onclick={() => onToggleEngine(item.engine)}
            >
              {item.label}: {item.count}
            </button>
          {/each}
        </div>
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
  .sec-summary-card,
  .sec-progress-card {
    display: grid;
    gap: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: var(--sp-5);
  }
  .sec-summary-top,
  .sec-summary-pills,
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
