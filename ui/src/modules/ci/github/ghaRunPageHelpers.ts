// Pure insight derivations and cross-attempt log search helpers extracted from
// GhaRunPage.svelte to keep the page component focused on presentation & state.

import type { GhaWorkflowInsights as ServerWorkflowInsights } from '../../../lib/api/types/ci-analysis';
import { ghaApi } from '../../../lib/api/gha';
import type { GhaArtifact, GhaRunView } from '../../../lib/api/types';
import { logApiAt } from '../jenkins/log/logApi';
import type { FailureIsolation } from '../ciAnalysisModel';
import {
  buildInvestigationArtifactExpiryRefs,
  compareSanitizedBuildParameters,
  compareTestCountsAndDuration,
  computeArtifactExpiryReminders,
  computeQueueWaitByLabel,
  deriveCurrentMatrixSpecFromJobs,
  deriveGhaJobTestReportInputs,
  detectMissingTestReports,
  distinguishCanceledSiblingsFromFailures,
  explainConditionalSkippedJobs,
  groupFlakyCasesByRunnerImage,
  linkWaitingJobsToBlockers,
  queueInputsFromGhaJobs,
  searchLogsAcrossAttempts,
  type ArtifactExpiryReminder,
  type AttemptLogBundle,
  type AttemptRevisionBinding,
  type CrossAttemptLogSearchResult,
  type InheritedWorkflowInputsReport,
  type MatrixSpec,
  type MissingTestReportFlag,
  type SanitizedParamComparison,
  type PipelineDefinitionDiff,
  type PrBlockingChecksWatch,
  type QueueWaitByLabelReport,
  type RunnerImageFlakeGroup,
  type SiblingCancellationBreakdown,
  type SkippedJobExplanation,
  type TestCountDurationDelta,
  type WaitingJobBlockerLink,
} from '../p5InsightsModel';
import { runMs } from './ghaModel';

export interface RunAnnotationEntry {
  job_id: number;
  title?: string;
  message: string;
}

export interface ArtifactProvenanceEntry {
  run_attempt?: number;
  source_commit_sha?: string;
}

export interface TrackedRunInvestigation {
  readonly investigationId: string;
  readonly resolved: boolean;
  readonly revision: string;
  readonly attempt: number;
}

export interface GhaRunStaticInsights {
  readonly missingTests: readonly MissingTestReportFlag[];
  readonly siblingBreakdown: SiblingCancellationBreakdown;
  readonly skippedJobs: readonly SkippedJobExplanation[];
  readonly waitingBlockers: readonly WaitingJobBlockerLink[];
  readonly flakyByImage: readonly RunnerImageFlakeGroup[];
  readonly pipelineDiff: PipelineDefinitionDiff | null;
  readonly paramComparison: SanitizedParamComparison | null;
  readonly inheritedInputs: InheritedWorkflowInputsReport | null;
  readonly matrixInfo: { spec: MatrixSpec; observedVariantDurationMs: number } | null;
  readonly prWatch: PrBlockingChecksWatch | null;
  readonly prWatchNote: string;
}

export interface GhaRunTimedInsights {
  readonly queueWait: QueueWaitByLabelReport;
  readonly testDurationDelta: TestCountDurationDelta | null;
  readonly expiryReminders: readonly ArtifactExpiryReminder[];
}

