import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { FlowRunSnapshot, ThreadFlowFinding, ThreadFlowTask } from '../src/lib/api/types.ts';
import {
  analyzeStartupVariance,
  buildCheckFormRequest,
  buildSanitizedCompactReport,
  compareSpeedupAndResources,
  computeCriticalPath,
  computePassMarginalYield,
  computeTimeBreakdown,
  computeVerificationRetryCosts,
  estimateDiskProvision,
  explainUnusedCapacity,
  groupDuplicateLeadsByCause,
  hasUnredactedHomePath,
  measureChangedBranchCoverage,
  partitionFindingsByEvidence,
  planScopedReplanClient,
  planStaggeredRetries,
  previewDirectionChangeClient,
  quantifyReplayExclusions,
  scrubLocalUsernames,
  suggestTaskSplits,
  validateContestCounterexample,
  validateDeferReason,
  type TaskWithDeps,
} from '../src/modules/threads/flows/flowInsights.ts';

const REV = 'rev-base-101';
const NOW = '2026-12-20T18:00:00Z';

function makeTwoWorkerInterruptedSnapshot(): FlowRunSnapshot {
  const tasks: TaskWithDeps[] = [
    {
      id: 't-schema',
      run_id: 'run-p5',
      seq: 1,
      title: 'Edit schema',
      description: 'Update schema.sql',
      owned_files: ['schema.sql'],
      status: 'pending',
      assigned_provider: 'codex',
      assigned_model: 'gpt-5',
      assigned_session_id: 'sess-w1',
      worktree_path: null,
      required_skills: [],
      skill_checks: [],
      review_notes: null,
      fix_attempts: 0,
      tokens_used: 1200,
      created_at: NOW,
      updated_at: NOW,
      context: '',
      bet: null,
      group: '',
      depends_on: [],
    },
    {
      id: 't-consumer',
      run_id: 'run-p5',
      seq: 2,
      title: 'Update consumer',
      description: 'Update consumer.rs after schema lands',
      owned_files: ['consumer.rs'],
      status: 'pending',
      assigned_provider: 'codex',
      assigned_model: 'gpt-5',
      assigned_session_id: 'sess-w1',
      worktree_path: null,
      required_skills: [],
      skill_checks: [],
      review_notes: null,
      fix_attempts: 1,
      tokens_used: 1800,
      created_at: NOW,
      updated_at: NOW,
      context: '',
      bet: null,
      group: '',
      depends_on: ['t-schema'],
    },
    {
      id: 't-docs',
      run_id: 'run-p5',
      seq: 3,
      title: 'Update docs',
      description: 'Independent docs update',
      owned_files: ['docs.md'],
      status: 'pending',
      assigned_provider: 'claude',
      assigned_model: 'sonnet',
      assigned_session_id: 'sess-w2',
      worktree_path: null,
      required_skills: [],
      skill_checks: [],
      review_notes: null,
      fix_attempts: 0,
      tokens_used: 900,
      created_at: NOW,
      updated_at: NOW,
      context: '',
      bet: null,
      group: '',
      depends_on: [],
    },
  ];
  return {
    run: {
      id: 'run-p5',
      workspace_id: 'ws-1',
      root_session_id: 'root-1',
      preset_id: 'feature-implementation',
      preset_name: 'Feature',
      title: 'Two-worker interrupted flow for alice_local',
      prompt: 'Update schema, consumer, and docs',
      cwd: '/Users/alice_local/code/app',
      status: 'paused',
      current_step_id: 'step-impl',
      current_iteration: 1,
      config: {
        steps: [],
        roles: {
          planner: { provider: null, model: null, effort: null },
          plan_reviewer: { provider: null, model: null, effort: null },
          implementer: { provider: null, model: null, effort: null },
          task_reviewer: { provider: null, model: null, effort: null },
          lens_reviewer: { provider: null, model: null, effort: null },
          skeptic: { provider: null, model: null, effort: null },
          fixer: { provider: null, model: null, effort: null },
          summarizer: { provider: null, model: null, effort: null },
          verifier: { provider: null, model: null, effort: null },
        },
        extra_planners: [],
        review_lenses: ['correctness', 'security'],
        max_parallel_agents: 4,
        max_worktrees: 2,
        session_mode: 'new',
        review_fix_iterations: 2,
        delegate_questions_to_ai: false,
        require_build_gate_before_review: true,
        delta_only_rereviews: true,
        shared_context_digest: true,
        enforce_skill_evals: true,
        use_heavy_lock: true,
        default_step_budget_secs: 0,
        max_total_tokens: null,
        min_free_disk_gb: 20,
        max_ram_percent: 90,
        read_only: false,
        capture_before_after: false,
        skills: [],
        instructions: '',
        verify_fix_rounds: 3,
        pause_after_planning: false,
        explore_on_miss: false,
        keep_only_measured_wins: false,
        min_gain_pct: 0,
        explore_rounds: 0,
        checks: [],
      },
      external_links: [],
      skills: [],
      instructions: '',
      context_digest: null,
      metrics: {
        tokens_in: 4000,
        tokens_out: 1500,
        tokens_cached: 1000,
        tokens_saved_estimate: 500,
        budget_utilization_pct: 0,
        active_secs: 180,
        lock_wait_secs: 60,
        heavy_lock_holder: null,
        heavy_lock_queue_depth: 0,
        resources: null,
      },
      summary_markdown: 'Ran by alice_local in /Users/alice_local/code/app (bob@corp.internal).',
      comparison: null,
      error_message: null,
      created_by: 'alice_local',
      created_at: '2026-12-20T17:55:00Z',
      updated_at: NOW,
      finished_at: null,
      goal: 'Ship schema and docs cleanly',
      pull_requests: [],
    },
    steps: [
      {
        id: 'step-plan',
        run_id: 'run-p5',
        step_key: 'tasks',
        title: 'Tasks',
        step_order: 0,
        status: 'completed',
        delegated_to_ai: false,
        iteration: 1,
        budget_secs: 0,
        active_secs: 30,
        lock_wait_secs: 0,
        output_summary: null,
        started_at: '2026-12-20T17:55:00Z',
        finished_at: '2026-12-20T17:55:30Z',
      },
      {
        id: 'step-impl',
        run_id: 'run-p5',
        step_key: 'implement',
        title: 'Implement',
        step_order: 1,
        status: 'running',
        delegated_to_ai: false,
        iteration: 1,
        budget_secs: 0,
        active_secs: 150,
        lock_wait_secs: 60,
        output_summary: null,
        started_at: '2026-12-20T17:55:30Z',
        finished_at: null,
      },
    ],
    tasks: tasks as ThreadFlowTask[],
    questions: [],
    findings: [],
    agents: [
      {
        id: 'ag-verif',
        run_id: 'run-p5',
        role: 'skeptic',
        label: 'verifier',
        provider: 'codex',
        model: 'gpt-5',
        session_id: 'sess-v1',
        task_id: null,
        lens: null,
        worktree_path: null,
        status: 'done',
        activity: '',
        budget_secs: 0,
        active_secs: 40,
        lock_wait_secs: 10,
        tokens_in: 4000,
        tokens_out: 1000,
        tokens_cached: 0,
        last_heartbeat_at: NOW,
        started_at: NOW,
        finished_at: NOW,
      },
    ],
    checks: [
      {
        id: 'chk-contract',
        run_id: 'run-p5',
        seq: 1,
        title: 'Schema contract test',
        detail: '',
        kind: 'command',
        priority: 'high',
        command: 'cargo test contract',
        how: '',
        expect: 'exit 0',
        metric: null,
        requests: [],
        method: 'test',
        source: 'plan',
        task_ids: ['t-consumer'],
        status: 'failed',
        attempts: 4,
        rounds_allowed: 3,
        preexisting: false,
        evidence: [
          { round: 1, kind: 'command', passed: false, summary: 'exit 1', command: 'cargo test contract', exit_code: 1, output_tail: 'mismatch', value: null, files: [], session_id: null, at: NOW },
        ],
        triage: null,
        decision: null,
        created_at: NOW,
        updated_at: NOW,
      },
      {
        id: 'chk-perf',
        run_id: 'run-p5',
        seq: 2,
        title: 'Query p95 latency',
        detail: '',
        kind: 'metric',
        priority: 'high',
        command: 'bench p95',
        how: '',
        expect: '<= 50ms',
        metric: { name: 'p95', baseline: 100, target: 50, unit: 'ms', direction: 'lower', best: 45 },
        requests: [],
        method: 'runtime',
        source: 'plan',
        task_ids: ['t-schema'],
        status: 'passed',
        attempts: 1,
        rounds_allowed: 3,
        preexisting: false,
        evidence: [],
        triage: null,
        decision: null,
        created_at: NOW,
        updated_at: NOW,
      },
    ],
  };
}

