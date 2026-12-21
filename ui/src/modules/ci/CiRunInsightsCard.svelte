<script lang="ts">
  // Pass 5 CI Run/Build Insights Card (OT-25.04..08, OT-25.10, OT-25.15,
  // OT-25.20..23): calm collapsible summary pinned strictly to the selected
  // attempt and revision. Shared by GitHub Actions and Jenkins.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { openExternal } from '../../lib/external';
  import { plural } from '../../lib/plural';
  import { durationText } from './jenkins/jenkinsModel';
  import {
    estimateMatrixConcurrencyChange,
    shortRev,
    type ArtifactExpiryReminder,
    type AssertionRevisionTarget,
    type AttemptRevisionBinding,
    type InheritedWorkflowInputsReport,
    type MatrixSpec,
    type MissingTestReportFlag,
    type PipelineDefinitionDiff,
    type PrBlockingChecksWatch,
    type QueueWaitByLabelReport,
    type RunnerImageFlakeGroup,
    type SanitizedParamComparison,
    type SiblingCancellationBreakdown,
    type SkippedJobExplanation,
    type StageBaselineComparison,
    type TestCountDurationDelta,
    type WaitingJobBlockerLink,
  } from './p5InsightsModel';

  interface Props {
    binding: AttemptRevisionBinding;
    queueWait?: QueueWaitByLabelReport | null;
    stageBaselines?: StageBaselineComparison | null;
    missingTests?: readonly MissingTestReportFlag[];
    assertionTargets?: readonly AssertionRevisionTarget[];
    flakyByImage?: readonly RunnerImageFlakeGroup[];
    testDurationDelta?: TestCountDurationDelta | null;
    siblingBreakdown?: SiblingCancellationBreakdown | null;
    skippedJobs?: readonly SkippedJobExplanation[];
    pipelineDiff?: PipelineDefinitionDiff | null;
    paramComparison?: SanitizedParamComparison | null;
    comparableBuilds?: readonly { id: string; label: string }[];
    selectedCompareId?: string;
    oncomparebuild?: (id: string) => void;
    inheritedInputs?: InheritedWorkflowInputsReport | null;
    currentMatrix?: MatrixSpec | null;
    observedVariantDurationMs?: number;
    waitingBlockers?: readonly WaitingJobBlockerLink[];
    expiryReminders?: readonly ArtifactExpiryReminder[];
    onresolveinvestigation?: (investigationId: string) => void;
    prWatch?: PrBlockingChecksWatch | null;
    prWatchNote?: string;
    onreview?: (environmentId?: number) => void;
    onopenassertion?: (target: AssertionRevisionTarget) => void;
  }

  let {
    binding,
    queueWait = null,
    stageBaselines = null,
    missingTests = [],
    assertionTargets = [],
    flakyByImage = [],
    testDurationDelta = null,
    siblingBreakdown = null,
    skippedJobs = [],
    pipelineDiff = null,
    paramComparison = null,
    comparableBuilds = [],
    selectedCompareId = '',
    oncomparebuild,
    inheritedInputs = null,
    currentMatrix = null,
    observedVariantDurationMs = 60_000,
    waitingBlockers = [],
    expiryReminders = [],
    onresolveinvestigation,
    prWatch = null,
    prWatchNote = '',
    onreview,
    onopenassertion,
  }: Props = $props();

  let expanded = $state(false);
  let prBlockingOnly = $state(false);
  let proposedAxisName = $state('variant');
  let proposedAxisValues = $state('');
  let proposedMaxParallel = $state('');
  let proposedPoolCapacity = $state('');

  const matrixEstimate = $derived.by(() => {
    if (!currentMatrix) return null;
    const extraVals = proposedAxisValues
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    const axes: Record<string, readonly string[]> = { ...currentMatrix.axes };
    const axisKey = proposedAxisName.trim() || 'variant';
    if (extraVals.length > 0) {
      axes[axisKey] = axes[axisKey] ? [...new Set([...axes[axisKey], ...extraVals])] : extraVals;
    }
    const maxP = proposedMaxParallel.trim() ? Number(proposedMaxParallel) : currentMatrix.maxParallel ?? null;
    const pool = proposedPoolCapacity.trim() ? Number(proposedPoolCapacity) : undefined;
    return estimateMatrixConcurrencyChange(
      binding,
      currentMatrix,
      {
        axes,
        includeCount: currentMatrix.includeCount,
        excludeCount: currentMatrix.excludeCount,
        maxParallel: maxP !== null && Number.isFinite(maxP) && maxP > 0 ? maxP : null,
      },
      observedVariantDurationMs,
      pool !== undefined && Number.isFinite(pool) && pool > 0 ? pool : undefined,
    );
  });

  const matchedStageBaselines = $derived(
    stageBaselines ? stageBaselines.rows.filter((r) => r.baselineMedianMs !== null) : [],
  );

  const signalCount = $derived.by(() => {
    let n = 0;
    if (
      queueWait &&
      (queueWait.labels.some((l) => l.maxWaitMs > 0 || l.waitingCount > 0) ||
        queueWait.unavailableTimingCount > 0)
    ) {
      n++;
    }
    if (matchedStageBaselines.length > 0) n++;
    if (missingTests.length > 0) n++;
    if (assertionTargets.length > 0) n++;
    if (flakyByImage.length > 0) n++;
    if (testDurationDelta) n++;
    if (
      siblingBreakdown &&
      (siblingBreakdown.canceledSiblings.length > 0 ||
        siblingBreakdown.unrelatedCancellations.length > 0)
    ) {
      n++;
    }
    if (skippedJobs.length > 0) n++;
    if (pipelineDiff) n++;
    if (paramComparison || comparableBuilds.length > 0) n++;
    if (inheritedInputs && (inheritedInputs.inputs.length > 0 || inheritedInputs.secretsInherited)) n++;
    if (currentMatrix) n++;
    if (waitingBlockers.length > 0) n++;
    if (expiryReminders.length > 0) n++;
    if ((prWatch && prWatch.blockingChecks.length > 0) || !!prWatchNote) n++;
    return n;
  });

  const hasAlerts = $derived(
    missingTests.length > 0 ||
      (stageBaselines?.regressedCount ?? 0) > 0 ||
      !!pipelineDiff?.changed ||
      !!testDurationDelta?.suspiciousCoverageDrop ||
      waitingBlockers.length > 0 ||
      expiryReminders.length > 0,
  );
