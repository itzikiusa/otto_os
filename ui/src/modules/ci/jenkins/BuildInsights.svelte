<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { isAbortError } from '../../../lib/api/client';
  import { jenkinsExtApi } from './jenkinsExtApi';
  import type { JenkinsBuildFacts, JenkinsBuildViewExt } from '../../../lib/api/types';
  import type { BuildInputs } from './input/buildInputs.svelte';
  import CiRunInsightsCard from '../CiRunInsightsCard.svelte';
  import {
    assertionsFromJenkinsTests,
    buildJenkinsParamComparison,
    compareStageTimingAgainstBaselines,
    compareTestCountsAndDuration,
    detectMissingTestReports,
    groupFlakyCasesByRunnerImage,
    linkWaitingJobsToBlockers,
    selectJenkinsComparableBuild,
    stageBaselineHistoryFromJenkinsFacts,
    stageSamplesFromJenkinsBuild,
    type AssertionRevisionTarget,
    type PipelineDefinitionDiff,
    type AttemptRevisionBinding,
  } from '../p5InsightsModel';
  import { ciInvestigationTracker } from '../investigationTracker.svelte';

  let {
    p5Binding,
    view,
    controller,
    job,
    inputs,
    recent,
    facts,
    canInspect,
    inspectRevision,
  }: {
    p5Binding: AttemptRevisionBinding;
    view: JenkinsBuildViewExt;
    controller: string;
    job: string;
    inputs?: BuildInputs;
    recent: JenkinsBuildFacts[];
    facts?: JenkinsBuildFacts;
    canInspect: boolean;
    inspectRevision: (target: AssertionRevisionTarget) => void;
  } = $props();

  const d = $derived(view.detail);
  const tests = $derived(view.tests);
  const p5StageBaselines = $derived(
    compareStageTimingAgainstBaselines(p5Binding, d.branch ?? '', stageSamplesFromJenkinsBuild(p5Binding, d.branch ?? '', view.stages.stages), stageBaselineHistoryFromJenkinsFacts(recent)),
  );
  const p5MissingTests = $derived(
    detectMissingTestReports(p5Binding, [{ jobId: `${job}#${d.number}`, jobName: job, succeeded: d.result === 'SUCCESS', reportedTests: tests ? tests.passed + tests.failed + tests.skipped : null, revision: p5Binding.revision, attempt: p5Binding.attempt }]),
  );
  const p5Assertions = $derived(assertionsFromJenkinsTests(p5Binding, tests));
  const p5Waiting = $derived(linkWaitingJobsToBlockers(p5Binding, { jenkinsInputs: inputs?.pending ?? [] }));

  // Server-backed Jenkins analysis insights: pipeline definition diff (OT-25.11) + test baseline (OT-25.21).
  let serverBuildAnalysis = $state.raw<Awaited<ReturnType<typeof jenkinsExtApi.buildAnalysis>> | null>(null);
  let analysisAc: AbortController | null = null;
  let analysisSeq = 0;
  onDestroy(() => {
    analysisAc?.abort();
    analysisSeq++;
  });
  const jkAnalysisKey = $derived(!d.building ? `${controller}|${job}|${d.number}` : '');
  $effect(() => {
    const k = jkAnalysisKey;
    untrack(() => {
      analysisAc?.abort();
      serverBuildAnalysis = null;
      if (!k) return;
      const ac = new AbortController();
      analysisAc = ac;
      const seq = ++analysisSeq;
      void jenkinsExtApi
        .buildAnalysis(controller, job, d.number, true, ac.signal)
        .then((res) => {
          if (!ac.signal.aborted && seq === analysisSeq) serverBuildAnalysis = res;
        })
        .catch((e) => {
          if (!isAbortError(e) && seq === analysisSeq) serverBuildAnalysis = null;
        });
    });
  });

  const p5PipelineDiff = $derived.by((): PipelineDefinitionDiff | null => {
    const pd = serverBuildAnalysis?.pipeline_diff;
    if (!pd) return null;
    return {
      binding: p5Binding,
      lastGreenRevision: pd.last_green_revision || `build-${pd.last_green_number}`,
      filePath: pd.file_path,
      changed: pd.changed,
      addedLines: pd.added_lines,
      removedLines: pd.removed_lines,
      highlights: pd.highlights,
    };
  });

  const p5TestDurationDelta = $derived.by(() => {
    const base = serverBuildAnalysis?.test_baseline;
    if (!tests || !base) return null;
    return compareTestCountsAndDuration(
      p5Binding,
      {
        passed: tests.passed,
        failed: tests.failed,
        skipped: tests.skipped,
        durationMs: d.duration_ms,
        revision: p5Binding.revision,
        attempt: p5Binding.attempt,
      },
      {
        passed: base.passed,
        failed: base.failed,
        skipped: base.skipped,
        durationMs: base.duration_ms,
        revision: base.revision,
        attempt: base.number,
      },
    );
  });

  // OT-25.08: Group real case-level outcomes by actual runner image (never branch or stage names).
  const p5FlakyByImage = $derived.by(() => {
    const serverSamples = serverBuildAnalysis?.flaky_samples ?? [];
    if (serverSamples.length === 0) return [];
    return groupFlakyCasesByRunnerImage(
      p5Binding,
      serverSamples.map((s) => ({
        caseName: s.case_name,
        runnerImage: s.image_available ? s.runner_image : 'runner image unavailable',
        passed: s.passed,
        revision: s.revision,
        attempt: s.attempt,
      })),
    );
  });

  // OT-25.12: Compare sanitized parameters using trigger metadata to identify manual vs automated sides.
  let selectedCompareBuildNo = $state('');
  const comparableBuilds = $derived(
    recent
      .filter((r) => r.number !== d.number && (r.parameters?.length ?? 0) > 0)
      .slice(0, 12)
      .map((r) => ({
        id: String(r.number),
        label: `#${r.number}${r.started_by ? ` · ${r.started_by}` : ''}${r.result ? ` (${r.result})` : ''}`,
      })),
  );
  const autoCompareFact = $derived(
    selectJenkinsComparableBuild(
      { number: d.number, causes: d.causes, started_by: facts?.started_by },
      recent,
      selectedCompareBuildNo || undefined,
    ),
  );
  const p5ParamComparison = $derived.by(() => {
    if (!autoCompareFact || (d.parameters.length === 0 && (autoCompareFact.parameters?.length ?? 0) === 0)) {
      return null;
    }
    const curParams: Record<string, string> = {};
    for (const p of d.parameters) {
      curParams[p.name] = p.secret ? '[redacted]' : String(p.value ?? '');
    }
    const otherParams: Record<string, string> = {};
    for (const p of autoCompareFact.parameters ?? []) {
      otherParams[p.name] = p.secret ? '[redacted]' : String(p.value ?? '');
    }
    const cmp = buildJenkinsParamComparison({
      currentBinding: p5Binding,
      currentNumber: d.number,
      currentCauses: d.causes,
      currentStartedBy: facts?.started_by,
      currentParams: curParams,
      otherBinding: {
        buildId: `${job}#${autoCompareFact.number}`,
        revision: autoCompareFact.commit ?? '',
        attempt: autoCompareFact.number,
        provider: 'jenkins',
      },
      otherNumber: autoCompareFact.number,
      otherStartedBy: autoCompareFact.started_by,
      otherParams,
    });
    return cmp.changedCount > 0 || !!selectedCompareBuildNo ? cmp : null;
  });
</script>

<CiRunInsightsCard
  binding={p5Binding}
  stageBaselines={p5StageBaselines}
  missingTests={p5MissingTests}
  assertionTargets={p5Assertions}
  flakyByImage={p5FlakyByImage}
  testDurationDelta={p5TestDurationDelta}
  pipelineDiff={p5PipelineDiff}
  paramComparison={p5ParamComparison}
  {comparableBuilds}
  selectedCompareId={selectedCompareBuildNo || (autoCompareFact ? String(autoCompareFact.number) : '')}
  oncomparebuild={(id) => (selectedCompareBuildNo = id)}
  waitingBlockers={p5Waiting}
  onresolveinvestigation={(id) => ciInvestigationTracker.markResolved(id, true)}
  onopenassertion={canInspect ? (target) => inspectRevision(target) : undefined}
/>