export function deriveGhaRunStaticInsights(opts: {
  readonly view: GhaRunView;
  readonly binding: AttemptRevisionBinding;
  readonly effectiveIsolation: FailureIsolation;
  readonly serverInsights: ServerWorkflowInsights | null;
  readonly runArtifacts: readonly GhaArtifact[];
  readonly runAnnotations: readonly RunAnnotationEntry[];
}): GhaRunStaticInsights {
  const { view, binding, effectiveIsolation, serverInsights, runArtifacts, runAnnotations } = opts;
  const run = view.run;

  const missingTests = detectMissingTestReports(
    binding,
    deriveGhaJobTestReportInputs(binding, view.jobs, {
      artifacts: runArtifacts,
      annotations: runAnnotations,
      runAttempts: run.attempts,
    }),
  );

  const siblingBreakdown = distinguishCanceledSiblingsFromFailures(
    binding,
    view.jobs.map((j) => {
      const gnode = view.graph.nodes.find((n) => n.key === j.node);
      return {
        id: String(j.id),
        name: j.name,
        conclusion: j.conclusion,
        nodeKey: j.node ?? null,
        needs: gnode?.needs ?? [],
        matrix: gnode?.matrix ?? false,
        revision: run.head_sha,
        attempt: j.run_attempt,
      };
    }),
    effectiveIsolation,
  );

  const skippedJobs: readonly SkippedJobExplanation[] =
    serverInsights && serverInsights.skipped_jobs.length > 0
      ? serverInsights.skipped_jobs.map((s) => ({
          jobKey: s.job_key,
          jobName: s.job_name,
          category: s.category,
          conditionExpr: s.condition_expr,
          reason: s.reason,
          binding,
        }))
      : explainConditionalSkippedJobs(
          binding,
          { eventName: run.event, branch: run.head_branch },
          view.jobs.map((j) => ({
            jobKey: j.node ?? String(j.id),
            jobName: j.name,
            conclusion: j.conclusion,
            needs: view.graph.nodes.find((n) => n.key === j.node)?.needs ?? [],
            revision: run.head_sha,
            attempt: j.run_attempt,
          })),
        );

  const waitingBlockers = linkWaitingJobsToBlockers(binding, {
    ghaJobs: view.jobs,
    ghaPending: view.pending,
    ghaJobEnvironments: serverInsights?.job_environments ?? {},
  });

  const flakyByImage = groupFlakyCasesByRunnerImage(
    binding,
    (serverInsights?.flaky_samples ?? []).map((s) => ({
      caseName: s.case_name,
      runnerImage: s.image_available === false ? 'runner image unavailable' : s.runner_image,
      passed: s.passed,
      revision: s.revision,
      attempt: s.attempt,
    })),
  );

  const pd = serverInsights?.pipeline_diff;
  const pipelineDiff: PipelineDefinitionDiff | null = pd
    ? {
        binding,
        lastGreenRevision: pd.last_green_revision,
        filePath: pd.file_path,
        changed: pd.changed,
        addedLines: pd.added_lines,
        removedLines: pd.removed_lines,
        highlights: pd.highlights,
      }
    : null;

  let paramComparison: SanitizedParamComparison | null = null;
  if (serverInsights?.comparable_run) {
    const curInputs = serverInsights.workflow_inputs ?? {};
    const cmpRun = serverInsights.comparable_run;
    if (Object.keys(curInputs).length > 0 || Object.keys(cmpRun.inputs).length > 0) {
      const isManualCur = run.event === 'workflow_dispatch';
      const cmpBinding: AttemptRevisionBinding = {
        buildId: String(cmpRun.run_id),
        revision: cmpRun.revision,
        attempt: cmpRun.attempt,
        provider: 'github_actions',
      };
      paramComparison = isManualCur
        ? compareSanitizedBuildParameters(binding, curInputs, cmpBinding, cmpRun.inputs)
        : compareSanitizedBuildParameters(cmpBinding, cmpRun.inputs, binding, curInputs);
    }
  }

  const inh = serverInsights?.inherited_inputs;
  const inheritedInputs: InheritedWorkflowInputsReport | null = inh
    ? {
        binding,
        secretsInherited: inh.secrets_inherited,
        inputs: inh.inputs.map((i) => ({
          callerJob: i.caller_job,
          reusableWorkflow: i.reusable_workflow,
          name: i.name,
          effectiveValue: i.effective_value ?? null,
          source: i.source,
          required: i.required,
          redacted: i.redacted,
        })),
      }
    : null;

  const matrixKeys = new Set(view.graph.nodes.filter((n) => n.matrix).map((n) => n.key));
  const derivedMatrix = deriveCurrentMatrixSpecFromJobs(view.jobs, matrixKeys);
  const srvMatrix = serverInsights?.current_matrix;
  const matrixInfo = srvMatrix
    ? {
        spec: {
          axes: srvMatrix.axes,
          includeCount: srvMatrix.include_count,
          excludeCount: srvMatrix.exclude_count,
          maxParallel: srvMatrix.max_parallel ?? null,
        },
        observedVariantDurationMs: derivedMatrix?.observedVariantDurationMs ?? 60_000,
      }
    : derivedMatrix;

  const pw = serverInsights?.pr_watch;
  const prWatch: PrBlockingChecksWatch | null = pw
    ? {
        prNumber: pw.pr_number,
        prHeadSha: pw.pr_head_sha,
        mergeState: pw.merge_state,
        blockingChecks: pw.blocking_checks.map((c) => ({
          checkName: c.check_name,
          runId: c.run_id ?? null,
          checkRunId: typeof c.check_run_id === 'number' ? c.check_run_id : null,
          attempt: c.attempt ?? null,
          revision: c.revision,
          status: c.status,
          conclusion: c.conclusion,
        })),
        ignoredNonBlocking: pw.ignored_non_blocking,
        staleChecksExcluded: pw.stale_checks_excluded,
      }
    : null;

  let prWatchNote = '';
  if (run.pull_requests.length > 0 && serverInsights && !prWatch) {
    const prNum = run.pull_requests[0];
    if (serverInsights.pr_watch_status === 'checks_unavailable') {
      prWatchNote = `Required status checks are configured for PR #${prNum}, but check-run results at HEAD could not be retrieved.`;
    } else if (serverInsights.pr_watch_status === 'no_required_checks' || serverInsights.pr_required_checks_verified) {
      prWatchNote = `PR #${prNum} has no required branch-protection status checks configured.`;
    } else {
      prWatchNote = `Required status checks for PR #${prNum} could not be verified from branch protection; optional jobs are not treated as blockers.`;
    }
  }

  return {
    missingTests,
    siblingBreakdown,
    skippedJobs,
    waitingBlockers,
    flakyByImage,
    pipelineDiff,
    paramComparison,
    inheritedInputs,
    matrixInfo,
    prWatch,
    prWatchNote,
  };
}