</script>

{#if signalCount > 0}
  <section
    class="insights"
    aria-label="Build insights for attempt {binding.attempt} at {shortRev(binding.revision)}"
    data-testid="ci-p5-insights"
    data-attempt={binding.attempt}
    data-revision={shortRev(binding.revision)}
  >
    <div class="bar">
      <button
        type="button"
        class="toggle"
        aria-expanded={expanded}
        onclick={() => (expanded = !expanded)}
        data-testid="ci-p5-insights-toggle"
      >
        <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />
        <span class="title">Build insights</span>
      </button>
      <Badge tone="neutral" variant="outline" label="Attempt {binding.attempt} @ {shortRev(binding.revision)}" />
      {#if missingTests.length > 0}
        <Badge tone="warn" label={plural(missingTests.length, 'missing test report')} />
      {/if}
      {#if stageBaselines && stageBaselines.regressedCount > 0}
        <Badge tone="warn" label={plural(stageBaselines.regressedCount, 'slow stage')} />
      {:else if matchedStageBaselines.length > 0}
        <Badge tone="ok" variant="outline" label={plural(matchedStageBaselines.length, 'stage baseline')} />
      {/if}
      {#if pipelineDiff?.changed}
        <Badge tone="info" label="Pipeline changed" />
      {/if}
      {#if testDurationDelta?.suspiciousCoverageDrop}
        <Badge tone="warn" label="Test count dropped" />
      {/if}
      {#if waitingBlockers.length > 0}
        <Badge tone="info" label={plural(waitingBlockers.length, 'blocker')} />
      {/if}
      {#if prWatch && prWatch.blockingChecks.length > 0}
        <button
          type="button"
          class="btn small ghost"
          aria-pressed={prBlockingOnly}
          onclick={() => {
            prBlockingOnly = !prBlockingOnly;
            expanded = true;
          }}
          data-testid="ci-pr-watch-toggle"
        >
          PR #{prWatch.prNumber} blocking ({prWatch.blockingChecks.length})
        </button>
      {/if}
      {#if hasAlerts && !expanded}
        <span class="hint">Expand for details</span>
      {/if}
    </div>

    {#if expanded}
      <div class="body">
        {#if prWatch && prWatch.blockingChecks.length > 0}
          <div class="sec" data-testid="ci-pr-watch">
            <div class="sec-head">
              <strong>PR #{prWatch.prNumber} blocking checks</strong>
              <Badge
                tone={prWatch.mergeState === 'ready' ? 'ok' : prWatch.mergeState === 'blocked' ? 'bad' : 'warn'}
                label={prWatch.mergeState}
              />
              <span class="meta">{prWatch.ignoredNonBlocking} non-blocking hidden</span>
            </div>
            <ul class="list">
              {#each prWatch.blockingChecks as chk (`${chk.runId ?? chk.checkRunId ?? 'unknown'}:${chk.checkName}`)}
                <li>
                  <span class="mono">{chk.checkName}</span>
                  <span class="meta">{chk.attempt != null ? `attempt ${chk.attempt}` : 'attempt unknown'} @ {shortRev(chk.revision)} · {chk.conclusion ?? chk.status}</span>
                </li>
              {/each}
            </ul>
          </div>
        {:else if prWatchNote}
          <div class="sec" data-testid="ci-pr-watch-note">
            <div class="sec-head"><strong>PR blocking checks</strong></div>
            <p class="note">{prWatchNote}</p>
          </div>
        {/if}

        {#if !prBlockingOnly}
          {#if queueWait && (queueWait.labels.length > 0 || queueWait.unavailableTimingCount > 0)}
            <div class="sec" data-testid="ci-queue-wait">
              <div class="sec-head"><strong>Queue wait by runner label</strong></div>
              {#if queueWait.labels.length > 0}
                <ul class="list">
                  {#each queueWait.labels as lbl (lbl.label)}
                    <li>
                      <span class="mono">{lbl.label}</span>
                      <span class="meta">
                        median {durationText(lbl.medianWaitMs)} · max {durationText(lbl.maxWaitMs)} · {plural(lbl.jobCount, 'job')}{lbl.waitingCount > 0 ? ` · ${lbl.waitingCount} waiting` : ''}
                      </span>
                    </li>
                  {/each}
                </ul>
              {/if}
              {#if queueWait.unavailableTimingCount > 0}
                <p class="note">Queue wait timing unavailable for {plural(queueWait.unavailableTimingCount, 'job')} (per-job queue timestamps not reported).</p>
              {/if}
            </div>
          {/if}

          {#if stageBaselines && matchedStageBaselines.length > 0}
            <div class="sec" data-testid="ci-stage-baselines">
              <div class="sec-head">
                <strong>Stage timing vs {stageBaselines.branch || 'branch'} baseline</strong>
              </div>
              <ul class="list">
                {#each matchedStageBaselines as row (row.stageName)}
                  <li>
                    <span>{row.stageName}</span>
                    <span class="meta" class:warn-text={row.regressed}>
                      {durationText(row.currentMs)} vs {durationText(row.baselineMedianMs ?? 0)}
                      {#if row.deltaPct !== null}({row.deltaPct >= 0 ? '+' : ''}{row.deltaPct}%){/if}
                    </span>
                  </li>
                {/each}
              </ul>
            </div>
          {/if}

          {#if pipelineDiff}
            <div class="sec" data-testid="ci-pipeline-diff">
              <div class="sec-head">
                <strong>Pipeline definition vs last green ({shortRev(pipelineDiff.lastGreenRevision)} → {shortRev(binding.revision)})</strong>
                <span class="meta mono">{pipelineDiff.filePath}</span>
                {#if pipelineDiff.changed}
                  <Badge tone="info" label="+{pipelineDiff.addedLines} −{pipelineDiff.removedLines}" />
                {:else}
                  <Badge tone="ok" variant="outline" label="Unchanged" />
                {/if}
              </div>
              {#if pipelineDiff.changed && pipelineDiff.highlights.length > 0}
                <ul class="list">
                  {#each pipelineDiff.highlights.slice(0, 12) as h, idx (`${h.line}-${h.kind}-${idx}`)}
                    <li>
                      <span class="mono">{h.kind === 'added' ? '+' : '−'} L{h.line} {h.text}</span>
                      <Badge tone="neutral" variant="outline" label={h.category} />
                    </li>
                  {/each}
                </ul>
              {/if}
            </div>
          {/if}

          {#if paramComparison || comparableBuilds.length > 0}
            <div class="sec" data-testid="ci-param-comparison">
              <div class="sec-head">
                <strong>Sanitized parameters comparison</strong>
                {#if comparableBuilds.length > 0 && oncomparebuild}
                  <select
                    class="cmp-select"
                    aria-label="Compare parameters against build"
                    value={selectedCompareId}
                    onchange={(e) => oncomparebuild(e.currentTarget.value)}
                    data-testid="ci-param-compare-select"
                  >
                    <option value="">Select comparable build…</option>
                    {#each comparableBuilds as cb (cb.id)}
                      <option value={cb.id}>{cb.label}</option>
                    {/each}
                  </select>
                {/if}
              </div>
              {#if paramComparison}
                <p class="note">
                  {plural(paramComparison.changedCount, 'difference')}{paramComparison.redactedCount > 0 ? ` · ${plural(paramComparison.redactedCount, 'secret')} redacted` : ''}
                  · {paramComparison.leftLabel ?? 'Manual'} ({shortRev(paramComparison.manualBinding.revision)}) vs {paramComparison.rightLabel ?? 'Triggered'} ({shortRev(paramComparison.triggeredBinding.revision)})
                </p>
                <ul class="list">
                  {#each paramComparison.rows.filter((r) => r.status !== 'unchanged') as r (r.name)}
                    <li>
                      <span class="mono">{r.name}</span>
                      <span class="meta mono">
                        {paramComparison.leftLabel ?? 'Manual'}: {r.manualValue ?? '—'} → {paramComparison.rightLabel ?? 'Triggered'}: {r.triggeredValue ?? '—'} ({r.status})
                      </span>
                    </li>
                  {/each}
                </ul>
              {/if}
            </div>
          {/if}

          {#if inheritedInputs && (inheritedInputs.inputs.length > 0 || inheritedInputs.secretsInherited)}
            <div class="sec" data-testid="ci-inherited-inputs">
              <div class="sec-head">
                <strong>Reusable workflow inherited inputs</strong>
                {#if inheritedInputs.secretsInherited}
                  <Badge tone="neutral" variant="outline" label="secrets: inherit" />
                {/if}
              </div>
              <ul class="list">
                {#each inheritedInputs.inputs as inp (`${inp.callerJob}:${inp.name}`)}
                  <li>
                    <span class="mono">{inp.callerJob}.{inp.name} = {inp.effectiveValue ?? '—'}</span>
                    <span class="meta">
                      {inp.source} · {inp.reusableWorkflow}
                    </span>
                  </li>
                {/each}
              </ul>
            </div>
          {/if}

          {#if currentMatrix && matrixEstimate}
            <div class="sec" data-testid="ci-matrix-estimator">
              <div class="sec-head">
                <strong>Matrix concurrency estimator</strong>
                <span class="meta">
                  {matrixEstimate.currentCombinations} → {matrixEstimate.proposedCombinations} combinations · peak {matrixEstimate.proposedPeakSlots} slots ({matrixEstimate.deltaSlots >= 0 ? '+' : ''}{matrixEstimate.deltaSlots}) · {matrixEstimate.estimatedRunnerMinutesDelta >= 0 ? '+' : ''}{matrixEstimate.estimatedRunnerMinutesDelta} runner-min
                </span>
                {#if matrixEstimate.exceedsPoolCapacity}
                  <Badge tone="warn" label="Exceeds pool capacity" />
                {/if}
              </div>
              <div class="matrix-form">
                <input
                  dir="ltr"
                  class="m-input"
                  aria-label="Proposed axis name"
                  placeholder="Axis (e.g. os)"
                  bind:value={proposedAxisName}
                  data-testid="ci-matrix-axis-name"
                />
                <input
                  dir="ltr"
                  class="m-input grow"
                  aria-label="Proposed axis values (comma-separated)"
                  placeholder="Add values (e.g. windows-2022, macos-15)"
                  bind:value={proposedAxisValues}
                  data-testid="ci-matrix-axis-values"
                />
                <input
                  dir="ltr"
                  class="m-input narrow"
                  aria-label="Max parallel"
                  placeholder="max-parallel"
                  bind:value={proposedMaxParallel}
                  data-testid="ci-matrix-max-parallel"
                />
                <input
                  dir="ltr"
                  class="m-input narrow"
                  aria-label="Runner pool capacity"
                  placeholder="pool cap"
                  bind:value={proposedPoolCapacity}
                  data-testid="ci-matrix-pool-cap"
                />
              </div>
            </div>
          {/if}

          {#if testDurationDelta}
            <div class="sec" data-testid="ci-test-duration-delta">
              <div class="sec-head">
                <strong>Tests &amp; duration change</strong>
                {#if testDurationDelta.suspiciousCoverageDrop}
                  <Badge tone="warn" label="Coverage drop risk" />
                {/if}
              </div>
              <p class="note">{testDurationDelta.summary}</p>
            </div>
          {/if}

          {#if missingTests.length > 0}
            <div class="sec" data-testid="ci-missing-tests">
              <div class="sec-head"><strong>Missing test reports</strong></div>
              <ul class="list">
                {#each missingTests as m (m.jobId)}
                  <li class="warn-text">{m.reason}</li>
                {/each}
              </ul>
            </div>
          {/if}

          {#if assertionTargets.length > 0}
            <div class="sec" data-testid="ci-assertion-targets">
              <div class="sec-head">
                <strong>Failed assertions{binding.revision ? ` at ${shortRev(binding.revision)}` : ' (revision unavailable)'}</strong>
              </div>
              <ul class="list">
                {#each assertionTargets.slice(0, 6) as t (`${t.path}:${t.line}`)}
                  <li class="row-actions">
                    <span class="mono">{t.path}:{t.line}</span>
                    <div class="acts">
                      {#if onopenassertion}
                        <button
                          type="button"
                          class="btn small ghost"
                          disabled={!t.revisionAvailable}
                          title={t.revisionAvailable ? `Open ${t.path}:${t.line} at ${shortRev(t.revision)}` : 'Checkout revision SHA unavailable'}
                          onclick={() => onopenassertion(t)}
                        >
                          {t.revisionAvailable ? `Open @ ${shortRev(t.revision)}` : 'Revision unavailable'}
                        </button>
                      {:else if t.blobUrl}
                        <button type="button" class="btn small ghost" onclick={() => void openExternal(t.blobUrl!)}>
                          Open @ {shortRev(t.revision)}
                        </button>
                      {/if}
                      <button
                        type="button"
                        class="icon-btn"
                        disabled={!t.revisionAvailable || !t.gitShowCommand}
                        aria-label="Copy git show command for {t.path}"
                        title={t.revisionAvailable && t.gitShowCommand ? `Copy ${t.gitShowCommand}` : 'Checkout revision SHA unavailable'}
                        onclick={() => t.gitShowCommand && void copyWithToast(t.gitShowCommand, 'git show command')}
                      >
                        <Icon name="copy" size={12} />
                      </button>
                    </div>
                  </li>
                {/each}
              </ul>
            </div>
          {/if}

          {#if siblingBreakdown && (siblingBreakdown.canceledSiblings.length > 0 || siblingBreakdown.unrelatedCancellations.length > 0)}
            <div class="sec" data-testid="ci-canceled-siblings">
              <div class="sec-head"><strong>Failing jobs vs canceled siblings</strong></div>
              <p class="note">{siblingBreakdown.summary}</p>
              {#if siblingBreakdown.unrelatedCancellations.length > 0}
                <ul class="list">
                  {#each siblingBreakdown.unrelatedCancellations as uc (uc.id)}
                    <li>
                      <span class="mono">{uc.name}</span>
                      <span class="meta">{uc.causeLabel}</span>
                    </li>
                  {/each}
                </ul>
              {/if}
            </div>
          {/if}

          {#if flakyByImage.length > 0}
            <div class="sec" data-testid="ci-flaky-by-image">
              <div class="sec-head"><strong>Flaky cases by runner image</strong></div>
              <ul class="list">
                {#each flakyByImage as g (g.runnerImage)}
                  <li>
                    <span class="mono">{g.runnerImage === 'runner image unavailable' ? 'Runner image unavailable' : g.runnerImage}</span>
                    <span class="meta">
                      {Math.round(g.flakeRate * 100)}% flake ({g.failures}F/{g.passes}P) · {g.flakyCases.join(', ')}
                    </span>
                  </li>
                {/each}
              </ul>
            </div>
          {/if}

          {#if skippedJobs.length > 0}
            <div class="sec" data-testid="ci-skipped-jobs">
              <div class="sec-head"><strong>Conditional skipped jobs</strong></div>
              <ul class="list">
                {#each skippedJobs as s (s.jobKey)}
                  <li>
                    <span class="mono">{s.jobName}</span>
                    <span class="meta">{s.reason}</span>
                  </li>
                {/each}
              </ul>
            </div>
          {/if}

          {#if waitingBlockers.length > 0}
            <div class="sec" data-testid="ci-waiting-blockers">
              <div class="sec-head"><strong>Waiting approvals &amp; resources</strong></div>
              <ul class="list">
                {#each waitingBlockers as b (b.jobId)}
                  <li class="row-actions">
                    <span>{b.jobName} · <span class="meta">{b.actionLabel}</span></span>
                    {#if b.blockerKind === 'environment_approval' && b.confirmed !== false && b.environmentId !== undefined && onreview}
                      <button type="button" class="btn small" onclick={() => onreview(b.environmentId)}>Review…</button>
                    {/if}
                  </li>
                {/each}
              </ul>
            </div>
          {/if}

          {#if expiryReminders.length > 0}
            <div class="sec" data-testid="ci-expiry-reminders">
              <div class="sec-head"><strong>Artifact expiry reminders</strong></div>
              <ul class="list">
                {#each expiryReminders as r (`${r.investigationId}:${r.artifactName}`)}
                  <li class="row-actions">
                    <span>
                      <span class="mono">{r.artifactName}</span>
                      <span class="meta warn-text"> · {r.recommendedAction}</span>
                    </span>
                    {#if onresolveinvestigation}
                      <button
                        type="button"
                        class="btn small ghost"
                        onclick={() => onresolveinvestigation(r.investigationId)}
                        data-testid="ci-expiry-resolve"
                      >
                        Mark resolved
                      </button>
                    {/if}
                  </li>
                {/each}
              </ul>
            </div>
          {/if}
        {/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  .insights {
    margin-block: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 10px;
  }
  .toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    background: transparent;
    border: 0;
    padding: 0;
    color: var(--text);
    cursor: pointer;
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .title {
    color: var(--text);
  }
  .hint,
  .meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .body {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-block: 8px;
    padding-inline: 10px;
    border-top: 1px solid var(--separator);
  }
  .sec {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .sec-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .sec-head strong {
    font-weight: 600;
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .list li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .row-actions .acts {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .note {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
  .warn-text {
    color: var(--warning);
  }
  .cmp-select {
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
  }
  .matrix-form {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .m-input {
    font-size: var(--fs-xs);
    padding-block: 4px;
    padding-inline: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    inline-size: 112px;
  }
  .m-input.grow {
    flex: 1;
    min-inline-size: 150px;
  }
  .m-input.narrow {
    inline-size: 88px;
  }
</style>
