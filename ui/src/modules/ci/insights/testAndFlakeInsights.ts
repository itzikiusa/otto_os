// Pass 5 CI Test & Flake Insights: Missing test reports, Assertion-to-revision
// navigation, Flaky cases by runner image, Test count vs duration changes, and
// Canceled siblings vs failing jobs
// (OT-25.06, OT-25.07, OT-25.08, OT-25.21, OT-25.22).

import type { GhaJob, JenkinsTestSummary } from '../../../lib/api/types';
import { plural } from '../../../lib/plural.ts';
import type { FailureIsolation } from '../analysis/isolation.ts';
import {
  matchesBinding,
  shortRev,
  stripAnsiSequences,
  type AttemptRevisionBinding,
} from './types.ts';

// ---------------------------------------------------------------------------
// OT-25.06: Flag missing test reports on otherwise successful jobs
// ---------------------------------------------------------------------------

export interface JobTestReportInput {
  readonly jobId: string;
  readonly jobName: string;
  readonly succeeded: boolean;
  readonly reportedTests: number | null;
  readonly baselineMedianTests?: number | null;
  readonly revision: string;
  readonly attempt: number;
}

export interface MissingTestReportFlag {
  readonly jobId: string;
  readonly jobName: string;
  readonly reason: string;
  readonly baselineMedianTests: number | null;
  readonly binding: AttemptRevisionBinding;
}

const TEST_JOB_RE = /\b(?:test|tests|spec|specs|junit|pytest|vitest|jest|e2e|unit)\b|test/i;
const TEST_REPORT_STEP_RE = /\b(?:junit|xunit|trx|surefire|test[-_ ]?report|test[-_ ]?results?|publish[-_ ]?tests?)\b|upload.*test/i;
const TEST_REPORT_ARTIFACT_RE = /\b(?:junit|xunit|trx|surefire|test[-_ ]?report|test[-_ ]?results?|pytest|vitest|jest|playwright[-_ ]?report|coverage)\b|\.(?:xml|trx|junit)$/i;
const TEST_REPORT_ANNOTATION_RE =
  /\b(?:junit|xunit|trx|surefire|pytest|vitest|jest|playwright|test[-_ ]?report|test[-_ ]?results?|test[-_ ]?summary|\d+\s+(?:tests?\s+)?(?:passed|failed|skipped)|(?:passed|failed|skipped)\s*[:=]\s*\d+)\b/i;

export interface GhaReportArtifactInput {
  readonly id?: number;
  readonly name: string;
  readonly expired?: boolean;
  readonly created_at?: string;
  readonly run_attempt?: number;
  readonly job_id?: number;
}

export interface GhaReportAnnotationInput {
  readonly job_id: number;
  readonly title?: string;
  readonly message: string;
}

