// Pass 5 CI Insights: Queue wait, Stage baselines, Missing test reports,
// Assertion-to-revision navigation, Flaky cases by runner image, Test count vs
// duration changes, and Canceled siblings vs failing jobs
// (OT-25.04, OT-25.05, OT-25.06, OT-25.07, OT-25.08, OT-25.21, OT-25.22).

import type {
  GhaJob,
  JenkinsBuildFacts,
  JenkinsQueueItem,
  JenkinsStage,
} from '../../../lib/api/types';
import {
  matchesBinding,
  medianNumber,
  type AttemptRevisionBinding,
} from './types.ts';

export * from './testAndFlakeInsights.ts';

// ---------------------------------------------------------------------------
// OT-25.04: Show queue wait by requested runner label
// ---------------------------------------------------------------------------

export interface QueueWaitJobInput {
  readonly jobId: string;
  readonly jobName: string;
  readonly requestedLabels: readonly string[];
  /** Per-job queue-entry timestamp (ms). Null when unavailable (never fabricated from run.created_at on dependent/retried jobs). */
  readonly queuedAtMs: number | null;
  readonly startedAtMs?: number | null;
  readonly nowMs?: number;
  /** Terminal unstarted jobs (skipped/cancelled/completed without starting) are excluded from active waits. */
  readonly terminalUnstarted?: boolean;
  readonly revision: string;
  readonly attempt: number;
}

export interface RunnerLabelQueueWait {
  readonly label: string;
  readonly jobCount: number;
  readonly waitingCount: number;
  readonly medianWaitMs: number;
  readonly maxWaitMs: number;
  readonly totalWaitMs: number;
  readonly jobIds: readonly string[];
}

export interface QueueWaitByLabelReport {
  readonly binding: AttemptRevisionBinding;
  readonly labels: readonly RunnerLabelQueueWait[];
  readonly totalJobs: number;
  readonly excludedMismatched: number;
  readonly unavailableTimingCount: number;
}

/** Extract requested runner label from a Jenkins queue item's `why` string. */
export function extractJenkinsQueueLabel(why?: string | null): string {
  if (!why) return 'unlabeled';
  const quoted = /[\u2018'"]([^'\u2019"]+)[\u2019'"]/.exec(why);
  if (quoted?.[1]?.trim()) return quoted[1].trim();
  const onLabel = /\bon\s+([a-zA-Z0-9._-]+)\b/.exec(why);
  if (onLabel?.[1]) return onLabel[1];
  return 'default';
}

export function queueInputsFromJenkinsQueue(
  binding: AttemptRevisionBinding,
  items: readonly JenkinsQueueItem[],
  nowMs: number,
): QueueWaitJobInput[] {
  return items.map((q) => ({
    jobId: String(q.id),
    jobName: q.task,
    requestedLabels: [extractJenkinsQueueLabel(q.why)],
    queuedAtMs: q.in_queue_since,
    startedAtMs: null,
    nowMs,
    revision: binding.revision,
    attempt: binding.attempt,
  }));
}

const TERMINAL_UNSTARTED_CONCLUSIONS = new Set([
  'skipped',
  'cancelled',
  'canceled',
  'neutral',
  'failure',
  'action_required',
  'stale',
  'timed_out',
  'startup_failure',
]);

export function queueInputsFromGhaJobs(
  binding: AttemptRevisionBinding,
  runCreatedAt: string,
  jobs: readonly GhaJob[],
  nowMs: number,
  opts?: {
    readonly runStartedAt?: string | null;
    readonly dependentNodeKeys?: ReadonlySet<string>;
  },
): QueueWaitJobInput[] {
  const runCreated = Date.parse(runCreatedAt);
  const runStarted = opts?.runStartedAt ? Date.parse(opts.runStartedAt) : NaN;
  const isRetry = binding.attempt > 1;

  return jobs.map((j) => {
    const started = j.started_at ? Date.parse(j.started_at) : null;
    const validStarted = started !== null && Number.isFinite(started) ? started : null;
    const conc = j.conclusion?.toLowerCase() ?? '';
    const terminalUnstarted =
      validStarted === null &&
      (j.status === 'completed' || (!!conc && TERMINAL_UNSTARTED_CONCLUSIONS.has(conc)));

    const jobCreated = j.created_at ? Date.parse(j.created_at) : NaN;
    const isDependent = !!(j.node && opts?.dependentNodeKeys?.has(j.node));

    // Use each job's own `created_at` whenever available.
    // Never assign `run.created_at` to a dependent job (which only becomes eligible after
    // upstream finishes) or to a retry attempt (which would include attempt 1's duration).
    let queuedAtMs: number | null = null;
    if (Number.isFinite(jobCreated)) {
      queuedAtMs = jobCreated;
    } else if (!isDependent && !isRetry && Number.isFinite(runCreated)) {
      queuedAtMs = runCreated;
    } else if (!isDependent && isRetry && Number.isFinite(runStarted)) {
      queuedAtMs = runStarted;
    }

    return {
      jobId: String(j.id),
      jobName: j.name,
      requestedLabels: j.labels.length > 0 ? j.labels : ['unlabeled'],
      queuedAtMs,
      startedAtMs: validStarted,
      nowMs,
      terminalUnstarted,
      revision: binding.revision,
      attempt: j.run_attempt,
    };
  });
}

