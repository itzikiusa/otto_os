// Pass 4 CI Major Tasks (OT-25.01, OT-25.02, OT-25.03):
// - OT-25.01: Causal failure isolation across 30-job dependency graphs, matrix
//   variants, fail-fast canceled siblings, and Jenkins sequential/parallel stages.
// - OT-25.02: Equivalent-run failure comparison classifying new_regression,
//   repeated_deterministic, intermittent_flake, and insufficient_history;
//   separate histories in mixed runs; blind rerun suppression & scoped follow-ups.
// - OT-25.03: Cross-provider artifact provenance tracing across GitHub Actions
//   and Jenkins by digest, redacted inputs, test counts, and same-name
//   substitution detection.

import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import type {
  GhaArtifact,
  GhaGraph,
  GhaJob,
  GhaRun,
  JenkinsBuildDetail,
  JenkinsBuildFacts,
  JenkinsStage,
  JenkinsTestSummary,
} from '../src/lib/api/types';
import {
  buildRunRerunAdvisory,
  classificationMeta,
  classifyFailureAgainstHistory,
  compareJenkinsFailuresAgainstHistory,
  evaluateRerunGuard,
  integrityMeta,
  isolateDagFailures,
  isolateGhaRunFailures,
  isolateJenkinsStageFailures,
  normalizeArtifactDigest,
  normalizeFailureSignature,
  provenanceFromGhaArtifact,
  provenanceFromJenkinsArtifact,
  resolveGhaArtifactProvenanceMap,
  traceArtifactProvenance,
  type ArtifactProvenance,
  type DagJobInput,
  type DagNodeInput,
} from '../src/modules/ci/ciAnalysisModel.ts';

