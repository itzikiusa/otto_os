// Pass 5 CI Builds and Tests Verification Suite (24 tasks: OT-25.04..OT-25.25,
// OT-25.27, OT-25.28).
//
// Every test exercises two fixture builds of different commits — one failed
// (attempt 1, REV_FAIL) and one retried (attempt 2, REV_RETRY) — and confirms
// that displayed evidence strictly belongs to the selected attempt & revision.

import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import type { GhaJob, GhaPendingDeployment, JenkinsDeployMarker, JenkinsQueueItem } from '../src/lib/api/types';
import {
  AttemptMatrixLogStore,
  assertionsFromJenkinsTests,
  buildInvestigationArtifactExpiryRefs,
  buildJenkinsParamComparison,
  buildReplaySharedLibraryReview,
  classifyJenkinsBuildTrigger,
  compareSanitizedBuildParameters,
  compareStageTimingAgainstBaselines,
  compareTestCountsAndDuration,
  computeArtifactExpiryReminders,
  computeQueueWaitByLabel,
  computeResumedStartOffset,
  createReconnectOffsetMarker,
  deriveCurrentMatrixSpecFromJobs,
  deriveGhaJobTestReportInputs,
  describeQueueCancelOutcome,
  detectMissingTestReports,
  detectRenamedJenkinsJob,
  diffPipelineDefinitionsSinceGreen,
  distinguishCanceledSiblingsFromFailures,
  estimateMatrixConcurrencyChange,
  evaluateStageReplayDeployWarnings,
  explainConditionalSkippedJobs,
  extractCompletionControllerProvenance,
  extractJenkinsQueueLabel,
  filterPrBlockingChecks,
  formatAnsiFreeExcerpt,
  groupFlakyCasesByRunnerImage,
  linkWaitingJobsToBlockers,
  matrixAttemptCanonicalKey,
  queueInputsFromGhaJobs,
  queueInputsFromJenkinsQueue,
  resolveFailedAssertionsToRevision,
  resolveInheritedReusableInputs,
  resolveLogSourceBinding,
  resolveRenamedOpenTarget,
  searchLogsAcrossAttempts,
  selectJenkinsComparableBuild,
  type AttemptRevisionBinding,
} from '../src/modules/ci/p5InsightsModel.ts';
import { attemptLogViewKey } from '../src/modules/ci/jenkins/log/logViewState.svelte.ts';

const REV_FAIL = '1111aaaa2222bbbb3333cccc4444dddd5555eeee';
const REV_RETRY = '9999ffff8888eeee7777dddd6666cccc5555bbbb';

const BIND_FAIL: AttemptRevisionBinding = {
  buildId: 'run-401',
  revision: REV_FAIL,
  attempt: 1,
  provider: 'github_actions',
};

const BIND_RETRY: AttemptRevisionBinding = {
  buildId: 'run-402',
  revision: REV_RETRY,
  attempt: 2,
  provider: 'github_actions',
};