function artifactBelongsToJobAttempt(
  artifact: GhaReportArtifactInput,
  job: GhaJob,
  bindingAttempt: number,
  multiAttempt: boolean,
  allTestJobs: readonly GhaJob[],
): boolean {
  // 1. Explicit attempt check: never treat an earlier attempt's artifact as current.
  if (artifact.run_attempt !== undefined && artifact.run_attempt !== job.run_attempt) {
    return false;
  }
  // 2. Explicit job_id check when present.
  if (artifact.job_id !== undefined) {
    return artifact.job_id === job.id && (artifact.run_attempt === undefined || artifact.run_attempt === bindingAttempt);
  }

  // 3. Timestamp attribution against this job's execution window.
  const createdMs = artifact.created_at ? Date.parse(artifact.created_at) : NaN;
  const startMs = job.started_at ? Date.parse(job.started_at) : NaN;
  const endMs = job.completed_at ? Date.parse(job.completed_at) : NaN;
  const hasCreated = Number.isFinite(createdMs);
  const hasJobStart = Number.isFinite(startMs);
  const hasJobEnd = Number.isFinite(endMs);

  // If the artifact was created BEFORE this job started (e.g. attempt 1 upload) or well after it ended, reject it.
  if (hasCreated && hasJobStart && createdMs < startMs) {
    return false;
  }
  if (hasCreated && hasJobEnd && createdMs > endMs + 120_000) {
    return false;
  }

  // On a multi-attempt run, require either explicit matching `run_attempt` OR a `created_at`
  // verified inside this job's execution window. Unattributable uploads are ignored (OT-25.06).
  const attemptVerified =
    artifact.run_attempt === job.run_attempt ||
    (hasCreated && hasJobStart && createdMs >= startMs && (!hasJobEnd || createdMs <= endMs + 120_000));
  if (multiAttempt && !attemptVerified) {
    return false;
  }

  // 4. Job attribution: explicit name match, OR timestamp falls strictly inside this job's window
  //    (when no other test job claims the artifact by name).
  const an = artifact.name.toLowerCase();
  const jobNameLow = job.name.toLowerCase();
  if (an.includes(jobNameLow)) {
    return true;
  }
  const namesAnotherJob = allTestJobs.some(
    (other) => other.id !== job.id && an.includes(other.name.toLowerCase()),
  );
  if (namesAnotherJob) {
    return false;
  }
  if (attemptVerified && hasCreated && hasJobStart) {
    return true;
  }
  // Single-attempt run with no timestamps: only attribute when this is the sole test job
  // AND the job did not explicitly skip/fail its own report-upload step.
  return !multiAttempt && allTestJobs.length <= 1;
}

/** Derive real test-report evidence for GHA jobs on the selected attempt & revision
 *  (OT-25.06): ignores skipped/failed upload steps, ignores older-attempt or
 *  unattributable uploads, and ignores unrelated check annotations. */
export function deriveGhaJobTestReportInputs(
  binding: AttemptRevisionBinding,
  jobs: readonly GhaJob[],
  opts?: {
    readonly artifacts?: readonly GhaReportArtifactInput[];
    readonly annotations?: readonly GhaReportAnnotationInput[];
    readonly runAttempts?: number;
    readonly baselineMedianTests?: number | null;
  },
): JobTestReportInput[] {
  const testArtifacts = (opts?.artifacts ?? []).filter(
    (a) => !a.expired && TEST_REPORT_ARTIFACT_RE.test(a.name),
  );
  const testJobs = jobs.filter((j) => j.run_attempt === binding.attempt && TEST_JOB_RE.test(j.name));
  const multiAttempt = (opts?.runAttempts ?? 1) > 1 || binding.attempt > 1;

  // Only count check-run annotations that actually carry test-report output.
  const testReportAnnotationJobs = new Set<number>();
  for (const ann of opts?.annotations ?? []) {
    const text = `${ann.title ?? ''}\n${ann.message}`;
    if (TEST_REPORT_ANNOTATION_RE.test(text)) {
      testReportAnnotationJobs.add(ann.job_id);
    }
  }

  return jobs.map((j) => {
    const succeeded = j.conclusion === 'success';
    // Only count a report-publishing step when it actually RAN and SUCCEEDED (never skipped!).
    const reportSteps = j.steps.filter((s) => TEST_REPORT_STEP_RE.test(s.name));
    const succeededReportStep = reportSteps.some(
      (s) => s.status === 'completed' && s.conclusion === 'success',
    );
    const allReportStepsSkippedOrFailed =
      reportSteps.length > 0 && !succeededReportStep;
    const hasTestAnnotation = testReportAnnotationJobs.has(j.id);
    const matchedArtifact =
      !allReportStepsSkippedOrFailed &&
      testArtifacts.some((a) =>
        artifactBelongsToJobAttempt(a, j, binding.attempt, multiAttempt, testJobs),
      );
    const hasEvidence = succeededReportStep || hasTestAnnotation || matchedArtifact;
    return {
      jobId: String(j.id),
      jobName: j.name,
      succeeded,
      reportedTests: hasEvidence ? 1 : 0,
      baselineMedianTests: opts?.baselineMedianTests ?? null,
      revision: binding.revision,
      attempt: j.run_attempt,
    };
  });
}