function makeFinding(overrides: Partial<ThreadFlowFinding>): ThreadFlowFinding {
  return {
    id: 'f-1',
    run_id: 'run-p5',
    round: 1,
    lens: 'correctness',
    severity: 'major',
    title: 'Sample finding',
    file_path: 'src/app.rs',
    line_start: 10,
    symbol: 'handle',
    claim: 'Claim',
    evidence: 'src/app.rs:10',
    fingerprint: 'fp-1',
    duplicate_of: null,
    status: 'unverified',
    verifier_note: null,
    assigned_task_id: null,
    reviewer_session_id: null,
    fixer_session_id: null,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
  };
}

test('OT-06.04: longest dependency chain highlights bottleneck, eligible tasks, and checkpoint revision', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const cp = computeCriticalPath(snap.tasks as TaskWithDeps[], REV);
  assert.equal(cp.chain_length, 2);
  assert.deepEqual(cp.chain.map((n) => n.task_id), ['t-schema', 't-consumer']);
  assert.equal(cp.bottleneck_task_id, 't-schema');
  assert.deepEqual(cp.eligible_task_ids, ['t-schema', 't-docs']);
  assert.deepEqual(cp.blocked_task_ids, ['t-consumer']);
  assert.equal(cp.checkpoint_revision, REV);
});