describe('OT-25.01 · Causal failure isolation across dependent jobs and matrix variants', () => {
  it('isolates broken shared setup origin and independent test failure in a 30-job fixture', () => {
    const nodes: DagNodeInput[] = [
      { key: 'setup', name: 'Shared Setup', needs: [], matrix: false },
      { key: 'build', name: 'Build', needs: ['setup'], matrix: false },
      { key: 'unit-auth', name: 'Unit Auth', needs: [], matrix: false },
      ...Array.from({ length: 19 }, (_, idx) => ({
        key: `svc-${idx + 1}`,
        name: `Service ${idx + 1}`,
        needs: ['build'],
        matrix: false,
      })),
      { key: 'e2e', name: 'E2E Matrix', needs: ['setup'], matrix: true },
    ];

    const jobs: DagJobInput[] = [
      {
        id: '1',
        node_key: 'setup',
        name: 'Shared Setup',
        status: 'completed',
        conclusion: 'failure',
        failed_step: 'Setup toolchain & cache',
        error_excerpt: 'curl: (22) 503 Service Unavailable',
        started_at_ms: 1000,
        completed_at_ms: 2000,
      },
      {
        id: '2',
        node_key: 'build',
        name: 'Build',
        status: 'completed',
        conclusion: 'skipped',
      },
      {
        id: '3',
        node_key: 'unit-auth',
        name: 'Unit Auth',
        status: 'completed',
        conclusion: 'failure',
        failed_step: 'Run auth unit tests',
        error_excerpt: 'FAIL auth::token_expiry expected 200 got 401',
        started_at_ms: 1000,
        completed_at_ms: 4500,
      },
      ...Array.from({ length: 19 }, (_, idx) => ({
        id: String(4 + idx),
        node_key: `svc-${idx + 1}`,
        name: `Service ${idx + 1}`,
        status: 'completed',
        conclusion: (idx + 1) % 5 === 0 ? 'cancelled' : 'skipped',
      })),
      ...Array.from({ length: 8 }, (_, idx) => ({
        id: String(23 + idx),
        node_key: 'e2e',
        name: `E2E Matrix (shard-${idx + 1})`,
        status: 'completed',
        conclusion: 'skipped',
        matrix_axes: [`shard-${idx + 1}`],
      })),
    ];

    assert.equal(jobs.length, 30);
    const iso = isolateDagFailures(nodes, jobs);

    assert.equal(iso.total_jobs, 30);
    assert.equal(iso.failed_jobs, 2);
    assert.equal(iso.actionable_count, 2);
    assert.equal(iso.origin_count, 1);
    assert.equal(iso.independent_count, 1);
    assert.equal(iso.primary_origin?.node_key, 'setup');
    assert.equal(iso.primary_origin?.role, 'origin');
    assert.equal(iso.primary_origin?.category, 'shared_setup');
    assert.equal(iso.primary_origin?.cascade_downstream_count, 21);

    assert.equal(iso.independent_failures.length, 1);
    assert.equal(iso.independent_failures[0].node_key, 'unit-auth');
    assert.equal(iso.independent_failures[0].role, 'independent');
    assert.equal(iso.independent_failures[0].category, 'test_failure');
    assert.equal(iso.cascade_skipped_count + iso.cascade_canceled_count, 28);
    assert.ok(iso.cascades.every((c) => c.caused_by.length === 1 && c.caused_by[0] === 'setup'));
  });

  it('groups identical GHA matrix failures, extracts common axes, and counts fail-fast canceled siblings', () => {
    const graph: GhaGraph = {
      source: 'workflow_file',
      nodes: [
        {
          key: 'test',
          name: 'test',
          needs: [],
          jobs: [10, 11, 12, 13],
          status: 'completed',
          conclusion: 'failure',
          matrix: true,
        },
        {
          key: 'deploy',
          name: 'deploy',
          needs: ['test'],
          jobs: [],
          status: 'completed',
          conclusion: 'skipped',
          matrix: false,
        },
      ],
    };
    const mkJob = (
      id: number,
      name: string,
      conclusion: GhaJob['conclusion'],
      failedStep?: string,
      completedAt?: string,
    ): GhaJob => ({
      id,
      name,
      status: 'completed',
      conclusion,
      started_at: '2026-04-01T10:00:00Z',
      completed_at: completedAt,
      labels: ['ubuntu-latest'],
      html_url: `https://github.com/acme/shop/actions/runs/1/job/${id}`,
      run_attempt: 1,
      log: 'available',
      node: 'test',
      steps: [
        { number: 1, name: 'Checkout', status: 'completed', conclusion: 'success' },
        ...(failedStep ? [{ number: 2, name: failedStep, status: 'completed', conclusion: 'failure' as const }] : []),
      ],
    });
    const jobs: GhaJob[] = [
      mkJob(10, 'test (ubuntu-latest, 18)', 'failure', 'Run cargo test', '2026-04-01T10:01:00Z'),
      mkJob(11, 'test (ubuntu-latest, 20)', 'failure', 'Run cargo test', '2026-04-01T10:02:00Z'),
      mkJob(12, 'test (macos-latest, 20)', 'cancelled', undefined, '2026-04-01T10:02:05Z'),
      mkJob(13, 'test (macos-latest, 18)', 'success', undefined, '2026-04-01T10:01:30Z'),
    ];

    const iso = isolateGhaRunFailures(graph, jobs);
    assert.equal(iso.actionable_count, 1);
    assert.equal(iso.primary_origin?.variant_count, 2);
    assert.equal(iso.primary_origin?.total_matrix_variants, 4);
    assert.equal(iso.primary_origin?.representative_job_id, '10');
    assert.deepEqual(iso.primary_origin?.common_axes, ['ubuntu-latest']);
    assert.equal(iso.primary_origin?.canceled_siblings, 1);
    assert.equal(iso.cascade_skipped_count, 1);
    assert.equal(iso.cascade_canceled_count, 1);
  });

  it('isolates Jenkins sequential stage cascades and parallel branch independent test failures', () => {
    const stages: JenkinsStage[] = [
      { id: '1', name: 'Checkout', status: 'success', start_ms: 1000, duration_ms: 500, children: [] },
      {
        id: '2',
        name: 'Test',
        status: 'failed',
        start_ms: 2000,
        duration_ms: 4000,
        children: [
          {
            id: '2a',
            name: 'linux-18',
            status: 'failed',
            start_ms: 2000,
            duration_ms: 1200,
            children: [{ id: '2a1', name: 'Setup DB', status: 'failed', start_ms: 2000, duration_ms: 1200, children: [] }],
          },
          {
            id: '2b',
            name: 'linux-20',
            status: 'failed',
            start_ms: 2000,
            duration_ms: 1500,
            children: [{ id: '2b1', name: 'Setup DB', status: 'failed', start_ms: 2000, duration_ms: 1500, children: [] }],
          },
          {
            id: '2c',
            name: 'auth-spec',
            status: 'failed',
            start_ms: 2000,
            duration_ms: 3400,
            children: [],
          },
        ],
      },
      { id: '3', name: 'Deploy', status: 'skipped', start_ms: 0, duration_ms: 0, children: [] },
    ];
    const tests: JenkinsTestSummary = {
      passed: 90,
      failed: 1,
      skipped: 0,
      failures: [
        {
          enclosing_blocks: ['2c'],
          class_name: 'AuthSpec',
          name: 'rejectsExpiredJwt',
          status: 'FAILED',
          error: 'expected 401 got 200',
        },
      ],
    };

    const iso = isolateJenkinsStageFailures(stages, tests);
    assert.equal(iso.origin_count, 1);
    assert.equal(iso.independent_count, 1);
    assert.equal(iso.primary_origin?.failed_step, 'Setup DB');
    assert.equal(iso.primary_origin?.variant_count, 2);
    assert.equal(iso.independent_failures[0].representative_job_id, '2c');
    assert.equal(iso.cascade_skipped_count, 1);
  });

  it('keeps executed always() downstream failure with distinct evidence actionable', () => {
    const nodes: DagNodeInput[] = [
      { key: 'setup', name: 'Setup', needs: [], matrix: false },
      { key: 'audit', name: 'Audit (always)', needs: ['setup'], matrix: false },
      { key: 'pkg', name: 'Package', needs: ['setup'], matrix: false },
    ];
    const jobs: DagJobInput[] = [
      {
        id: '1',
        node_key: 'setup',
        name: 'Setup',
        status: 'completed',
        conclusion: 'failure',
        failed_step: 'Install deps',
        error_excerpt: 'npm ERR! 503 Service Unavailable',
        completed_at_ms: 2000,
      },
      {
        id: '2',
        node_key: 'audit',
        name: 'Audit (always)',
        status: 'completed',
        conclusion: 'failure',
        failed_step: 'Check SPDX headers',
        error_excerpt: 'AssertionError: missing license header in billing.ts:4',
        completed_at_ms: 3000,
      },
      {
        id: '3',
        node_key: 'pkg',
        name: 'Package',
        status: 'completed',
        conclusion: 'failure',
        failed_step: 'Download build artifact',
        error_excerpt: 'Error: missing artifact from upstream setup',
        completed_at_ms: 2500,
      },
    ];
    const iso = isolateDagFailures(nodes, jobs);
    assert.equal(iso.actionable_count, 2);
    assert.equal(iso.primary_origin?.node_key, 'setup');
    assert.equal(iso.independent_failures.length, 1);
    assert.equal(iso.independent_failures[0].node_key, 'audit');
    assert.equal(iso.cascade_failed_count, 1);
    assert.ok(iso.cascades.some((c) => c.node_key === 'pkg' && c.role === 'cascade_failed'));
    assert.ok(!iso.cascades.some((c) => c.node_key === 'audit'));
  });
});