export function deriveGhaRunTimedInsights(opts: {
  readonly view: GhaRunView;
  readonly binding: AttemptRevisionBinding;
  readonly attempt: number;
  readonly nowMs: number;
  readonly dependentNodeKeys: ReadonlySet<string>;
  readonly serverInsights: ServerWorkflowInsights | null;
  readonly trackedInvestigations: readonly TrackedRunInvestigation[];
  readonly runArtifacts: readonly GhaArtifact[];
  readonly artifactProvenanceById: ReadonlyMap<string, ArtifactProvenanceEntry>;
}): GhaRunTimedInsights {
  const {
    view,
    binding,
    attempt,
    nowMs,
    dependentNodeKeys,
    serverInsights,
    trackedInvestigations,
    runArtifacts,
    artifactProvenanceById,
  } = opts;
  const run = view.run;

  const queueWait = computeQueueWaitByLabel(
    binding,
    queueInputsFromGhaJobs(binding, run.created_at, view.jobs, nowMs, {
      runStartedAt: run.run_started_at,
      dependentNodeKeys,
    }),
  );

  // OT-25.21: Compare actual test-case counts from matched reports only (never job counts).
  let testDurationDelta: TestCountDurationDelta | null = null;
  const cur = serverInsights?.current_test_counts;
  const base = serverInsights?.test_baseline;
  if (cur && base && run.status === 'completed') {
    testDurationDelta = compareTestCountsAndDuration(
      binding,
      {
        passed: cur.passed,
        failed: cur.failed,
        skipped: cur.skipped,
        durationMs: run.duration_ms ?? runMs(run, nowMs),
        revision: run.head_sha,
        attempt,
      },
      {
        passed: base.passed,
        failed: base.failed,
        skipped: base.skipped,
        durationMs: base.duration_ms,
        revision: base.revision,
        attempt: base.attempt,
      },
    );
  }

  // OT-25.20: Match tracked investigations and artifacts strictly to the selected attempt & revision.
  let expiryReminders: readonly ArtifactExpiryReminder[] = [];
  if (trackedInvestigations.length > 0 && runArtifacts.length > 0) {
    const jobStarts = view.jobs
      .map((j) => (j.started_at ? Date.parse(j.started_at) : NaN))
      .filter(Number.isFinite);
    const jobEnds = view.jobs
      .map((j) => (j.completed_at ? Date.parse(j.completed_at) : NaN))
      .filter(Number.isFinite);
    const startMs = run.run_started_at
      ? Date.parse(run.run_started_at)
      : jobStarts.length > 0
        ? Math.min(...jobStarts)
        : undefined;
    const endMs =
      jobEnds.length > 0
        ? Math.max(...jobEnds)
        : run.status === 'completed'
          ? Date.parse(run.updated_at)
          : undefined;
    const refs = buildInvestigationArtifactExpiryRefs(trackedInvestigations, runArtifacts, nowMs, {
      binding,
      runAttempts: run.attempts,
      attemptWindow: {
        startMs: Number.isFinite(startMs) ? startMs : undefined,
        endMs: Number.isFinite(endMs) ? endMs : undefined,
      },
      provenanceByArtifactId: artifactProvenanceById,
    });
    expiryReminders = computeArtifactExpiryReminders(refs, nowMs);
  }

  return { queueWait, testDurationDelta, expiryReminders };
}