export function detectMissingTestReports(
  binding: AttemptRevisionBinding,
  jobs: readonly JobTestReportInput[],
): readonly MissingTestReportFlag[] {
  const out: MissingTestReportFlag[] = [];
  for (const j of jobs) {
    if (!matchesBinding(binding, j.revision, j.attempt) || !j.succeeded) continue;
    const missing = j.reportedTests === null || j.reportedTests === 0;
    if (!missing) continue;
    const baseline = j.baselineMedianTests ?? null;
    const expectedFromBaseline = baseline !== null && baseline > 0;
    if (expectedFromBaseline || TEST_JOB_RE.test(j.jobName)) {
      const reason = expectedFromBaseline
        ? `Job “${j.jobName}” succeeded without a test report (matched branch baseline averaged ${plural(baseline, 'test')}).`
        : `Test job “${j.jobName}” succeeded without publishing any JUnit/test report.`;
      out.push({
        jobId: j.jobId,
        jobName: j.jobName,
        reason,
        baselineMedianTests: baseline,
        binding,
      });
    }
  }
  return out;
}

// ---------------------------------------------------------------------------
// OT-25.07: Navigate from a failed assertion to the exact checked-out revision
// ---------------------------------------------------------------------------

export interface AssertionRevisionTarget {
  readonly path: string;
  readonly line: number;
  readonly column?: number;
  readonly message: string;
  readonly revision: string;
  readonly revisionAvailable: boolean;
  readonly attempt: number;
  readonly gitShowCommand: string;
  readonly blobUrl?: string;
  readonly ideQuery: string;
}

const VALID_COMMIT_SHA_RE = /^[a-f0-9]{7,64}$/i;
const PY_ASSERT_RE = /File\s+"([^"]+)",\s+line\s+(\d+)/;
const JAVA_FRAME_RE = /\(([A-Za-z0-9_$.-]+\.(?:java|kt|groovy)):(\d+)\)/;
const GENERIC_LOC_RE = /(?:\.\/)?([A-Za-z0-9_@.-]+(?:\/[A-Za-z0-9_@.-]+)*\.[A-Za-z0-9]{1,8}):(\d+)(?::(\d+))?/;

export function isRealCheckoutRevision(raw?: string | null): boolean {
  return !!raw && VALID_COMMIT_SHA_RE.test(raw.trim());
}