describe('OT-25.02 · Recent equivalent-run comparison and rerun suppression', () => {
  it('keeps separate histories for a mixed intermittent flake + deterministic new failure and recommends scoped follow-ups', () => {
    const flakeSig = normalizeFailureSignature('Run browser e2e', '2026-04-01T10:01:02Z timeout after 30.2s');
    const regSig = normalizeFailureSignature('Run unit tests', 'FAIL src/cart.ts:84 expected 2000 got 1999');

    const flakeCmp = classifyFailureAgainstHistory(
      {
        target_key: 'e2e',
        target_name: 'e2e (chrome)',
        variant_key: 'e2e (chrome)',
        signature: flakeSig,
        failed_step: 'Run browser e2e',
        current_commit_sha: 'deadbeef1234',
        current_branch: 'main',
      },
      [
        { run_id: '104', run_number: 104, commit_sha: 'aaa1111', branch: 'main', conclusion: 'success' },
        { run_id: '103', run_number: 103, commit_sha: 'bbb2222', branch: 'main', conclusion: 'failure', failure_signature: flakeSig },
        { run_id: '102', run_number: 102, commit_sha: 'ccc3333', branch: 'main', conclusion: 'success' },
      ],
    );

    const regCmp = classifyFailureAgainstHistory(
      {
        target_key: 'unit',
        target_name: 'unit-cart',
        variant_key: 'unit-cart',
        signature: regSig,
        failed_step: 'Run unit tests',
        current_commit_sha: 'deadbeef1234',
        current_branch: 'main',
      },
      [
        { run_id: '104', run_number: 104, commit_sha: 'aaa1111', branch: 'main', conclusion: 'success' },
        { run_id: '103', run_number: 103, commit_sha: 'bbb2222', branch: 'main', conclusion: 'success' },
      ],
    );

    assert.equal(flakeCmp.classification, 'intermittent_flake');
    assert.equal(flakeCmp.suggest_rerun, true);
    assert.equal(flakeCmp.suppress_blind_rerun, false);
    assert.equal(flakeCmp.recent_outcomes.length, 3);

    assert.equal(regCmp.classification, 'new_regression');
    assert.equal(regCmp.suggest_rerun, false);
    assert.equal(regCmp.suppress_blind_rerun, true);
    assert.equal(regCmp.last_green_commit, 'aaa1111');
    assert.equal(regCmp.recent_outcomes.length, 2);

    const advisory = buildRunRerunAdvisory([flakeCmp, regCmp]);
    assert.equal(advisory.suppress_blind_rerun, true);
    assert.equal(advisory.overall_suggest_rerun, false);
    assert.equal(advisory.comparisons.length, 2);
    assert.equal(advisory.scoped_follow_ups[0].target_key, 'unit');
    assert.equal(advisory.scoped_follow_ups[0].action, 'investigate_regression');
    assert.equal(advisory.scoped_follow_ups[1].target_key, 'e2e');
    assert.equal(advisory.scoped_follow_ups[1].action, 'scoped_rerun');

    const guard = evaluateRerunGuard(advisory);
    assert.equal(guard.suppressed, true);
    assert.ok(guard.warning?.includes('Blind rerun suppressed'));
  });

  it('classifies repeated_deterministic and insufficient_history accurately', () => {
    const sig = normalizeFailureSignature('Compile', 'error[E0308]: mismatched types');
    const repeated = classifyFailureAgainstHistory(
      {
        target_key: 'build',
        target_name: 'build',
        variant_key: 'build',
        signature: sig,
        failed_step: 'Compile',
        current_commit_sha: 'abc12345',
        current_branch: 'feat/x',
      },
      [
        {
          run_id: '50',
          run_number: 50,
          commit_sha: 'abc12345',
          branch: 'feat/x',
          conclusion: 'failure',
          failure_signature: sig,
        },
      ],
    );
    assert.equal(repeated.classification, 'repeated_deterministic');
    assert.equal(repeated.suppress_blind_rerun, true);
    assert.equal(repeated.suggest_rerun, false);
    assert.equal(repeated.scope, 'same_commit');
    assert.equal(classificationMeta(repeated.classification).tone, 'bad');

    const insufficient = classifyFailureAgainstHistory(
      {
        target_key: 'new-job',
        target_name: 'new-job',
        variant_key: 'new-job',
        signature: sig,
        current_commit_sha: 'abc12345',
        current_branch: 'feat/x',
      },
      [],
    );
    assert.equal(insufficient.classification, 'insufficient_history');
    assert.equal(insufficient.suggest_rerun, false);
    assert.equal(insufficient.recommended_action, 'inspect_logs');
  });

  it('evaluates Jenkins build failure history from cached BuildFacts stage ticks', () => {
    const stages: JenkinsStage[] = [
      { id: '1', name: 'Build', status: 'failed', start_ms: 1000, duration_ms: 3000, children: [] },
    ];
    const iso = isolateJenkinsStageFailures(stages, null);
    const recent: JenkinsBuildFacts[] = [
      {
        controller_id: 'jk-1',
        job: 'team/api',
        number: 41,
        result: 'FAILURE',
        building: false,
        timestamp: 1_700_000_000_000,
        duration_ms: 2900,
        display_name: '#41',
        commit: 'deadbeef1234',
        branch: 'main',
        parameters: [],
        stages: [{ name: 'Build', status: 'failed', duration_ms: 2900 }],
      },
    ];
    const adv = compareJenkinsFailuresAgainstHistory(42, 'deadbeef1234', 'main', iso, recent);
    assert.equal(adv.overall_classification, 'repeated_deterministic');
    assert.equal(adv.suppress_blind_rerun, true);
  });

  it('does not count prior Compile failure or missing stage ticks as a failure of Test stage', () => {
    const stages: JenkinsStage[] = [
      { id: '1', name: 'Compile', status: 'success', start_ms: 1000, duration_ms: 1000, children: [] },
      { id: '2', name: 'Test', status: 'failed', start_ms: 2000, duration_ms: 3000, children: [] },
    ];
    const iso = isolateJenkinsStageFailures(stages, null);
    const recent: JenkinsBuildFacts[] = [
      {
        controller_id: 'jk-1',
        job: 'team/api',
        number: 41,
        result: 'FAILURE',
        building: false,
        timestamp: 1_700_000_000_000,
        duration_ms: 1500,
        display_name: '#41',
        commit: 'deadbeef1234',
        branch: 'main',
        parameters: [],
        stages: [{ name: 'Compile', status: 'failed', duration_ms: 1500 }],
      },
      {
        controller_id: 'jk-1',
        job: 'team/api',
        number: 40,
        result: 'FAILURE',
        building: false,
        timestamp: 1_699_999_000_000,
        duration_ms: 1200,
        display_name: '#40',
        commit: 'deadbeef1234',
        branch: 'main',
        parameters: [],
      },
    ];
    const adv = compareJenkinsFailuresAgainstHistory(42, 'deadbeef1234', 'main', iso, recent);
    assert.equal(adv.overall_classification, 'insufficient_history');
    assert.equal(adv.comparisons[0].compared_runs, 0);
    assert.equal(adv.comparisons[0].same_failure_count, 0);
  });
});