test('OT-06.05: peak disk usage estimate warns and recommends capping worktrees before provisioning', () => {
  const ok = estimateDiskProvision(100 * 1024 * 1024, 2, 60, 20);
  assert.equal(ok.within_budget, true);
  assert.equal(ok.recommended_max_worktrees, 2);
  assert.equal(ok.warning, null);

  const tight = estimateDiskProvision(2 * 1024 * 1024 * 1024, 4, 22, 20);
  assert.equal(tight.within_budget, false);
  assert.ok(tight.warning && tight.warning.includes('exceeds safe headroom'));
  assert.ok(tight.recommended_max_worktrees < 4);
});

test('OT-06.06: unused capacity explains paused state, worktree cap, heavy lock, and dependency barrier', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const report = explainUnusedCapacity(
    snap,
    { holder: null, queue_depth: 1, waiting: [{ run_id: 'run-p5', agent_id: 'a1', command_label: 'cargo test', enqueued_at: NOW }] },
    null,
    2,
  );
  assert.equal(report.ready_queued_tasks, 2);
  assert.equal(report.blocked_by_dependencies, 1);
  const codes = report.reasons.map((r) => r.code);
  assert.ok(codes.includes('run_paused'));
  assert.ok(codes.includes('worktree_cap'));
  assert.ok(codes.includes('heavy_lock_contention'));
  assert.ok(codes.includes('retry_stagger_backoff'));
  assert.ok(codes.includes('dependency_barrier'));
});

test('OT-06.07: speculative findings are strictly separated from independently reproduced failures', () => {
  const repro = makeFinding({ id: 'f-repro', status: 'verified', verifier_note: 'cargo test exited with status 101' });
  const vague = makeFinding({ id: 'f-vague', status: 'verified', verifier_note: 'Reproduced via cargo test' });
  const zeroExit = makeFinding({ id: 'f-zero', status: 'verified', verifier_note: 'cargo test exited with status 0', meta: { repro_exit_code: 0 } });
  const spec = makeFinding({ id: 'f-spec', status: 'unverified', evidence: 'looks suspicious', verifier_note: null });
  const part = partitionFindingsByEvidence([repro, vague, zeroExit, spec]);
  assert.equal(part.reproduced_count, 1);
  assert.equal(part.speculative_count, 3);
  assert.equal(part.reproduced[0].finding_id, 'f-repro');
  assert.deepEqual(part.speculative.map((f) => f.finding_id), ['f-vague', 'f-zero', 'f-spec']);
});

test('OT-06.09: scoped replan after dependency withdrawal isolates affected dependents and preserves independent tasks', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const plan = planScopedReplanClient(snap.tasks as TaskWithDeps[], 't-schema');
  assert.deepEqual(plan.affected, ['t-consumer']);
  assert.deepEqual(plan.preserved, ['t-docs']);
});