export function resolveFailedAssertionsToRevision(
  binding: AttemptRevisionBinding,
  assertionTexts: readonly string[],
  repoSlug?: string,
): readonly AssertionRevisionTarget[] {
  const rev = binding.revision.trim();
  const revisionAvailable = isRealCheckoutRevision(rev);
  const seen = new Set<string>();
  const out: AssertionRevisionTarget[] = [];

  for (const raw of assertionTexts) {
    const { text } = stripAnsiSequences(raw);
    for (const lineRaw of text.split('\n')) {
      const trimmed = lineRaw.trim();
      if (!trimmed) continue;
      let path = '';
      let line = 0;
      let column: number | undefined;

      const py = PY_ASSERT_RE.exec(trimmed);
      const java = !py ? JAVA_FRAME_RE.exec(trimmed) : null;
      const gen = !py && !java ? GENERIC_LOC_RE.exec(trimmed) : null;

      if (py) {
        path = py[1].replace(/^\.\//, '');
        line = Number(py[2]);
      } else if (java) {
        path = java[1];
        line = Number(java[2]);
      } else if (gen && !trimmed.includes('://')) {
        path = gen[1].replace(/^\.\//, '');
        line = Number(gen[2]);
        column = gen[3] ? Number(gen[3]) : undefined;
      }

      if (!path || !Number.isFinite(line) || line <= 0) continue;
      const key = `${path}:${line}`;
      if (seen.has(key)) continue;
      seen.add(key);

      const q = revisionAvailable
        ? new URLSearchParams({
            file: path,
            line: String(line),
            rev,
            attempt: String(binding.attempt),
          })
        : null;
      out.push({
        path,
        line,
        column,
        message: trimmed,
        revision: revisionAvailable ? rev : '',
        revisionAvailable,
        attempt: binding.attempt,
        gitShowCommand: revisionAvailable ? `git show ${rev}:${path}` : '',
        blobUrl:
          revisionAvailable && repoSlug
            ? `https://github.com/${repoSlug}/blob/${rev}/${path}#L${line}`
            : undefined,
        ideQuery: q ? `ide?${q.toString()}` : '',
      });
    }
  }

  return out;
}

export function assertionsFromJenkinsTests(
  binding: AttemptRevisionBinding,
  tests: JenkinsTestSummary | null | undefined,
  repoSlug?: string,
): readonly AssertionRevisionTarget[] {
  if (!tests?.failures.length) return [];
  const lines = tests.failures.map((f) => `${f.class_name}.${f.name}: ${f.error ?? ''}`);
  return resolveFailedAssertionsToRevision(binding, lines, repoSlug);
}

// ---------------------------------------------------------------------------
// OT-25.08: Group flaky cases by runner image
// ---------------------------------------------------------------------------

export interface FlakyCaseSample {
  readonly caseName: string;
  readonly runnerImage: string;
  readonly passed: boolean;
  readonly revision: string;
  readonly attempt: number;
}

export interface RunnerImageFlakeGroup {
  readonly runnerImage: string;
  readonly flakyCases: readonly string[];
  readonly failures: number;
  readonly passes: number;
  readonly flakeRate: number;
  readonly matchedSelectedAttempt: boolean;
}

export function groupFlakyCasesByRunnerImage(
  binding: AttemptRevisionBinding,
  samples: readonly FlakyCaseSample[],
): readonly RunnerImageFlakeGroup[] {
  const outcomes = new Map<string, { passed: boolean; failed: boolean }>();
  for (const s of samples) {
    const cur = outcomes.get(s.caseName) ?? { passed: false, failed: false };
    if (s.passed) cur.passed = true;
    else cur.failed = true;
    outcomes.set(s.caseName, cur);
  }
  const flakyCases = new Set(
    [...outcomes.entries()].filter(([, o]) => o.passed && o.failed).map(([name]) => name),
  );

  const byImage = new Map<
    string,
    { cases: Set<string>; failures: number; passes: number; matchedSelectedAttempt: boolean }
  >();
  for (const s of samples) {
    if (!flakyCases.has(s.caseName)) continue;
    const img = s.runnerImage.trim().toLowerCase() || 'unknown';
    const cur = byImage.get(img) ?? {
      cases: new Set<string>(),
      failures: 0,
      passes: 0,
      matchedSelectedAttempt: false,
    };
    cur.cases.add(s.caseName);
    if (s.passed) cur.passes++;
    else cur.failures++;
    if (matchesBinding(binding, s.revision, s.attempt) && !s.passed) {
      cur.matchedSelectedAttempt = true;
    }
    byImage.set(img, cur);
  }

  return [...byImage.entries()]
    .map(([runnerImage, g]) => {
      const total = g.failures + g.passes;
      return {
        runnerImage,
        flakyCases: [...g.cases].sort(),
        failures: g.failures,
        passes: g.passes,
        flakeRate: total > 0 ? Math.round((g.failures / total) * 1000) / 1000 : 0,
        matchedSelectedAttempt: g.matchedSelectedAttempt,
      };
    })
    .sort(
      (a, b) =>
        Number(b.matchedSelectedAttempt) - Number(a.matchedSelectedAttempt) ||
        b.failures - a.failures ||
        a.runnerImage.localeCompare(b.runnerImage),
    );
}

// ---------------------------------------------------------------------------
// OT-25.21: Show test count changes alongside duration changes
// ---------------------------------------------------------------------------

export interface TestDurationSnapshot {
  readonly passed: number;
  readonly failed: number;
  readonly skipped: number;
  readonly durationMs: number;
  readonly revision: string;
  readonly attempt: number;
}

export interface TestCountDurationDelta {
  readonly binding: AttemptRevisionBinding;
  readonly baselineRevision: string;
  readonly totalTestsCurrent: number;
  readonly totalTestsBaseline: number;
  readonly testCountDelta: number;
  readonly durationDeltaMs: number;
  readonly durationDeltaPct: number | null;
  readonly suspiciousCoverageDrop: boolean;
  readonly summary: string;
}

export function compareTestCountsAndDuration(
  binding: AttemptRevisionBinding,
  current: TestDurationSnapshot,
  baseline: TestDurationSnapshot,
): TestCountDurationDelta {
  const totalTestsCurrent = current.passed + current.failed + current.skipped;
  const totalTestsBaseline = baseline.passed + baseline.failed + baseline.skipped;
  const testCountDelta = totalTestsCurrent - totalTestsBaseline;
  const durationDeltaMs = current.durationMs - baseline.durationMs;
  const durationDeltaPct =
    baseline.durationMs > 0
      ? Math.round((durationDeltaMs / baseline.durationMs) * 1000) / 10
      : null;
  const suspiciousCoverageDrop = testCountDelta < 0 && durationDeltaMs < 0;
  const sign = (n: number) => (n >= 0 ? `+${n}` : `${n}`);
  const summary = suspiciousCoverageDrop
    ? `Duration dropped by ${Math.round(-durationDeltaMs / 1000)}s while ${plural(-testCountDelta, 'fewer test')} ran (${totalTestsCurrent} vs ${totalTestsBaseline}) — verify test selection.`
    : `Tests ${sign(testCountDelta)} (${totalTestsCurrent} vs ${totalTestsBaseline}) · duration ${sign(Math.round(durationDeltaMs / 1000))}s.`;

  return {
    binding,
    baselineRevision: baseline.revision,
    totalTestsCurrent,
    totalTestsBaseline,
    testCountDelta,
    durationDeltaMs,
    durationDeltaPct,
    suspiciousCoverageDrop,
    summary,
  };
}

// ---------------------------------------------------------------------------
// OT-25.22: Distinguish canceled siblings from failing jobs
// ---------------------------------------------------------------------------

export interface SiblingJobStatusInput {
  readonly id: string;
  readonly name: string;
  readonly conclusion?: string | null;
  readonly nodeKey?: string | null;
  readonly needs?: readonly string[];
  readonly matrix?: boolean;
  readonly revision: string;
  readonly attempt: number;
}

export interface SiblingCancellationBreakdown {
  readonly binding: AttemptRevisionBinding;
  readonly failingJobs: readonly { id: string; name: string }[];
  readonly canceledSiblings: readonly { id: string; name: string; causeLabel: string }[];
  readonly unrelatedCancellations: readonly { id: string; name: string; causeLabel: string }[];
  readonly skippedDownstream: readonly { id: string; name: string }[];
  readonly triggerOriginJobId: string | null;
  readonly triggerOriginName: string | null;
  readonly summary: string;
}

function matrixPrefixOf(name: string): string | null {
  const open = name.indexOf(' (');
  if (open > 0 && name.endsWith(')')) return name.slice(0, open).trim().toLowerCase();
  const slash = name.indexOf(' / ');
  if (slash > 0) return name.slice(0, slash).trim().toLowerCase();
  return null;
}

export function distinguishCanceledSiblingsFromFailures(
  binding: AttemptRevisionBinding,
  jobs: readonly SiblingJobStatusInput[],
  isolation?: FailureIsolation | null,
): SiblingCancellationBreakdown {
  const scoped = jobs.filter((j) => matchesBinding(binding, j.revision, j.attempt));
  const failingJobs: { id: string; name: string }[] = [];
  const canceledSiblings: { id: string; name: string; causeLabel: string }[] = [];
  const unrelatedCancellations: { id: string; name: string; causeLabel: string }[] = [];
  const skippedDownstream: { id: string; name: string }[] = [];
  const originName = isolation?.primary_origin?.representative_job_name ?? null;
  const originId = isolation?.primary_origin?.representative_job_id ?? null;

  const failingNodeKeys = new Set<string>();
  const failingMatrixPrefixes = new Set<string>();
  const jobsPerNode = new Map<string, number>();
  const matrixNodeKeys = new Set<string>();
  for (const j of scoped) {
    if (j.nodeKey) {
      jobsPerNode.set(j.nodeKey, (jobsPerNode.get(j.nodeKey) ?? 0) + 1);
      if (j.matrix) matrixNodeKeys.add(j.nodeKey);
    }
    const c = (j.conclusion ?? '').toLowerCase();
    if (c === 'failure' || c === 'failed' || c === 'timed_out' || c === 'startup_failure' || c === 'unstable') {
      if (j.nodeKey) failingNodeKeys.add(j.nodeKey);
      const pref = matrixPrefixOf(j.name);
      if (pref) failingMatrixPrefixes.add(pref);
    }
  }
  const isoMatrixCanceledIds = new Set(
    (isolation?.cascades ?? [])
      .filter((c) => c.role === 'cascade_canceled' && c.job_id && c.caused_by.includes(c.node_key))
      .map((c) => c.job_id!),
  );

  for (const j of scoped) {
    const c = (j.conclusion ?? '').toLowerCase();
    if (c === 'failure' || c === 'failed' || c === 'timed_out' || c === 'startup_failure' || c === 'unstable') {
      failingJobs.push({ id: j.id, name: j.name });
    } else if (c === 'cancelled' || c === 'canceled' || c === 'aborted') {
      const sharedMatrixNode =
        !!j.nodeKey &&
        failingNodeKeys.has(j.nodeKey) &&
        (matrixNodeKeys.has(j.nodeKey) || (jobsPerNode.get(j.nodeKey) ?? 0) > 1);
      const sharedMatrixPrefix =
        !j.nodeKey && (() => {
          const pref = matrixPrefixOf(j.name);
          return !!pref && failingMatrixPrefixes.has(pref);
        })();
      const isMatrixSibling = sharedMatrixNode || sharedMatrixPrefix || isoMatrixCanceledIds.has(j.id);

      if (isMatrixSibling) {
        canceledSiblings.push({
          id: j.id,
          name: j.name,
          causeLabel: originName ? `Canceled matrix sibling (fail-fast after ${originName})` : 'Canceled matrix sibling',
        });
      } else {
        unrelatedCancellations.push({
          id: j.id,
          name: j.name,
          causeLabel: 'Canceled (cause unattributed)',
        });
      }
    } else if (c === 'skipped' || c === 'not_built') {
      skippedDownstream.push({ id: j.id, name: j.name });
    }
  }

  const parts = [
    plural(failingJobs.length, 'failing job'),
    plural(canceledSiblings.length, 'canceled sibling'),
  ];
  if (unrelatedCancellations.length > 0) {
    parts.push(plural(unrelatedCancellations.length, 'unrelated cancellation'));
  }
  parts.push(`${skippedDownstream.length} skipped`);
  const summary = `${parts.join(', ')} (attempt ${binding.attempt} @ ${shortRev(binding.revision)}).`;

  return {
    binding,
    failingJobs,
    canceledSiblings,
    unrelatedCancellations,
    skippedDownstream,
    triggerOriginJobId: originId,
    triggerOriginName: originName,
    summary,
  };
}