describe('Pass 5 CI Builds & Tests (OT-25.04 .. OT-25.28)', () => {
  it('OT-25.04: shows queue wait by requested runner label bound to selected attempt & revision', () => {
    const jobs = [
      {
        jobId: 'f1',
        jobName: 'unit-linux',
        requestedLabels: ['ubuntu-24.04'],
        queuedAtMs: 1_000,
        startedAtMs: 19_000,
        revision: REV_FAIL,
        attempt: 1,
      },
      {
        jobId: 'f2',
        jobName: 'ios-sim',
        requestedLabels: ['macos-14'],
        queuedAtMs: 1_000,
        startedAtMs: 61_000,
        revision: REV_FAIL,
        attempt: 1,
      },
      {
        jobId: 'r1',
        jobName: 'unit-linux',
        requestedLabels: ['ubuntu-24.04'],
        queuedAtMs: 10_000,
        startedAtMs: 14_000,
        revision: REV_RETRY,
        attempt: 2,
      },
    ];

    const failWait = computeQueueWaitByLabel(BIND_FAIL, jobs);
    assert.equal(failWait.binding.revision, REV_FAIL);
    assert.equal(failWait.binding.attempt, 1);
    assert.equal(failWait.totalJobs, 2);
    assert.equal(failWait.excludedMismatched, 1);
    assert.equal(failWait.labels[0].label, 'macos-14');
    assert.equal(failWait.labels[0].maxWaitMs, 60_000);
    assert.equal(failWait.labels[1].label, 'ubuntu-24.04');
    assert.equal(failWait.labels[1].medianWaitMs, 18_000);

    const retryWait = computeQueueWaitByLabel(BIND_RETRY, jobs);
    assert.equal(retryWait.binding.revision, REV_RETRY);
    assert.equal(retryWait.binding.attempt, 2);
    assert.equal(retryWait.totalJobs, 1);
    assert.equal(retryWait.excludedMismatched, 2);
    assert.equal(retryWait.labels[0].label, 'ubuntu-24.04');
    assert.equal(retryWait.labels[0].medianWaitMs, 4_000);

    const jkQueue: JenkinsQueueItem[] = [
      {
        id: 77,
        task: 'team/payments',
        why: 'Waiting for next available executor on ‘linux-arm64’',
        blocked: false,
        stuck: false,
        in_queue_since: 5_000,
      },
    ];
    assert.equal(extractJenkinsQueueLabel(jkQueue[0].why), 'linux-arm64');
    const jkInputs = queueInputsFromJenkinsQueue(BIND_RETRY, jkQueue, 35_000);
    const jkReport = computeQueueWaitByLabel(BIND_RETRY, jkInputs);
    assert.equal(jkReport.labels[0].label, 'linux-arm64');
    assert.equal(jkReport.labels[0].maxWaitMs, 30_000);

    // Dependent job becoming eligible at 10:10 and starting immediately uses its own
    // created_at (0s wait), not run.created_at (10m wait); terminal skipped job excluded.
    const ghaInputs = queueInputsFromGhaJobs(
      BIND_FAIL,
      '2026-04-01T10:00:00Z',
      [
        {
          id: 10,
          name: 'deploy',
          node: 'deploy',
          status: 'completed',
          conclusion: 'success',
          created_at: '2026-04-01T10:10:00Z',
          started_at: '2026-04-01T10:10:00Z',
          labels: ['ubuntu-24.04'],
          html_url: 'https://github.com/acme/shop/actions/runs/401/job/10',
          run_attempt: 1,
          steps: [],
          log: 'available',
        },
        {
          id: 11,
          name: 'skipped-job',
          node: 'skipped',
          status: 'completed',
          conclusion: 'skipped',
          labels: ['ubuntu-24.04'],
          html_url: 'https://github.com/acme/shop/actions/runs/401/job/11',
          run_attempt: 1,
          steps: [],
          log: 'available',
        },
        {
          id: 12,
          name: 'dependent-no-ts',
          node: 'post',
          status: 'completed',
          conclusion: 'success',
          started_at: '2026-04-01T10:12:00Z',
          labels: ['macos-14'],
          html_url: 'https://github.com/acme/shop/actions/runs/401/job/12',
          run_attempt: 1,
          steps: [],
          log: 'available',
        },
      ],
      Date.parse('2026-04-01T10:15:00Z'),
      { dependentNodeKeys: new Set(['deploy', 'post']) },
    );
    const ghaReport = computeQueueWaitByLabel(BIND_FAIL, ghaInputs);
    assert.equal(ghaReport.totalJobs, 1);
    assert.equal(ghaReport.labels[0].maxWaitMs, 0);
    assert.equal(ghaReport.labels[0].waitingCount, 0);
    assert.equal(ghaReport.unavailableTimingCount, 1);
  });

  it('OT-25.05: compares stage timing against matched branch baselines per attempt & revision', () => {
    const history = [
      { stageName: 'Compile', durationMs: 20_000, branch: 'main', revision: 'base-1', attempt: 1, succeeded: true },
      { stageName: 'Compile', durationMs: 22_000, branch: 'main', revision: 'base-2', attempt: 1, succeeded: true },
      { stageName: 'Compile', durationMs: 90_000, branch: 'other-branch', revision: 'other-1', attempt: 1, succeeded: true },
    ];
    const currentStages = [
      { stageName: 'Compile', durationMs: 42_000, branch: 'main', revision: REV_FAIL, attempt: 1, succeeded: false },
      { stageName: 'Compile', durationMs: 21_500, branch: 'main', revision: REV_RETRY, attempt: 2, succeeded: true },
    ];

    const failCmp = compareStageTimingAgainstBaselines(BIND_FAIL, 'main', currentStages, history);
    assert.equal(failCmp.binding.revision, REV_FAIL);
    assert.equal(failCmp.regressedCount, 1);
    assert.equal(failCmp.rows[0].baselineMedianMs, 21_000);
    assert.equal(failCmp.rows[0].deltaMs, 21_000);
    assert.equal(failCmp.rows[0].regressed, true);

    const retryCmp = compareStageTimingAgainstBaselines(BIND_RETRY, 'main', currentStages, history);
    assert.equal(retryCmp.binding.revision, REV_RETRY);
    assert.equal(retryCmp.regressedCount, 0);
    assert.equal(retryCmp.rows[0].regressed, false);
  });

  it('OT-25.06: flags missing test reports on otherwise successful jobs without cross-attempt leakage', () => {
    const jobs = [
      {
        jobId: 'fail-unit',
        jobName: 'unit-tests',
        succeeded: false,
        reportedTests: 0,
        baselineMedianTests: 140,
        revision: REV_FAIL,
        attempt: 1,
      },
      {
        jobId: 'retry-unit',
        jobName: 'unit-tests',
        succeeded: true,
        reportedTests: 0,
        baselineMedianTests: 140,
        revision: REV_RETRY,
        attempt: 2,
      },
      {
        jobId: 'retry-lint',
        jobName: 'lint',
        succeeded: true,
        reportedTests: null,
        baselineMedianTests: 0,
        revision: REV_RETRY,
        attempt: 2,
      },
    ];

    const failFlags = detectMissingTestReports(BIND_FAIL, jobs);
    assert.equal(failFlags.length, 0);

    const retryFlags = detectMissingTestReports(BIND_RETRY, jobs);
    assert.equal(retryFlags.length, 1);
    assert.equal(retryFlags[0].jobId, 'retry-unit');
    assert.equal(retryFlags[0].binding.revision, REV_RETRY);
    assert.equal(retryFlags[0].binding.attempt, 2);
    assert.ok(retryFlags[0].reason.includes('140 tests'));

    // Skipped "Upload test report" step MUST still flag missing report, whereas a
    // differently named step accompanied by a real test-report artifact does NOT flag.
    const skippedUploadJob: GhaJob = {
      id: 301,
      name: 'unit-tests',
      status: 'completed',
      conclusion: 'success',
      labels: ['ubuntu-24.04'],
      html_url: 'https://github.com/acme/shop/actions/runs/402/job/301',
      run_attempt: 2,
      log: 'available',
      steps: [
        { number: 1, name: 'Run pytest', status: 'completed', conclusion: 'success' },
        { number: 2, name: 'Upload test report', status: 'completed', conclusion: 'skipped' },
      ],
    };
    const skippedRes = detectMissingTestReports(
      BIND_RETRY,
      deriveGhaJobTestReportInputs(BIND_RETRY, [skippedUploadJob], { artifacts: [] }),
    );
    assert.equal(skippedRes.length, 1);

    const diffNameJob: GhaJob = {
      ...skippedUploadJob,
      id: 302,
      started_at: '2026-04-01T10:20:00Z',
      completed_at: '2026-04-01T10:24:00Z',
      steps: [
        { number: 1, name: 'Run pytest', status: 'completed', conclusion: 'success' },
        { number: 2, name: 'Archive CI outputs', status: 'completed', conclusion: 'success' },
      ],
    };
    // An unattributable artifact without attempt/timestamp proof on attempt 2 is ignored.
    const unattributedRes = detectMissingTestReports(
      BIND_RETRY,
      deriveGhaJobTestReportInputs(BIND_RETRY, [diffNameJob], {
        runAttempts: 2,
        artifacts: [{ name: 'junit-unit-tests.xml', expired: false }],
      }),
    );
    assert.equal(unattributedRes.length, 1);

    // An artifact verified to belong to this job's attempt 2 window satisfies report evidence.
    const withArtifactRes = detectMissingTestReports(
      BIND_RETRY,
      deriveGhaJobTestReportInputs(BIND_RETRY, [diffNameJob], {
        runAttempts: 2,
        artifacts: [{ name: 'junit-unit-tests.xml', expired: false, created_at: '2026-04-01T10:23:00Z' }],
      }),
    );
    assert.equal(withArtifactRes.length, 0);
  });

  it('OT-25.07: navigates from a failed assertion to the exact checked-out revision', () => {
    const failTargets = resolveFailedAssertionsToRevision(
      BIND_FAIL,
      ["thread 'tax' panicked at crates/billing/src/tax.rs:88:12: assertion failed"],
      'acme/shop',
    );
    assert.equal(failTargets.length, 1);
    assert.equal(failTargets[0].path, 'crates/billing/src/tax.rs');
    assert.equal(failTargets[0].line, 88);
    assert.equal(failTargets[0].revision, REV_FAIL);
    assert.equal(failTargets[0].attempt, 1);
    assert.equal(failTargets[0].gitShowCommand, `git show ${REV_FAIL}:crates/billing/src/tax.rs`);
    assert.equal(
      failTargets[0].blobUrl,
      `https://github.com/acme/shop/blob/${REV_FAIL}/crates/billing/src/tax.rs#L88`,
    );

    const retryTargets = assertionsFromJenkinsTests(
      BIND_RETRY,
      {
        passed: 12,
        failed: 1,
        skipped: 0,
        failures: [
          {
            enclosing_blocks: ['5'],
            class_name: 'CheckoutSpec',
            name: 'handlesRetry',
            status: 'FAILED',
            error: 'File "tests/checkout/test_retry.py", line 55: AssertionError',
          },
        ],
      },
      'acme/shop',
    );
    assert.equal(retryTargets.length, 1);
    assert.equal(retryTargets[0].path, 'tests/checkout/test_retry.py');
    assert.equal(retryTargets[0].line, 55);
    assert.equal(retryTargets[0].revision, REV_RETRY);
    assert.equal(retryTargets[0].attempt, 2);

    // Missing or synthetic revision (`build-12`) disables revision actions cleanly.
    const noShaTargets = resolveFailedAssertionsToRevision(
      { buildId: 'job#12', revision: 'build-12', attempt: 12, provider: 'jenkins' },
      ['crates/billing/src/tax.rs:88: assertion failed'],
    );
    assert.equal(noShaTargets.length, 1);
    assert.equal(noShaTargets[0].revisionAvailable, false);
    assert.equal(noShaTargets[0].gitShowCommand, '');
    assert.equal(noShaTargets[0].blobUrl, undefined);
  });

  it('OT-25.08: groups flaky cases by runner image and highlights selected attempt impact', () => {
    const samples = [
      { caseName: 'e2e::cart', runnerImage: 'macos-14', passed: false, revision: REV_FAIL, attempt: 1 },
      { caseName: 'e2e::cart', runnerImage: 'macos-14', passed: true, revision: REV_RETRY, attempt: 2 },
      { caseName: 'e2e::cart', runnerImage: 'ubuntu-24.04', passed: true, revision: REV_FAIL, attempt: 1 },
      { caseName: 'unit::tax', runnerImage: 'ubuntu-24.04', passed: false, revision: REV_FAIL, attempt: 1 },
    ];

    const onFail = groupFlakyCasesByRunnerImage(BIND_FAIL, samples);
    assert.equal(onFail.length, 2);
    assert.equal(onFail[0].runnerImage, 'macos-14');
    assert.equal(onFail[0].matchedSelectedAttempt, true);
    assert.equal(onFail[0].flakeRate, 0.5);
    assert.deepEqual(onFail[0].flakyCases, ['e2e::cart']);

    const onRetry = groupFlakyCasesByRunnerImage(BIND_RETRY, samples);
    assert.equal(onRetry.find((g) => g.runnerImage === 'macos-14')?.matchedSelectedAttempt, false);
  });

  it('OT-25.09: keeps attempt-specific logs after rerunning a matrix entry', () => {
    const store = new AttemptMatrixLogStore();
    const k1 = {
      provider: 'github_actions' as const,
      connectionId: 'conn-1',
      repoOrJob: 'acme/shop',
      runId: '500',
      attempt: 1,
      matrixEntry: 'test (ubuntu-24.04, 20)',
      revision: REV_FAIL,
    };
    const k2 = {
      ...k1,
      attempt: 2,
      revision: REV_RETRY,
    };

    store.save(k1, {
      jobId: '1001',
      conclusion: 'failure',
      lines: [{ timestamp: '10:00:01Z', stageLabel: 'Test', rawText: 'attempt 1 socket reset' }],
    });
    store.save(k2, {
      jobId: '1002',
      conclusion: 'success',
      lines: [{ timestamp: '10:04:01Z', stageLabel: 'Test', rawText: 'attempt 2 green' }],
    });

    assert.notEqual(matrixAttemptCanonicalKey(k1), matrixAttemptCanonicalKey(k2));
    assert.notEqual(
      attemptLogViewKey('github_actions', 'conn-1', 'acme/shop', 500, 1, 1001, REV_FAIL),
      attemptLogViewKey('github_actions', 'conn-1', 'acme/shop', 500, 2, 1002, REV_RETRY),
    );
    assert.equal(store.get(k1)?.lines[0].rawText, 'attempt 1 socket reset');
    assert.equal(store.get(k2)?.lines[0].rawText, 'attempt 2 green');
    assert.equal(store.attemptsForMatrixEntry('acme/shop', '500', 'test (ubuntu-24.04, 20)').length, 2);
  });

  it('OT-25.10: explains conditional jobs skipped by event filters for selected attempt & revision', () => {
    const jobs = [
      {
        jobKey: 'release',
        jobName: 'Publish Release',
        conclusion: 'skipped',
        ifExpr: "github.event_name == 'push'",
        revision: REV_FAIL,
        attempt: 1,
      },
      {
        jobKey: 'infra',
        jobName: 'Infra Plan',
        conclusion: 'skipped',
        pathFilters: ['infra/**'],
        revision: REV_RETRY,
        attempt: 2,
      },
    ];

    const failSkips = explainConditionalSkippedJobs(
      BIND_FAIL,
      { eventName: 'pull_request', branch: 'feat/cart', changedPaths: ['src/cart.ts'] },
      jobs,
    );
    assert.equal(failSkips.length, 1);
    assert.equal(failSkips[0].category, 'event_filter');
    assert.ok(failSkips[0].reason.includes('pull_request'));
    assert.equal(failSkips[0].binding.revision, REV_FAIL);

    const retrySkips = explainConditionalSkippedJobs(
      BIND_RETRY,
      { eventName: 'push', branch: 'main', changedPaths: ['src/cart.ts'] },
      jobs,
    );
    assert.equal(retrySkips.length, 1);
    assert.equal(retrySkips[0].category, 'path_filter');
    assert.equal(retrySkips[0].binding.revision, REV_RETRY);

    // Unavailable workflow condition metadata must label category as `unknown`, not echo trigger.
    const unknownSkips = explainConditionalSkippedJobs(
      BIND_FAIL,
      { eventName: 'pull_request', branch: 'feat/cart' },
      [{ jobKey: 'publish', jobName: 'Publish', conclusion: 'skipped', revision: REV_FAIL, attempt: 1 }],
    );
    assert.equal(unknownSkips.length, 1);
    assert.equal(unknownSkips[0].category, 'unknown');
  });

  it('OT-25.11: highlights changes to pipeline definitions since the last green build', () => {
    const greenYaml = 'jobs:\n  test:\n    runs-on: ubuntu-22.04\n    steps:\n      - run: cargo test\n';
    const failYaml = 'jobs:\n  test:\n    runs-on: ubuntu-24.04\n    steps:\n      - run: cargo test --all-features\n';

    const failDiff = diffPipelineDefinitionsSinceGreen(
      BIND_FAIL,
      '0000green1111',
      '.github/workflows/ci.yml',
      greenYaml,
      failYaml,
    );
    assert.equal(failDiff.changed, true);
    assert.equal(failDiff.binding.revision, REV_FAIL);
    assert.ok(failDiff.highlights.some((h) => h.category === 'runner' && h.text.includes('ubuntu-24.04')));
    assert.ok(failDiff.highlights.some((h) => h.category === 'step' && h.text.includes('--all-features')));

    const retryDiff = diffPipelineDefinitionsSinceGreen(
      BIND_RETRY,
      '0000green1111',
      '.github/workflows/ci.yml',
      greenYaml,
      greenYaml,
    );
    assert.equal(retryDiff.changed, false);
    assert.equal(retryDiff.binding.revision, REV_RETRY);
  });

  it('OT-25.12: compares sanitized parameters between manual and triggered builds without leaking secrets', () => {
    const secretA = 'ghp_manualsecretvalue1234567890abcdef';
    const secretB = 'ghp_triggeredsecretvalue0987654321fedc';
    const cmp = compareSanitizedBuildParameters(
      BIND_FAIL,
      { target_env: 'staging', deploy_token: secretA, debug: 'true' },
      BIND_RETRY,
      { target_env: 'production', deploy_token: secretB },
    );

    assert.equal(cmp.manualBinding.revision, REV_FAIL);
    assert.equal(cmp.triggeredBinding.revision, REV_RETRY);
    assert.equal(cmp.changedCount, 3);
    assert.equal(cmp.redactedCount, 1);

    const tokenRow = cmp.rows.find((r) => r.name === 'deploy_token');
    assert.ok(tokenRow);
    assert.equal(tokenRow.redacted, true);
    assert.equal(tokenRow.status, 'changed_redacted');
    assert.equal(tokenRow.manualValue, '[redacted]');
    assert.equal(tokenRow.triggeredValue, '[redacted]');
    assert.ok(!JSON.stringify(cmp).includes(secretA));
    assert.ok(!JSON.stringify(cmp).includes(secretB));
  });

  it('OT-25.13: shows inherited workflow inputs from reusable definitions per selected attempt & revision', () => {
    const report = resolveInheritedReusableInputs(BIND_RETRY, [
      {
        callerJob: 'build-and-test',
        reusableWorkflow: './.github/workflows/reusable-ci.yml',
        secretsInherit: true,
        withInputs: { node_version: '22', registry_token: 'ghp_1234567890abcdefghijkl' },
        reusableDefs: [
          { name: 'node_version', defaultValue: '20', required: false },
          { name: 'cache_strategy', defaultValue: 'aggressive', required: false },
          { name: 'release_tag', required: true },
        ],
      },
    ]);

    assert.equal(report.binding.revision, REV_RETRY);
    assert.equal(report.binding.attempt, 2);
    assert.equal(report.secretsInherited, true);
    assert.equal(report.inputs.find((i) => i.name === 'node_version')?.source, 'caller_override');
    assert.equal(report.inputs.find((i) => i.name === 'cache_strategy')?.source, 'reusable_default');
    assert.equal(report.inputs.find((i) => i.name === 'release_tag')?.source, 'missing_required');
    assert.equal(report.inputs.find((i) => i.name === 'registry_token')?.effectiveValue, '[redacted]');
  });

  it('OT-25.14: estimates concurrency consumed by a proposed matrix change using selected attempt duration', () => {
    const current = { axes: { os: ['ubuntu-24.04', 'macos-14'], node: ['20'] } };
    const proposed = {
      axes: { os: ['ubuntu-24.04', 'macos-14', 'windows-2022'], node: ['20', '22'] },
      excludeCount: 1,
      maxParallel: 4,
    };

    const failEst = estimateMatrixConcurrencyChange(BIND_FAIL, current, proposed, 180_000, 3);
    assert.equal(failEst.binding.revision, REV_FAIL);
    assert.equal(failEst.currentCombinations, 2);
    assert.equal(failEst.proposedCombinations, 5);
    assert.equal(failEst.proposedPeakSlots, 4);
    assert.equal(failEst.deltaSlots, 2);
    assert.equal(failEst.estimatedRunnerMinutesDelta, 9);
    assert.equal(failEst.exceedsPoolCapacity, true);

    const retryEst = estimateMatrixConcurrencyChange(BIND_RETRY, current, proposed, 120_000, 8);
    assert.equal(retryEst.binding.revision, REV_RETRY);
    assert.equal(retryEst.exceedsPoolCapacity, false);
    assert.equal(retryEst.estimatedRunnerMinutesDelta, 6);

    const derived = deriveCurrentMatrixSpecFromJobs(
      [
        { name: 'test (ubuntu-24.04, 20)', node: 'test', duration_ms: 120_000 },
        { name: 'test (macos-14, 20)', node: 'test', duration_ms: 180_000 },
      ],
      new Set(['test']),
    );
    assert.ok(derived);
    assert.equal(derived.observedVariantDurationMs, 180_000);
  });

  it('OT-25.15: links waiting jobs to the exact approval or runner resource they need', () => {
    const pending: GhaPendingDeployment[] = [
      {
        environment: { id: 42, name: 'production' },
        wait_timer: 0,
        current_user_can_approve: true,
        reviewers: [],
        production: true,
      },
    ];
    const jobs: GhaJob[] = [
      {
        id: 801,
        name: 'deploy-prod',
        status: 'queued',
        labels: ['self-hosted-prod'],
        html_url: 'https://github.com/acme/shop/actions/runs/402/job/801',
        run_attempt: 2,
        steps: [],
        log: 'pending',
      },
    ];

    const retryBlockers = linkWaitingJobsToBlockers(BIND_RETRY, { ghaJobs: jobs, ghaPending: pending });
    assert.equal(retryBlockers.length, 2);
    assert.equal(retryBlockers[0].blockerKind, 'environment_approval');
    assert.equal(retryBlockers[0].resourceName, 'production');
    assert.equal(retryBlockers[0].production, true);
    assert.equal(retryBlockers[1].blockerKind, 'runner_label_capacity');
    assert.equal(retryBlockers[1].resourceName, 'self-hosted-prod');
    assert.equal(retryBlockers[1].binding.attempt, 2);

    const failBlockers = linkWaitingJobsToBlockers(BIND_FAIL, { ghaJobs: jobs });
    assert.equal(failBlockers.length, 0);

    // Waiting `publish` job + pending `production` approval yields ONE unified row linked by job ID.
    const waitingPublish: GhaJob = {
      id: 901,
      name: 'publish',
      node: 'publish',
      status: 'waiting',
      labels: ['ubuntu-24.04'],
      html_url: 'https://github.com/acme/shop/actions/runs/402/job/901',
      run_attempt: 2,
      steps: [],
      log: 'pending',
    };
    const linked = linkWaitingJobsToBlockers(BIND_RETRY, {
      ghaJobs: [waitingPublish],
      ghaPending: pending,
      ghaJobEnvironments: { publish: 'production' },
    });
    assert.equal(linked.length, 1);
    assert.equal(linked[0].jobId, '901');
    assert.equal(linked[0].jobName, 'publish');
    assert.equal(linked[0].blockerKind, 'environment_approval');
    assert.equal(linked[0].resourceName, 'production');
    assert.equal(linked[0].environmentId, 42);
    assert.equal(linked[0].confirmed, true);

    // Unmatched waiting job is marked unconfirmed_wait rather than guessing concurrency_lock.
    const unconfirmed = linkWaitingJobsToBlockers(BIND_RETRY, {
      ghaJobs: [{ ...waitingPublish, id: 902, name: 'mystery', node: 'mystery' }],
      ghaPending: [],
    });
    assert.equal(unconfirmed.length, 1);
    assert.equal(unconfirmed[0].blockerKind, 'unconfirmed_wait');
    assert.equal(unconfirmed[0].confirmed, false);
  });

  it('OT-25.16: warns before replaying a stage with deployment effects without narrowing out executing stages', () => {
    const markers: JenkinsDeployMarker[] = [
      { line: 22, stage: 'Deploy', kind: 'deploy', text: 'helm upgrade --install shop ./chart -n prod' },
      { line: 12, stage: 'Image', kind: 'publish', text: 'docker push registry.local/shop:1' },
    ];

    // Replay executes the full script, so targetStage=Deploy or targetStage=Build keeps ALL deploy/publish stages.
    const deployWarn = evaluateStageReplayDeployWarnings(BIND_FAIL, markers, {
      isProd: true,
      targetStage: 'Deploy',
    });
    assert.equal(deployWarn.length, 2);
    const deployStage = deployWarn.find((w) => w.stage === 'Deploy');
    assert.ok(deployStage);
    assert.equal(deployStage.riskLevel, 'high');
    assert.equal(deployStage.requiresAcknowledgement, true);
    assert.equal(deployStage.binding.revision, REV_FAIL);

    const buildWarn = evaluateStageReplayDeployWarnings(BIND_RETRY, markers, {
      isProd: true,
      targetStage: 'Build',
    });
    assert.equal(buildWarn.length, 2);
    assert.ok(buildWarn.some((w) => w.stage === 'Deploy' && w.requiresAcknowledgement));
  });

  it('OT-25.17: marks last-known log offsets when streaming reconnects', () => {
    const gapMarker = createReconnectOffsetMarker(BIND_FAIL, 48_120, 48_632, 312);
    assert.equal(gapMarker.status, 'gap_detected');
    assert.equal(gapMarker.gapBytes, 512);
    assert.equal(gapMarker.lastKnownOffset, 48_120);
    assert.equal(gapMarker.revision, REV_FAIL);
    assert.ok(gapMarker.label.includes('48120'));
    assert.ok(gapMarker.label.includes('512 B gap'));

    // Continuous growth during a disconnect (48120 -> 48632 total bytes with no dropped offset)
    // resumes at 48120 (0 B gap = seamless) and carries exact attempt 2 + revision.
    const resumedStart = computeResumedStartOffset(48_120, 48_632);
    assert.equal(resumedStart, 48_120);
    const seamlessMarker = createReconnectOffsetMarker(BIND_RETRY, 48_120, resumedStart, 312);
    assert.equal(seamlessMarker.status, 'seamless');
    assert.equal(seamlessMarker.gapBytes, 0);
    assert.equal(seamlessMarker.attempt, 2);
    assert.equal(seamlessMarker.revision, REV_RETRY);

    // Log source binding carries exact attempt and checkout revision instead of composite cache key.
    const resolved = resolveLogSourceBinding({
      key: 'composite|cache|key',
      stem: 'CI-10-a2-test',
      binding: BIND_RETRY,
    });
    assert.equal(resolved.attempt, 2);
    assert.equal(resolved.revision, REV_RETRY);
  });

  it('OT-25.18: preserves ANSI-free excerpts with timestamps, stage labels, and redacted secrets', () => {
    const excerpt = formatAnsiFreeExcerpt(BIND_FAIL, [
      {
        timestamp: '2026-04-01T10:01:02Z',
        stageLabel: 'Unit Tests',
        rawText: '\x1b[31mFAIL\x1b[0m auth token=ghp_1234567890abcdef1234567890abcdef1234\r',
      },
    ]);

    assert.equal(excerpt.binding.revision, REV_FAIL);
    assert.equal(excerpt.binding.attempt, 1);
    assert.ok(!excerpt.text.includes('\x1b'));
    assert.ok(!excerpt.text.includes('\r'));
    assert.ok(excerpt.text.includes('[2026-04-01T10:01:02Z] [Unit Tests] FAIL'));
    assert.ok(!excerpt.text.includes('ghp_1234567890'));
    assert.equal(excerpt.ansiSequencesRemoved, 2);
    assert.equal(excerpt.secretsRedacted, 1);
  });

  it('OT-25.19: searches logs across attempts of the same build without leaking other revisions', () => {
    const bundles = [
      {
        buildId: 'run-401',
        attempt: 1,
        revision: REV_FAIL,
        lines: [{ timestamp: '10:00:01Z', stageLabel: 'E2E', rawText: 'Error: ECONNRESET on checkout' }],
      },
      {
        buildId: 'run-401',
        attempt: 2,
        revision: REV_FAIL,
        lines: [{ timestamp: '10:06:01Z', stageLabel: 'E2E', rawText: 'Retry cleared ECONNRESET' }],
      },
      {
        buildId: 'run-402',
        attempt: 2,
        revision: REV_RETRY,
        lines: [{ timestamp: '10:10:01Z', stageLabel: 'E2E', rawText: 'Other commit ECONNRESET' }],
      },
    ];

    const res = searchLogsAcrossAttempts('run-401', REV_FAIL, bundles, 'econnreset');
    assert.deepEqual(res.attemptsSearched, [1, 2]);
    assert.equal(res.hits.length, 2);
    assert.equal(res.hits[0].attempt, 1);
    assert.equal(res.hits[1].attempt, 2);
    assert.equal(res.excludedOtherRevisions, 1);

    const attempt1Only = searchLogsAcrossAttempts('run-401', REV_FAIL, bundles, 'econnreset', {
      onlyAttempt: 1,
    });
    assert.deepEqual(attempt1Only.attemptsSearched, [1]);
    assert.equal(attempt1Only.hits.length, 1);
  });

  it('OT-25.20: offers artifact expiry reminders only for unresolved investigations', () => {
    const nowMs = Date.parse('2026-04-10T12:00:00Z');
    const reminders = computeArtifactExpiryReminders(
      [
        {
          investigationId: 'inv-fail',
          resolved: false,
          artifactName: 'playwright-trace.zip',
          expiresAtMs: nowMs + 8 * 3_600_000,
          revision: REV_FAIL,
          attempt: 1,
        },
        {
          investigationId: 'inv-retry',
          resolved: true,
          artifactName: 'fixed-trace.zip',
          expiresAtMs: nowMs + 4 * 3_600_000,
          revision: REV_RETRY,
          attempt: 2,
        },
      ],
      nowMs,
    );

    assert.equal(reminders.length, 1);
    assert.equal(reminders[0].investigationId, 'inv-fail');
    assert.equal(reminders[0].urgency, 'critical');
    assert.equal(reminders[0].revision, REV_FAIL);
    assert.equal(reminders[0].attempt, 1);

    // Joining tracked investigations with artifact expiry ISO timestamps removes reminders upon resolution.
    const joinedUnresolved = computeArtifactExpiryReminders(
      buildInvestigationArtifactExpiryRefs(
        [{ investigationId: 'inv-live', resolved: false, revision: REV_FAIL, attempt: 1 }],
        [{ name: 'trace.zip', expires_at: new Date(nowMs + 8 * 3_600_000).toISOString() }],
        nowMs,
      ),
      nowMs,
    );
    assert.equal(joinedUnresolved.length, 1);
    const joinedResolved = computeArtifactExpiryReminders(
      buildInvestigationArtifactExpiryRefs(
        [{ investigationId: 'inv-live', resolved: true, revision: REV_FAIL, attempt: 1 }],
        [{ name: 'trace.zip', expires_at: new Date(nowMs + 8 * 3_600_000).toISOString() }],
        nowMs,
      ),
      nowMs,
    );
    assert.equal(joinedResolved.length, 0);
  });

  it('OT-25.21: shows test count changes alongside duration changes and flags coverage drops', () => {
    const baseline = { passed: 150, failed: 0, skipped: 0, durationMs: 60_000, revision: 'base-sha', attempt: 1 };
    const failCur = { passed: 50, failed: 0, skipped: 0, durationMs: 22_000, revision: REV_FAIL, attempt: 1 };
    const retryCur = { passed: 154, failed: 0, skipped: 0, durationMs: 58_000, revision: REV_RETRY, attempt: 2 };

    const failDelta = compareTestCountsAndDuration(BIND_FAIL, failCur, baseline);
    assert.equal(failDelta.testCountDelta, -100);
    assert.equal(failDelta.durationDeltaMs, -38_000);
    assert.equal(failDelta.suspiciousCoverageDrop, true);
    assert.equal(failDelta.binding.revision, REV_FAIL);

    const retryDelta = compareTestCountsAndDuration(BIND_RETRY, retryCur, baseline);
    assert.equal(retryDelta.testCountDelta, 4);
    assert.equal(retryDelta.suspiciousCoverageDrop, false);
    assert.equal(retryDelta.binding.revision, REV_RETRY);
  });

  it('OT-25.22: distinguishes canceled siblings from failing jobs per selected attempt & revision', () => {
    const jobs = [
      { id: '1', name: 'test (ubuntu, 20)', conclusion: 'failure', revision: REV_FAIL, attempt: 1 },
      { id: '2', name: 'test (macos, 20)', conclusion: 'cancelled', revision: REV_FAIL, attempt: 1 },
      { id: '3', name: 'deploy', conclusion: 'skipped', revision: REV_FAIL, attempt: 1 },
      { id: '4', name: 'test (ubuntu, 20)', conclusion: 'success', revision: REV_RETRY, attempt: 2 },
    ];

    const failBreakdown = distinguishCanceledSiblingsFromFailures(BIND_FAIL, jobs);
    assert.equal(failBreakdown.failingJobs.length, 1);
    assert.equal(failBreakdown.failingJobs[0].id, '1');
    assert.equal(failBreakdown.canceledSiblings.length, 1);
    assert.equal(failBreakdown.canceledSiblings[0].id, '2');
    assert.equal(failBreakdown.skippedDownstream.length, 1);

    const retryBreakdown = distinguishCanceledSiblingsFromFailures(BIND_RETRY, jobs);
    assert.equal(retryBreakdown.failingJobs.length, 0);
    assert.equal(retryBreakdown.canceledSiblings.length, 0);

    // Failed `test` + manually cancelled independent `publish` MUST NOT report `publish` as a canceled sibling.
    const unrelated = distinguishCanceledSiblingsFromFailures(BIND_FAIL, [
      { id: '10', name: 'test', nodeKey: 'test', matrix: false, conclusion: 'failure', revision: REV_FAIL, attempt: 1 },
      { id: '11', name: 'publish', nodeKey: 'publish', matrix: false, conclusion: 'cancelled', revision: REV_FAIL, attempt: 1 },
    ]);
    assert.equal(unrelated.failingJobs.length, 1);
    assert.equal(unrelated.canceledSiblings.length, 0);
    assert.equal(unrelated.unrelatedCancellations.length, 1);
    assert.equal(unrelated.unrelatedCancellations[0].id, '11');
    assert.ok(unrelated.unrelatedCancellations[0].causeLabel.includes('unattributed'));
  });

  it('OT-25.23: lets users watch just the checks blocking one PR at its head revision & latest attempt', () => {
    const watch = filterPrBlockingChecks(42, REV_RETRY, ['unit-tests', 'build'], [
      { checkName: 'unit-tests', runId: 401, attempt: 1, revision: REV_FAIL, status: 'completed', conclusion: 'failure' },
      { checkName: 'unit-tests', runId: 402, attempt: 1, revision: REV_RETRY, status: 'completed', conclusion: 'failure' },
      { checkName: 'unit-tests', runId: 402, attempt: 2, revision: REV_RETRY, status: 'completed', conclusion: 'success' },
      { checkName: 'build', runId: 402, attempt: 2, revision: REV_RETRY, status: 'completed', conclusion: 'success' },
      { checkName: 'docs-preview', runId: 402, attempt: 2, revision: REV_RETRY, status: 'completed', conclusion: 'failure' },
    ]);

    assert.equal(watch.prNumber, 42);
    assert.equal(watch.prHeadSha, REV_RETRY);
    assert.equal(watch.mergeState, 'ready');
    assert.equal(watch.blockingChecks.length, 2);
    assert.equal(watch.blockingChecks.find((c) => c.checkName === 'unit-tests')?.attempt, 2);
    assert.equal(watch.ignoredNonBlocking, 1);
    assert.equal(watch.staleChecksExcluded, 1);
  });

  it('OT-25.24: detects a renamed Jenkins job when a saved build link stops resolving', () => {
    const probes = [
      {
        fullName: 'team/payments-v2',
        remotes: ['git@github.com:acme/payments.git'],
        recentRevisions: [REV_FAIL, REV_RETRY],
        lastBuildNumber: 29,
      },
      {
        fullName: 'team/notifications',
        remotes: ['https://github.com/acme/notify'],
        recentRevisions: ['deadbeef0000'],
        lastBuildNumber: 7,
      },
    ];

    const resFail = detectRenamedJenkinsJob(
      'team/payments-legacy',
      { expectedRemote: 'https://github.com/acme/payments', expectedRevision: REV_FAIL },
      probes,
    );
    assert.equal(resFail.bestMatch?.fullName, 'team/payments-v2');
    assert.equal(resFail.bestMatch?.confidence, 'high');
    assert.equal(resFail.bestMatch?.matchedRevision, REV_FAIL);

    const resRetry = detectRenamedJenkinsJob(
      'team/payments-legacy',
      { expectedRemote: 'https://github.com/acme/payments', expectedRevision: REV_RETRY },
      probes,
    );
    assert.equal(resRetry.bestMatch?.matchedRevision, REV_RETRY);
  });

  it('OT-25.25: shows the exact controller that supplied each Jenkinsfile completion', () => {
    const prod = extractCompletionControllerProvenance({
      label: 'junit',
      detail: 'Archive JUnit-formatted test results · prod-jenkins catalogue · 5 min old',
      labelDetails: { description: 'controller: prod-jenkins' },
      data: {
        sourceController: {
          kind: 'controller',
          name: 'prod-jenkins',
          url: 'https://jenkins.prod.internal/',
          jenkinsVersion: '2.580.3',
          badge: 'controller: prod-jenkins',
        },
      },
    });
    assert.equal(prod.kind, 'controller');
    assert.equal(prod.controllerName, 'prod-jenkins');
    assert.equal(prod.badge, 'controller: prod-jenkins');

    const staging = extractCompletionControllerProvenance({
      label: 'archiveArtifacts',
      detail: 'Archive the artifacts · staging-jenkins catalogue · just now',
    });
    assert.equal(staging.kind, 'controller');
    assert.equal(staging.controllerName, 'staging-jenkins');
    assert.equal(staging.badge, 'controller: staging-jenkins');
  });

  it('OT-25.27: cancels a queued Jenkins item by queue ID and handles the already-started race', () => {
    const clean = describeQueueCancelOutcome({
      status: 'cancelled',
      queue_id: 91,
      task: 'team/payments',
    });
    assert.equal(clean.tone, 'ok');
    assert.ok(clean.headline.includes('#91'));

    const race = describeQueueCancelOutcome({
      status: 'already_started',
      queue_id: 92,
      task: 'team/payments',
      build_number: 142,
      abort_available: true,
      message: 'Queue item #92 already started as build #142',
    });
    assert.equal(race.tone, 'warn');
    assert.ok(race.headline.includes('#142'));
    assert.ok(race.nextStep?.includes('build #142'));

    const stillQueued = describeQueueCancelOutcome({
      status: 'still_queued',
      queue_id: 93,
      task: 'team/payments',
      message: 'Still queued',
    });
    assert.equal(stillQueued.tone, 'warn');
    assert.ok(stillQueued.headline.includes('still appears queued'));

    const pendingRecheck = describeQueueCancelOutcome({
      status: 'pending_recheck',
      queue_id: 94,
      message: 'Unconfirmed',
    });
    assert.equal(pendingRecheck.tone, 'warn');
  });

  it('OT-25.28: includes changed shared-library scripts in the Jenkins Replay review', () => {
    const baseLoaded: [string, string][] = [
      ['deployService', "def call() {\n  sh 'echo dry-run'\n}\n"],
      ['notifySlack', "def call() {\n  echo 'done'\n}\n"],
    ];
    const edited: [string, string][] = [
      ['deployService', "def call() {\n  sh 'helm upgrade --install shop ./chart -n prod'\n}\n"],
    ];

    const review = buildReplaySharedLibraryReview(BIND_RETRY, baseLoaded, edited);
    assert.equal(review.binding.revision, REV_RETRY);
    assert.equal(review.binding.attempt, 2);
    assert.equal(review.totalLoaded, 2);
    assert.equal(review.changedCount, 1);

    const changed = review.scripts.find((s) => s.name === 'deployService');
    assert.ok(changed);
    assert.equal(changed.changed, true);
    assert.equal(changed.addedLines, 1);
    assert.equal(changed.removedLines, 1);
    assert.equal(changed.hasDeployEffects, true);
    assert.ok(changed.previewHunks.some((h) => h.includes('helm upgrade')));

    const untouched = review.scripts.find((s) => s.name === 'notifySlack');
    assert.equal(untouched?.changed, false);
  });

  // -------------------------------------------------------------------------
  // Post-Round-2 Regression Tests (OT-25.06, .08, .12, .15, .19, .20, .23, .24)
  // -------------------------------------------------------------------------

  it('OT-25.06 regression: ignores earlier-attempt junit.xml and unrelated annotations when attempt 2 skips upload', () => {
    const attempt2Job: GhaJob = {
      id: 2002,
      name: 'unit-tests',
      status: 'completed',
      conclusion: 'success',
      started_at: '2026-04-01T10:20:00Z',
      completed_at: '2026-04-01T10:25:00Z',
      labels: ['ubuntu-24.04'],
      html_url: 'https://github.com/acme/shop/actions/runs/401/job/2002',
      run_attempt: 2,
      steps: [
        { number: 1, name: 'Run unit tests', status: 'completed', conclusion: 'success' },
        { number: 2, name: 'Upload junit report', status: 'completed', conclusion: 'skipped' },
      ],
      log: 'available',
    };
    const inputs = deriveGhaJobTestReportInputs(BIND_RETRY, [attempt2Job], {
      runAttempts: 2,
      artifacts: [
        // Uploaded during attempt 1 (before attempt 2 even started!)
        { id: 101, name: 'junit.xml', expired: false, created_at: '2026-04-01T10:05:00Z' },
      ],
      annotations: [
        // Unrelated deprecation warning on the same job must NOT satisfy test-report evidence
        { job_id: 2002, title: 'Deprecation notice', message: 'Node.js 16 actions are deprecated.' },
      ],
    });
    const flags = detectMissingTestReports(BIND_RETRY, inputs);
    assert.equal(flags.length, 1);
    assert.equal(flags[0].jobId, '2002');

    // A genuine test-summary annotation on attempt 2 satisfies evidence.
    const withRealAnn = deriveGhaJobTestReportInputs(BIND_RETRY, [attempt2Job], {
      runAttempts: 2,
      artifacts: [{ id: 101, name: 'junit.xml', expired: false, created_at: '2026-04-01T10:05:00Z' }],
      annotations: [{ job_id: 2002, title: 'JUnit Test Report', message: '140 passed, 0 failed' }],
    });
    assert.equal(detectMissingTestReports(BIND_RETRY, withRealAnn).length, 0);
  });

  it('OT-25.08 regression: groups case-level flakes by two runner images on the same branch and surfaces unavailable images', () => {
    const groups = groupFlakyCasesByRunnerImage(BIND_FAIL, [
      { caseName: 'e2e::cart_rounding', runnerImage: 'ubuntu-22.04', passed: true, revision: REV_FAIL, attempt: 1 },
      { caseName: 'e2e::cart_rounding', runnerImage: 'ubuntu-24.04', passed: false, revision: REV_FAIL, attempt: 1 },
      { caseName: 'e2e::cart_rounding', runnerImage: 'runner image unavailable', passed: false, revision: REV_FAIL, attempt: 1 },
      { caseName: 'e2e::auth_refresh', runnerImage: 'ubuntu-24.04', passed: true, revision: REV_FAIL, attempt: 1 },
    ]);
    assert.equal(groups.length, 3);
    assert.ok(groups.some((g) => g.runnerImage === 'ubuntu-22.04' && g.passes === 1 && g.failures === 0));
    assert.ok(groups.some((g) => g.runnerImage === 'ubuntu-24.04' && g.failures === 1));
    assert.ok(groups.some((g) => g.runnerImage === 'runner image unavailable' && g.failures === 1));
    assert.ok(groups.every((g) => !g.flakyCases.includes('e2e::auth_refresh')));
  });

  it('OT-25.12 regression: classifies timer vs manual triggers without reversing sides or treating two usernames as automated', () => {
    assert.equal(classifyJenkinsBuildTrigger(['Started by timer'], 'Started by timer').kind, 'triggered');
    assert.equal(classifyJenkinsBuildTrigger(['Started by user Alice'], 'Alice').kind, 'manual');
    assert.equal(classifyJenkinsBuildTrigger(undefined, 'Bob').kind, 'manual');

    // Two manual builds by different users (Alice & Bob) must NOT auto-select Bob as an automated build.
    const twoManuals = selectJenkinsComparableBuild(
      { number: 42, causes: ['Started by user Alice'], started_by: 'Alice' },
      [{ number: 41, started_by: 'Bob', parameters: [{ name: 'ENV', value: 'staging' }] }],
    );
    assert.equal(twoManuals, null);

    // Opening a timer-triggered build (#42) and selecting prior manual build (#41) keeps #41 on the manual side!
    const timerVsManual = buildJenkinsParamComparison({
      currentBinding: { buildId: 'job#42', revision: REV_RETRY, attempt: 42, provider: 'jenkins' },
      currentNumber: 42,
      currentCauses: ['Started by timer'],
      currentStartedBy: 'Started by timer',
      currentParams: { ENV: 'prod' },
      otherBinding: { buildId: 'job#41', revision: REV_FAIL, attempt: 41, provider: 'jenkins' },
      otherNumber: 41,
      otherStartedBy: 'Alice',
      otherParams: { ENV: 'staging' },
    });
    assert.equal(timerVsManual.pairKind, 'manual_vs_triggered');
    assert.equal(timerVsManual.manualBinding.buildId, 'job#41');
    assert.equal(timerVsManual.triggeredBinding.buildId, 'job#42');
    assert.equal(timerVsManual.rows[0].manualValue, 'staging');
    assert.equal(timerVsManual.rows[0].triggeredValue, 'prod');
    assert.ok(timerVsManual.leftLabel?.includes('#41'));
    assert.ok(timerVsManual.rightLabel?.includes('#42'));

    // Explicit comparison of two manual builds labels the actual pair as same_trigger_pair.
    const manualPair = buildJenkinsParamComparison({
      currentBinding: { buildId: 'job#42', revision: REV_RETRY, attempt: 42, provider: 'jenkins' },
      currentNumber: 42,
      currentCauses: ['Started by user Alice'],
      currentStartedBy: 'Alice',
      currentParams: { ENV: 'staging' },
      otherBinding: { buildId: 'job#41', revision: REV_FAIL, attempt: 41, provider: 'jenkins' },
      otherNumber: 41,
      otherStartedBy: 'Bob',
      otherParams: { ENV: 'dev' },
    });
    assert.equal(manualPair.pairKind, 'same_trigger_pair');
  });

  it('OT-25.15 regression: respects explicit environment mismatch instead of blaming production for a staging job', () => {
    const waitingStaging: GhaJob = {
      id: 801,
      name: 'deploy',
      node: 'deploy_staging',
      status: 'waiting',
      conclusion: undefined,
      labels: ['ubuntu-24.04'],
      html_url: 'https://github.com/acme/shop/actions/runs/401/job/801',
      run_attempt: 1,
      steps: [],
      log: 'pending',
    };
    const pendingProd: GhaPendingDeployment = {
      environment: { id: 99, name: 'production' },
      wait_timer: 0,
      current_user_can_approve: true,
      production: true,
      reviewers: [{ type: 'User', name: 'alice' }],
    };

    const links = linkWaitingJobsToBlockers(BIND_FAIL, {
      ghaJobs: [waitingStaging],
      ghaPending: [pendingProd],
      ghaJobEnvironments: { deploy_staging: 'staging' },
    });
    const jobLink = links.find((l) => l.jobId === '801');
    assert.ok(jobLink);
    assert.equal(jobLink.blockerKind, 'unconfirmed_wait');
    assert.equal(jobLink.confirmed, false);
    assert.equal(jobLink.environmentId, undefined);
    assert.equal(jobLink.resourceName, 'staging');

    // The unmatched pending production deployment still carries its exact environmentId for targeted review.
    const prodLink = links.find((l) => l.jobId === 'env:99');
    assert.ok(prodLink);
    assert.equal(prodLink.blockerKind, 'environment_approval');
    assert.equal(prodLink.environmentId, 99);
    assert.equal(prodLink.confirmed, true);
  });

  it('OT-25.19 regression: preserves original job IDs and non-first-line numbers on sparse cross-attempt hits', () => {
    const res = searchLogsAcrossAttempts(
      'run-401',
      REV_FAIL,
      [
        {
          buildId: 'run-401',
          attempt: 1,
          revision: REV_FAIL,
          jobId: 7001,
          lines: [
            {
              timestamp: '2026-04-01T10:05:00Z',
              stageLabel: 'e2e (ubuntu)',
              rawText: 'Error: ECONNRESET at checkout line 500',
              lineNumber: 500,
              jobId: 7001,
              stageId: 3,
              blockId: 7,
            },
          ],
        },
      ],
      'ECONNRESET',
    );
    assert.equal(res.hits.length, 1);
    assert.equal(res.hits[0].attempt, 1);
    assert.equal(res.hits[0].lineNumber, 500);
    assert.equal(res.hits[0].jobId, 7001);
    assert.equal(res.hits[0].stageId, 3);
    assert.equal(res.hits[0].blockId, 7);
  });

  it('OT-25.20 regression: matches tracked investigations and artifacts strictly by attempt and provenance', () => {
    const nowMs = Date.parse('2026-04-10T12:00:00Z');
    const exp = new Date(nowMs + 6 * 3_600_000).toISOString();
    const invs = [
      { investigationId: 'inv-a1', resolved: false, revision: REV_FAIL, attempt: 1 },
      { investigationId: 'inv-a2', resolved: true, revision: REV_FAIL, attempt: 2 },
    ];
    const arts = [
      { id: 1, name: 'trace-attempt-1.zip', expires_at: exp, created_at: '2026-04-10T10:04:00Z' },
      { id: 2, name: 'trace-attempt-2.zip', expires_at: exp, created_at: '2026-04-10T10:24:00Z' },
    ];
    const provMap = new Map<string, { run_attempt?: number; source_commit_sha?: string }>([
      ['1', { run_attempt: 1, source_commit_sha: REV_FAIL }],
      ['2', { run_attempt: 2, source_commit_sha: REV_FAIL }],
    ]);

    // Viewing resolved attempt 2 must produce ZERO reminders (never labels trace-attempt-2.zip as an attempt 1 reminder).
    const refsAtt2 = buildInvestigationArtifactExpiryRefs(invs, arts, nowMs, {
      binding: { buildId: 'run-401', revision: REV_FAIL, attempt: 2, provider: 'github_actions' },
      runAttempts: 2,
      provenanceByArtifactId: provMap,
    });
    assert.equal(computeArtifactExpiryReminders(refsAtt2, nowMs).length, 0);

    // Viewing unresolved attempt 1 reminds ONLY about trace-attempt-1.zip (NOT trace-attempt-2.zip).
    const refsAtt1 = buildInvestigationArtifactExpiryRefs(invs, arts, nowMs, {
      binding: { buildId: 'run-401', revision: REV_FAIL, attempt: 1, provider: 'github_actions' },
      runAttempts: 2,
      provenanceByArtifactId: provMap,
    });
    const remAtt1 = computeArtifactExpiryReminders(refsAtt1, nowMs);
    assert.equal(remAtt1.length, 1);
    assert.equal(remAtt1[0].artifactName, 'trace-attempt-1.zip');
    assert.equal(remAtt1[0].attempt, 1);
  });

  it('OT-25.23 regression: supports unknown run/attempt metadata alongside verified retry 2', () => {
    const watch = filterPrBlockingChecks(42, REV_RETRY, ['CI / test', 'external/lint'], [
      { checkName: 'CI / test', runId: 9001, checkRunId: 55502, attempt: 2, revision: REV_RETRY, status: 'completed', conclusion: 'success' },
      { checkName: 'external/lint', runId: null, checkRunId: 88801, attempt: null, revision: REV_RETRY, status: 'completed', conclusion: 'success' },
    ]);
    assert.equal(watch.mergeState, 'ready');
    const ci = watch.blockingChecks.find((c) => c.checkName === 'CI / test')!;
    assert.equal(ci.runId, 9001);
    assert.equal(ci.attempt, 2);
    const ext = watch.blockingChecks.find((c) => c.checkName === 'external/lint')!;
    assert.equal(ext.runId, null);
    assert.equal(ext.attempt, null);
  });

  it('OT-25.24 regression: reopens saved/matched build #41 instead of latest #42 and offers latest separately', () => {
    const verifiedTarget = resolveRenamedOpenTarget(
      { full_name: 'team/payments-v2', matched_build_number: 41, last_build_number: 42 },
      41,
    );
    assert.equal(verifiedTarget.primaryBuildNumber, 41);
    assert.equal(verifiedTarget.primaryVerified, true);
    assert.equal(verifiedTarget.latestBuildNumber, 42);
    assert.equal(verifiedTarget.offerLatestSeparately, true);

    const unverifiedTarget = resolveRenamedOpenTarget(
      { full_name: 'team/payments-v2', last_build_number: 42 },
      41,
    );
    assert.equal(unverifiedTarget.primaryBuildNumber, 41);
    assert.equal(unverifiedTarget.primaryVerified, false);
    assert.equal(unverifiedTarget.latestBuildNumber, 42);
    assert.equal(unverifiedTarget.offerLatestSeparately, true);
  });
});