/** OT-25.19: Cross-attempt log search across attempts of the same run & exact revision,
 *  preserving original job IDs and 1-based line numbers so jumping opens that exact job & line. */
export async function searchGhaRunLogsAcrossAttempts(opts: {
  readonly connId: string;
  readonly view: GhaRunView;
  readonly attempt: number;
  readonly jobName: string | undefined;
  readonly query: string;
  readonly matchCase: boolean;
  readonly signal: AbortSignal;
}): Promise<CrossAttemptLogSearchResult> {
  const { connId, view, attempt, jobName, query, matchCase, signal } = opts;
  const run = view.run;
  if (!jobName) {
    return searchLogsAcrossAttempts(String(run.id), run.head_sha, [], query, { matchCase });
  }
  const bundles: AttemptLogBundle[] = [];
  const attemptNumbers = Array.from({ length: run.attempts }, (_, i) => i + 1);
  await Promise.all(
    attemptNumbers.map(async (att) => {
      try {
        const attView =
          att === attempt
            ? view
            : await ghaApi.run(connId, run.repo, run.id, att, signal);
        if (signal.aborted || attView.run.head_sha !== run.head_sha) return;
        const matchingJob = attView.jobs.find((j) => j.name === jobName);
        if (!matchingJob || matchingJob.log === 'pending') return;
        const jApi = logApiAt(ghaApi.logBase(connId), { job: run.repo, number: matchingJob.id });
        const sr = await jApi.search(query, matchCase, 0, 50, signal);
        if (signal.aborted || sr.hits.length === 0) return;
        const lines = await Promise.all(
          sr.hits.slice(0, 25).map(async (h) => {
            const lr = await jApi.lines(h.line, 1, signal).catch(() => null);
            const ln = lr?.lines[0];
            return {
              timestamp: ln?.ts ? new Date(ln.ts).toISOString() : undefined,
              stageLabel: matchingJob.name,
              rawText: ln?.text ?? query,
              lineNumber: h.line + 1,
              jobId: matchingJob.id,
              stageId: h.stage,
              blockId: h.block,
            };
          }),
        );
        bundles.push({
          buildId: String(run.id),
          attempt: att,
          revision: attView.run.head_sha,
          jobId: matchingJob.id,
          lines,
        });
      } catch {
        /* skip unreadable attempt */
      }
    }),
  );
  return searchLogsAcrossAttempts(String(run.id), run.head_sha, bundles, query, { matchCase });
}