test('OT-06.10: direction change preview lists invalidated completed tasks vs preserved completed tasks', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  snap.tasks[0].status = 'done';
  snap.tasks[2].status = 'done';
  const preview = previewDirectionChangeClient(snap, ['schema.sql'], [], REV);
  assert.deepEqual(preview.invalidated_completed_tasks.map((t) => t.task_id), ['t-schema']);
  assert.deepEqual(preview.invalidated_pending_tasks.map((t) => t.task_id), ['t-consumer']);
  assert.deepEqual(preview.preserved_completed_tasks, ['t-docs']);
  assert.equal(preview.checkpoint_revision, REV);
});

test('OT-06.11: duplicate discovery leads are grouped by underlying cause across lenses', () => {
  const f1 = makeFinding({ id: 'f-sec', lens: 'security', title: 'Missing CSRF', fingerprint: 'fp-csrf' });
  const f2 = makeFinding({ id: 'f-cor', lens: 'correctness', title: 'Missing CSRF', fingerprint: 'fp-csrf', duplicate_of: 'f-sec', status: 'deduped' });
  const clusters = groupDuplicateLeadsByCause([f1, f2]);
  assert.equal(clusters.length, 1);
  assert.equal(clusters[0].canonical_finding_id, 'f-sec');
  assert.deepEqual(clusters[0].duplicate_finding_ids, ['f-cor']);
  assert.deepEqual(clusters[0].lenses, ['correctness', 'security']);
});

test('OT-06.12 & OT-06.20: verdict contestation requires counterexample and deferral requires explicit reason', () => {
  assert.ok(validateContestCounterexample('   ') !== null);
  assert.equal(validateContestCounterexample('page=100000 overflows u32'), null);
  assert.ok(validateDeferReason('  ') !== null);
  assert.equal(validateDeferReason('Deferred to Q1 polish ticket OTTO-412'), null);
});

test('OT-06.13: per-pass marginal yield reports newly confirmed findings and flags diminishing returns', () => {
  const r1 = makeFinding({ id: 'f1', round: 1, status: 'verified', fingerprint: 'fp-a' });
  const r2 = makeFinding({ id: 'f2', round: 2, status: 'refuted', fingerprint: 'fp-b' });
  const rows = computePassMarginalYield([r1, r2]);
  assert.equal(rows.length, 2);
  assert.equal(rows[0].newly_confirmed, 1);
  assert.equal(rows[0].marginal_yield_pct, 100);
  assert.equal(rows[0].diminishing_returns, false);
  assert.equal(rows[1].newly_confirmed, 0);
  assert.equal(rows[1].diminishing_returns, true);
});

test('OT-06.14: startup variance analyzer flags cold-start dominated performance results', () => {
  const noisy = analyzeStartupVariance('query_p95', [420, 40, 41, 39.5, 40.5]);
  assert.equal(noisy.dominated_by_startup_variance, true);
  assert.ok(noisy.startup_ratio > 5);

  const steady = analyzeStartupVariance('query_p95', [41, 40.2, 39.8, 40.5, 40.1]);
  assert.equal(steady.dominated_by_startup_variance, false);
});

test('OT-06.15: replay exclusion impact quantifies speedup delta and target verdict flip', () => {
  const impact = quantifyReplayExclusions(
    [100, 100, 100, 100],
    [95, 90, 48, 47],
    [
      { index: 0, reason: 'cold warmup' },
      { index: 1, reason: 'GC pause' },
    ],
    1.8,
  );
  assert.equal(impact.total_samples, 4);
  assert.equal(impact.excluded_count, 2);
  assert.ok(impact.speedup_included_only > impact.speedup_all_samples);
  assert.equal(impact.changes_verdict, true);
});

test('OT-06.16: speedup vs resource comparison pairs target attainment with RAM/CPU regression warnings', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const cmp = compareSpeedupAndResources(
    snap,
    { ram_used_pct: 40, cpu_load_pct: 30, free_disk_gb: 80, tokens_total: 0 },
    { ram_used_pct: 68, cpu_load_pct: 45, free_disk_gb: 79.5, tokens_total: 5500 },
  );
  assert.ok(cmp !== null);
  assert.equal(cmp.target_met, true);
  assert.equal(cmp.ram_delta_pct, 28);
  assert.ok(cmp.resource_regression_warning?.includes('RAM'));
});