describe('OT-25.03 · Cross-provider artifact provenance and substitution detection', () => {
  const DIGEST_A = 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
  const DIGEST_B = 'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';

  it('follows a promoted artifact across GitHub Actions and Jenkins by digest and flags a substituted same-name artifact', () => {
    const ghaRun: GhaRun = {
      id: 9001,
      repo: 'acme/api',
      workflow_id: 4,
      name: 'Build & Test',
      display_title: 'Release 2.4.0',
      run_number: 42,
      run_attempt: 1,
      event: 'push',
      status: 'completed',
      conclusion: 'success',
      head_branch: 'main',
      head_sha: '9f2c1b0e4a8d7f6c5b3a2e1d0f9c8b7a6e5d4c3b',
      created_at: '2026-04-01T10:00:00Z',
      updated_at: '2026-04-01T10:05:00Z',
      html_url: 'https://github.com/acme/api/actions/runs/9001',
      path: '.github/workflows/build.yml',
      attempts: 1,
      pull_requests: [],
    };
    const ghaJobs: GhaJob[] = [
      {
        id: 1,
        name: 'unit-tests',
        status: 'completed',
        conclusion: 'success',
        labels: ['ubuntu-latest'],
        html_url: 'https://github.com/acme/api/actions/runs/9001/job/1',
        run_attempt: 1,
        steps: [],
        log: 'available',
      },
      {
        id: 2,
        name: 'integration-tests',
        status: 'completed',
        conclusion: 'success',
        labels: ['ubuntu-latest'],
        html_url: 'https://github.com/acme/api/actions/runs/9001/job/2',
        run_attempt: 1,
        steps: [],
        log: 'available',
      },
    ];
    const ghaArt: GhaArtifact = {
      id: 77,
      name: 'service-linux-amd64.tar.gz',
      size_in_bytes: 4_200_000,
      expired: false,
      created_at: '2026-04-01T10:04:00Z',
      digest: DIGEST_A.toUpperCase(),
    };

    const ghaProv = provenanceFromGhaArtifact('gha-1', ghaRun, ghaJobs, ghaArt, {
      release_channel: 'stable',
      deploy_token: 'ghp_1234567890abcdef1234',
    });
    assert.equal(ghaProv.digest, DIGEST_A);
    assert.equal(ghaProv.digest_verified, true);
    assert.equal(ghaProv.build_inputs.find((i) => i.name === 'deploy_token')?.redacted, true);
    assert.equal(ghaProv.test_results?.passed, 2);
    assert.equal(ghaProv.test_results?.failed, 0);

    const jenkinsDetail: JenkinsBuildDetail = {
      number: 18,
      result: 'SUCCESS',
      building: false,
      timestamp: Date.parse('2026-04-01T10:15:00Z'),
      duration_ms: 8000,
      display_name: '#18 promote-api',
      estimated_duration_ms: 8000,
      causes: ['Started by user alice'],
      parameters: [
        { name: 'TARGET_ENV', value: 'staging', secret: false },
        { name: 'PROD_PASSWORD', secret: true },
        { name: 'ARTIFACT_DIGEST', value: DIGEST_A, secret: false },
      ],
      revision: '9f2c1b0e4a8d7f6c5b3a2e1d0f9c8b7a6e5d4c3b',
      branch: 'refs/remotes/origin/main',
      changes: [],
      artifacts: [{ file_name: 'service-linux-amd64.tar.gz', relative_path: 'release/service-linux-amd64.tar.gz' }],
    };
    const jenkinsTests: JenkinsTestSummary = { passed: 18, failed: 0, skipped: 0, failures: [] };
    const jenkinsProv = provenanceFromJenkinsArtifact(
      'jk-prod',
      'release/promote-api',
      jenkinsDetail,
      jenkinsDetail.artifacts[0],
      jenkinsTests,
    );
    assert.equal(jenkinsProv.digest, DIGEST_A);
    assert.equal(jenkinsProv.build_inputs.find((i) => i.name === 'PROD_PASSWORD')?.redacted, true);

    // 1. Clean 2-pipeline cross-provider promotion chain.
    const clean = traceArtifactProvenance(jenkinsProv, [ghaProv]);
    assert.equal(clean.integrity_status, 'verified_chain');
    assert.equal(integrityMeta(clean.integrity_status).tone, 'ok');
    assert.equal(clean.hops.length, 2);
    assert.equal(clean.hops[0].relation, 'origin');
    assert.equal(clean.hops[0].provenance.provider, 'github_actions');
    assert.equal(clean.hops[1].relation, 'promoted_match');
    assert.equal(clean.hops[1].provenance.provider, 'jenkins');
    assert.deepEqual(clean.providers_crossed, ['github_actions', 'jenkins']);
    assert.equal(clean.origin_source_verified, true);
    assert.equal(clean.substitutions.length, 0);

    // 2. Substituted artifact bearing the SAME name with DIGEST_B.
    const substituted: ArtifactProvenance = {
      ...jenkinsProv,
      artifact_path: 'deploy/service-linux-amd64.tar.gz',
      digest: DIGEST_B,
      repo_or_job: 'deploy/prod-api',
      run_id: '19',
      run_number: 19,
      stage_role: 'deploy',
      source_commit_sha: '1111111111111111111111111111111111111111',
    };
    const flagged = traceArtifactProvenance(jenkinsProv, [ghaProv, substituted]);
    assert.equal(flagged.integrity_status, 'substituted');
    assert.equal(integrityMeta(flagged.integrity_status).tone, 'bad');
    assert.equal(flagged.substitutions.length, 1);
    assert.equal(flagged.substitutions[0].severity, 'critical');
    assert.equal(flagged.substitutions[0].kind, 'digest_mismatch');
    assert.equal(flagged.substitutions[0].expected_digest, DIGEST_A);
    assert.equal(flagged.substitutions[0].actual_digest, DIGEST_B);
    assert.ok(flagged.substitutions[0].summary.includes('Substituted artifact'));

    // 3. Same-name artifact missing its digest emits warning.
    const unsigned: ArtifactProvenance = {
      ...jenkinsProv,
      digest: undefined,
      digest_verified: false,
      repo_or_job: 'deploy/canary-api',
      run_id: '20',
      run_number: 20,
    };
    const missing = traceArtifactProvenance(jenkinsProv, [ghaProv, unsigned]);
    assert.equal(missing.integrity_status, 'unverified_digest');
    assert.equal(missing.substitutions.length, 1);
    assert.equal(missing.substitutions[0].kind, 'missing_digest');
    assert.equal(missing.substitutions[0].severity, 'warning');
  });

  it('does not flag unrelated repos with same artifact name app.zip at different revisions', () => {
    const repoA: ArtifactProvenance = {
      artifact_name: 'app.zip',
      digest: DIGEST_A,
      digest_verified: true,
      provider: 'github_actions',
      pipeline_id: 'gha-1',
      repo_or_job: 'acme/payments',
      workflow_or_pipeline: 'CI',
      run_id: '101',
      run_number: 1,
      source_commit_sha: '1111111111111111111111111111111111111111',
      source_repo_url: 'https://github.com/acme/payments',
      build_inputs: [],
      stage_role: 'build',
    };
    const repoB: ArtifactProvenance = {
      artifact_name: 'app.zip',
      digest: DIGEST_B,
      digest_verified: true,
      provider: 'github_actions',
      pipeline_id: 'gha-1',
      repo_or_job: 'other/docs',
      workflow_or_pipeline: 'CI',
      run_id: '202',
      run_number: 2,
      source_commit_sha: '2222222222222222222222222222222222222222',
      source_repo_url: 'https://github.com/other/docs',
      build_inputs: [],
      stage_role: 'build',
    };
    const chain = traceArtifactProvenance(repoB, [repoA]);
    assert.equal(chain.integrity_status, 'single_origin');
    assert.equal(chain.substitutions.length, 0);
  });

  it('normalizes valid digests and rejects malformed ones', () => {
    assert.equal(
      normalizeArtifactDigest('AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'),
      'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
    );
    assert.equal(normalizeArtifactDigest('not-a-digest'), undefined);
    assert.equal(normalizeArtifactDigest('sha256:1234'), undefined);
  });

  it('OT-25.03: preserves distinct artifact IDs, digests, and verified attempts for two same-name uploads across retries', () => {
    const run: GhaRun = {
      id: 777,
      repo: 'acme/shop',
      workflow_id: 4,
      name: 'Build',
      display_title: 'Build retry',
      run_number: 77,
      run_attempt: 2,
      attempts: 2,
      event: 'push',
      status: 'completed',
      conclusion: 'success',
      head_branch: 'main',
      head_sha: 'cafe0123456789abcdef0123456789abcdef0123',
      created_at: '2026-04-01T10:00:00Z',
      run_started_at: '2026-04-01T10:10:00Z',
      updated_at: '2026-04-01T10:15:00Z',
      html_url: 'https://github.com/acme/shop/actions/runs/777',
      path: '.github/workflows/build.yml',
      pull_requests: [],
    };
    const jobs: GhaJob[] = [
      {
        id: 202,
        name: 'build',
        status: 'completed',
        conclusion: 'success',
        started_at: '2026-04-01T10:10:05Z',
        completed_at: '2026-04-01T10:14:00Z',
        labels: ['ubuntu-24.04'],
        html_url: 'https://github.com/acme/shop/actions/runs/777/job/202',
        run_attempt: 2,
        steps: [],
        log: 'available',
      },
    ];
    const arts: GhaArtifact[] = [
      {
        id: 9001,
        name: 'app.zip',
        size_in_bytes: 1000,
        expired: false,
        created_at: '2026-04-01T10:04:00Z',
        digest: DIGEST_A,
      },
      {
        id: 9002,
        name: 'app.zip',
        size_in_bytes: 1024,
        expired: false,
        created_at: '2026-04-01T10:13:00Z',
        digest: DIGEST_B,
      },
    ];
    const serverProv: ArtifactProvenance[] = [
      {
        artifact_id: '9001',
        artifact_name: 'app.zip',
        digest: DIGEST_A,
        digest_verified: true,
        provider: 'github_actions',
        pipeline_id: 'gha-1',
        repo_or_job: 'acme/shop',
        workflow_or_pipeline: 'Build',
        run_id: '777',
        run_number: 77,
        run_attempt: undefined,
        source_commit_sha: run.head_sha,
        source_repo_url: 'https://github.com/acme/shop',
        build_inputs: [],
        stage_role: 'build',
      },
      {
        artifact_id: '9002',
        artifact_name: 'app.zip',
        digest: DIGEST_B,
        digest_verified: true,
        provider: 'github_actions',
        pipeline_id: 'gha-1',
        repo_or_job: 'acme/shop',
        workflow_or_pipeline: 'Build',
        run_id: '777',
        run_number: 77,
        run_attempt: 2,
        source_commit_sha: run.head_sha,
        source_repo_url: 'https://github.com/acme/shop',
        build_inputs: [],
        stage_role: 'build',
      },
    ];

    const map = resolveGhaArtifactProvenanceMap('gha-1', run, jobs, arts, serverProv);
    const p1 = map.get(9001)!;
    const p2 = map.get(9002)!;
    assert.equal(p1.artifact_id, '9001');
    assert.equal(p1.digest, DIGEST_A);
    assert.equal(p1.run_attempt, undefined);
    assert.equal(p2.artifact_id, '9002');
    assert.equal(p2.digest, DIGEST_B);
    assert.equal(p2.run_attempt, 2);

    // Tracing flags the same-name digest substitution across the two uploads instead of collapsing them.
    const chain = traceArtifactProvenance(p2, [p1]);
    assert.equal(chain.integrity_status, 'substituted');
    assert.equal(chain.substitutions.length, 1);
    assert.equal(chain.substitutions[0].kind, 'digest_mismatch');
  });
});