export function computeQueueWaitByLabel(
  binding: AttemptRevisionBinding,
  jobs: readonly QueueWaitJobInput[],
): QueueWaitByLabelReport {
  const byLabel = new Map<string, { waitMs: number; waiting: boolean; jobId: string }[]>();
  let totalJobs = 0;
  let excludedMismatched = 0;
  let unavailableTimingCount = 0;

  for (const j of jobs) {
    if (!matchesBinding(binding, j.revision, j.attempt)) {
      excludedMismatched++;
      continue;
    }
    if (j.terminalUnstarted) {
      continue;
    }
    if (j.queuedAtMs === null || !Number.isFinite(j.queuedAtMs)) {
      unavailableTimingCount++;
      continue;
    }
    totalJobs++;
    const waiting = j.startedAtMs === undefined || j.startedAtMs === null;
    const endMs = j.startedAtMs ?? j.nowMs ?? j.queuedAtMs;
    const waitMs = Math.max(0, endMs - j.queuedAtMs);
    const labels = j.requestedLabels.length > 0 ? j.requestedLabels : ['unlabeled'];
    for (const raw of labels) {
      const label = raw.trim();
      if (!label) continue;
      const list = byLabel.get(label) ?? [];
      list.push({ waitMs, waiting, jobId: j.jobId });
      byLabel.set(label, list);
    }
  }

  const labels: RunnerLabelQueueWait[] = [...byLabel.entries()]
    .map(([label, rows]) => {
      const waits = rows.map((r) => r.waitMs);
      const waitingCount = rows.filter((r) => r.waiting).length;
      const totalWaitMs = waits.reduce((a, b) => a + b, 0);
      const maxWaitMs = Math.max(0, ...waits);
      const medianWaitMs = medianNumber(waits);
      return {
        label,
        jobCount: rows.length,
        waitingCount,
        medianWaitMs,
        maxWaitMs,
        totalWaitMs,
        jobIds: rows.map((r) => r.jobId),
      };
    })
    .sort((a, b) => b.maxWaitMs - a.maxWaitMs || a.label.localeCompare(b.label));

  return { binding, labels, totalJobs, excludedMismatched, unavailableTimingCount };
}

// ---------------------------------------------------------------------------
// OT-25.05: Compare stage timing against matched branch baselines
// ---------------------------------------------------------------------------

export interface StageTimingSample {
  readonly stageName: string;
  readonly durationMs: number;
  readonly branch: string;
  readonly revision: string;
  readonly attempt: number;
  readonly succeeded: boolean;
}

export interface StageBaselineRow {
  readonly stageName: string;
  readonly currentMs: number;
  readonly baselineMedianMs: number | null;
  readonly deltaMs: number | null;
  readonly deltaPct: number | null;
  readonly baselineSamples: number;
  readonly regressed: boolean;
}

export interface StageBaselineComparison {
  readonly binding: AttemptRevisionBinding;
  readonly branch: string;
  readonly rows: readonly StageBaselineRow[];
  readonly regressedCount: number;
}

export function stageSamplesFromJenkinsBuild(
  binding: AttemptRevisionBinding,
  branch: string,
  stages: readonly JenkinsStage[],
): StageTimingSample[] {
  return stages.map((s) => ({
    stageName: s.name,
    durationMs: Math.max(0, s.duration_ms),
    branch,
    revision: binding.revision,
    attempt: binding.attempt,
    succeeded: s.status === 'success',
  }));
}

export function stageBaselineHistoryFromJenkinsFacts(
  recent: readonly JenkinsBuildFacts[],
): StageTimingSample[] {
  const out: StageTimingSample[] = [];
  for (const b of recent) {
    const branch = (b.branch ?? '').replace(/^refs\/(?:remotes\/origin|heads)\//, '');
    for (const st of b.stages ?? []) {
      out.push({
        stageName: st.name,
        durationMs: Math.max(0, st.duration_ms),
        branch,
        revision: b.commit ?? `build-${b.number}`,
        attempt: b.number,
        succeeded: b.result === 'SUCCESS' && st.status === 'success',
      });
    }
  }
  return out;
}

export function compareStageTimingAgainstBaselines(
  binding: AttemptRevisionBinding,
  branch: string,
  currentStages: readonly StageTimingSample[],
  baselineHistory: readonly StageTimingSample[],
): StageBaselineComparison {
  const cleanBranch = branch.replace(/^refs\/(?:remotes\/origin|heads)\//, '');
  const histByStage = new Map<string, number[]>();
  for (const h of baselineHistory) {
    const hb = h.branch.replace(/^refs\/(?:remotes\/origin|heads)\//, '');
    if (hb !== cleanBranch || !h.succeeded) continue;
    if (h.revision === binding.revision && h.attempt === binding.attempt) continue;
    const arr = histByStage.get(h.stageName) ?? [];
    arr.push(Math.max(0, h.durationMs));
    histByStage.set(h.stageName, arr);
  }

  let regressedCount = 0;
  const rows: StageBaselineRow[] = [];
  for (const s of currentStages) {
    if (!matchesBinding(binding, s.revision, s.attempt)) continue;
    const hist = histByStage.get(s.stageName) ?? [];
    const baselineMedianMs = hist.length > 0 ? medianNumber(hist) : null;
    const deltaMs = baselineMedianMs !== null ? s.durationMs - baselineMedianMs : null;
    const deltaPct =
      baselineMedianMs !== null && baselineMedianMs > 0
        ? Math.round(((s.durationMs - baselineMedianMs) / baselineMedianMs) * 1000) / 10
        : null;
    const regressed = deltaMs !== null && deltaMs >= 5_000 && deltaPct !== null && deltaPct >= 25;
    if (regressed) regressedCount++;
    rows.push({
      stageName: s.stageName,
      currentMs: s.durationMs,
      baselineMedianMs,
      deltaMs,
      deltaPct,
      baselineSamples: hist.length,
      regressed,
    });
  }

  return { binding, branch: cleanBranch, rows, regressedCount };
}