test('OT-06.18: changed-branch coverage identifies exercised vs unexercised branches in diff', () => {
  const diff = [
    'diff --git a/src/guard.rs b/src/guard.rs',
    '--- a/src/guard.rs',
    '+++ b/src/guard.rs',
    '@@ -10,2 +10,6 @@',
    ' pub fn check(x: i32) -> bool {',
    '+    if x > 0 {',
    '+        return true;',
    '+    } else if x < -10 {',
    '+        return false;',
    '+    }',
    '     false',
  ].join('\n');
  const cov = measureChangedBranchCoverage(diff, { 'src/guard.rs': [11] });
  assert.equal(cov.total_changed_branches, 2);
  assert.equal(cov.exercised_branches, 1);
  assert.equal(cov.unexercised_branches, 1);
  assert.equal(cov.coverage_pct, 50);
});

test('OT-06.21: flow time report separates active agent time from queue wait time', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const tb = computeTimeBreakdown(snap);
  assert.equal(tb.active_agent_secs, 180);
  assert.equal(tb.queue_wait_secs, 60);
  assert.equal(tb.active_pct, 75);
  assert.equal(tb.queue_pct, 25);
});

test('OT-06.22: verification retry costs rank criteria by retry attempts and estimated token share', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const costs = computeVerificationRetryCosts(snap);
  assert.equal(costs[0].check_id, 'chk-contract');
  assert.equal(costs[0].retry_attempts, 3);
  assert.equal(costs[0].share_of_retry_cost_pct, 100);
  assert.equal(costs[1].retry_attempts, 0);
});

test('OT-06.23: repeated file blockers produce actionable task split suggestions', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const splits = suggestTaskSplits(snap.tasks, [
    { file: 'shared/types.rs', task_id: 't-schema', task_title: 'Edit schema', reason: 'checkout conflict', at: NOW },
    { file: 'shared/types.rs', task_id: 't-consumer', task_title: 'Update consumer', reason: 'semantic overlap', at: NOW },
  ]);
  assert.equal(splits.length, 1);
  assert.equal(splits[0].hotspot_file, 'shared/types.rs');
  assert.equal(splits[0].block_count, 2);
  assert.ok(splits[0].suggested_splits.length >= 2);
});

test('OT-06.25: compact read-only report removes local usernames, home paths, and emails', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const report = buildSanitizedCompactReport(snap, REV);
  assert.ok(!report.markdown.includes('alice_local'));
  assert.ok(!report.markdown.includes('bob@corp.internal'));
  assert.ok(report.markdown.includes('/Users/<user>/'));
  assert.ok(report.markdown.includes('<user>@corp.internal'));
  assert.ok(report.redacted_usernames_count >= 3);
  assert.equal(report.revision, REV);

  const multi = scrubLocalUsernames('/Users/<user>/a and /Users/carol/b and C:\\Users\\dave\\c');
  assert.ok(!multi.text.includes('carol'));
  assert.ok(!multi.text.includes('dave'));
});

test('OT-06.32: eligible worker retries are staggered by >= minGapMs without waking blocked dependents', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const cp = computeCriticalPath(snap.tasks as TaskWithDeps[], REV);
  assert.deepEqual(cp.eligible_task_ids, ['t-schema', 't-docs']);

  const sched = planStaggeredRetries(cp.eligible_task_ids, 1, 5000, 1500, 1_700_000_000_000);
  assert.equal(sched.slots.length, 2);
  const gap = sched.slots[1].total_delay_ms - sched.slots[0].total_delay_ms;
  assert.ok(gap >= 1500, `expected >= 1500ms gap, got ${gap}`);
  assert.notEqual(sched.slots[0].scheduled_at, sched.slots[1].scheduled_at);
});

test('OT-06.08, OT-06.17, OT-06.19, OT-06.24, OT-06.31: flow insights contracts keep interrupted dependency eligibility and revision intact', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const cp = computeCriticalPath(snap.tasks as TaskWithDeps[], REV);
  assert.equal(cp.checkpoint_revision, REV);
  assert.deepEqual(cp.eligible_task_ids, ['t-schema', 't-docs']);
  assert.deepEqual(cp.blocked_task_ids, ['t-consumer']);
  const reproCandidate = (snap.checks ?? []).find((c) => c.status === 'failed');
  assert.equal(reproCandidate?.id, 'chk-contract');
  assert.equal(reproCandidate?.evidence[0]?.exit_code, 1);
});

test('OT-06.06 R2: non-Git folder forces effective concurrency 1 and explains serialization', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  snap.run.status = 'running';
  snap.run.config.max_parallel_agents = 2;
  snap.run.config.max_worktrees = 2;
  const report = explainUnusedCapacity(snap, null, null, 0, false);
  assert.equal(report.effective_concurrency, 1);
  assert.ok(report.reasons.some((r) => r.code === 'no_git_worktrees'));
});

test('OT-06.07 R2: verified finding with code inspection only or "could not reproduce" stays speculative', () => {
  const findings: ThreadFlowFinding[] = [
    {
      id: 'f-inspected',
      run_id: 'run-p5',
      round: 1,
      lens: 'correctness',
      severity: 'major',
      title: 'Possible race on inspection',
      file_path: 'src/lib.rs',
      line_start: 12,
      symbol: null,
      claim: 'May race',
      evidence: 'src/lib.rs:12',
      fingerprint: 'fp-insp',
      duplicate_of: null,
      status: 'verified',
      verifier_note: 'looks plausible, could not reproduce',
      assigned_task_id: null,
      reviewer_session_id: null,
      fixer_session_id: null,
      created_at: NOW,
      updated_at: NOW,
    },
    {
      id: 'f-repro',
      run_id: 'run-p5',
      round: 1,
      lens: 'correctness',
      severity: 'major',
      title: 'Reproduced panic',
      file_path: 'src/lib.rs',
      line_start: 40,
      symbol: null,
      claim: 'Panics on empty input',
      evidence: 'cargo test exited with exit 101: assertion failed',
      fingerprint: 'fp-repro',
      duplicate_of: null,
      status: 'verified',
      verifier_note: 'Independently reproduced with cargo test',
      assigned_task_id: null,
      reviewer_session_id: null,
      fixer_session_id: null,
      created_at: NOW,
      updated_at: NOW,
    },
  ];
  const part = partitionFindingsByEvidence(findings);
  assert.equal(part.reproduced_count, 1);
  assert.equal(part.reproduced[0].finding_id, 'f-repro');
  assert.equal(part.speculative_count, 1);
  assert.equal(part.speculative[0].finding_id, 'f-inspected');
});

test('OT-06.08 R2: checklist form request includes question_id on create and update', () => {
  const created = buildCheckFormRequest(null, {
    title: 'Reject empty tokens',
    detail: 'Added from clarification',
    kind: 'command',
    priority: 'high',
    command: 'cargo test auth',
    how: '',
    expect: 'exit 0',
    metricName: '',
    target: '',
    unit: '',
    direction: 'lower',
    questionId: 'q-clarify-1',
  });
  assert.equal(created.question_id, 'q-clarify-1');

  const snap = makeTwoWorkerInterruptedSnapshot();
  const existing = (snap.checks ?? [])[0];
  const updated = buildCheckFormRequest(existing, {
    title: 'Updated title from clarification',
    detail: existing.detail,
    kind: existing.kind,
    priority: existing.priority,
    command: existing.command ?? '',
    how: existing.how,
    expect: existing.expect,
    metricName: '',
    target: '',
    unit: '',
    direction: 'lower',
    questionId: 'q-clarify-2',
  });
  assert.equal(updated.question_id, 'q-clarify-2');
  assert.equal(updated.title, 'Updated title from clarification');
});

test('OT-06.13 R2: zero-finding second review pass is retained and flags diminishing returns', () => {
  const findings: ThreadFlowFinding[] = [
    {
      id: 'f-1',
      run_id: 'run-p5',
      round: 1,
      lens: 'security',
      severity: 'major',
      title: 'Missing auth check',
      file_path: 'src/auth.rs',
      line_start: 10,
      symbol: null,
      claim: 'Missing auth',
      evidence: 'exit 1',
      fingerprint: 'fp-1',
      duplicate_of: null,
      status: 'verified',
      verifier_note: 'reproduced',
      assigned_task_id: null,
      reviewer_session_id: null,
      fixer_session_id: null,
      created_at: NOW,
      updated_at: NOW,
    },
  ];
  const yieldRows = computePassMarginalYield(findings, 2);
  assert.equal(yieldRows.length, 2);
  assert.equal(yieldRows[0].newly_confirmed, 1);
  assert.equal(yieldRows[1].round, 2);
  assert.equal(yieldRows[1].raw_findings, 0);
  assert.equal(yieldRows[1].newly_confirmed, 0);
  assert.equal(yieldRows[1].diminishing_returns, true);
});

test('OT-06.21, OT-06.22, OT-06.23 R2: scheduler queue wait, non-double-counted shared fix tokens, and unique failed blockers', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  const timing = computeTimeBreakdown(snap, 30_000);
  assert.equal(timing.scheduler_queue_secs, 30);
  assert.equal(timing.queue_wait_secs, (timing.lock_wait_secs ?? 0) + 30);

  // Two retried criteria sharing one fix task with 3000 tokens must not double-count to 6000.
  snap.agents = [];
  snap.tasks = [
    {
      ...snap.tasks[0],
      id: 't-shared',
      fix_attempts: 1,
      tokens_used: 3000,
    },
  ];
  snap.checks = [
    {
      ...(snap.checks ?? [])[0],
      id: 'c-1',
      title: 'Check 1',
      attempts: 2,
      task_ids: ['t-shared'],
    },
    {
      ...(snap.checks ?? [])[0],
      id: 'c-2',
      title: 'Check 2',
      attempts: 2,
      task_ids: ['t-shared'],
    },
  ];
  const costs = computeVerificationRetryCosts(snap);
  const sum = costs.reduce((s, c) => s + c.estimated_retry_tokens, 0);
  assert.equal(sum, 3000);
  assert.ok(costs.every((c) => c.shared_task_tokens === true));

  // Single failed joint check in both file_blocks and semantic_conflicts counts ONCE, and passed conflicts do not count.
  const single = suggestTaskSplits(
    snap.tasks,
    [{ file: 'shared.rs', task_id: 't-shared', task_title: 'Shared', reason: 'conflict', at: NOW }],
    [
      {
        incoming_task_id: 't-shared',
        passed: false,
        at: NOW,
        overlaps: [{ task_a: 't-a', task_b: 't-shared', files_a: ['other.rs'], files_b: ['shared.rs'] }],
      },
      {
        incoming_task_id: 't-shared',
        passed: true,
        at: '2026-12-20T18:05:00Z',
        overlaps: [{ task_a: 't-a', task_b: 't-shared', files_a: ['other.rs'], files_b: ['shared.rs'] }],
      },
    ],
  );
  assert.equal(single.length, 0);
});

test('OT-06.25 R2: client fallback derives local username from cwd even when created_by is a UUID', () => {
  const snap = makeTwoWorkerInterruptedSnapshot();
  snap.run.created_by = '9f8e7d6c-5b4a-4c3d-8e2f-1a2b3c4d5e6f';
  snap.run.cwd = '/Users/alice/project';
  snap.run.summary_markdown = 'Ran by alice in /Users/alice/project';
  const report = buildSanitizedCompactReport(snap, REV);
  assert.ok(!report.markdown.includes('alice'), report.markdown);
  assert.ok(report.markdown.includes('/Users/<user>/project'), report.markdown);
  assert.equal(hasUnredactedHomePath(report.markdown), false);
});

test('OT-06.07 fallback requires observed failure even for verified findings', () => {
  const counts = (note: string, meta: Record<string, unknown> = {}, evidence = '') => {
    const finding = makeFinding({ status: 'verified', verifier_note: note, evidence, meta });
    return partitionFindingsByEvidence([finding]).reproduced_count;
  };
  for (const note of [
    'Reproduced via cargo test', 'exit 0', 'exit_code=0', 'cargo test exited with status 0',
    'To reproduce: cargo test (exit 1)', 'suggested repro: HTTP 500', 'unexecuted: assertion failed',
    'all tests passed, 0 failed', 'would fail with HTTP 401', 'exit_code: invalid',
  ]) assert.equal(counts(note), 0, note);
  for (const note of [
    'exit 1', 'exit_code:-9', 'exited with 137', 'exited with code 1',
    'cargo test exited with status 101', 'HTTP 503', 'test result: FAILED', 'panicked at src/main.rs',
  ]) assert.equal(counts(note), 1, note);
  for (const code of [0, undefined, '1', 1.5, NaN]) {
    assert.equal(counts('', { repro_command: 'cargo test', repro_exit_code: code }), 0);
  }
  assert.equal(counts('', { repro_exit_code: 101 }), 1);
  assert.equal(counts('', { request_ids: ['req1'] }), 1);
  assert.equal(counts('HTTP 500', { reproduced: false }), 0);
  assert.equal(counts('couldn’t reproduce', { reproduced: true }, 'exit 1'), 0);
  assert.equal(counts('', {}, 'assertion failed'), 1);
});
