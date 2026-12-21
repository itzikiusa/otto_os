// Pass 5 verification suite for Area 13: Run, Debug & Notebooks (OT-17.04 .. OT-17.26).
// Every task is verified with two project configurations (one available toolchain, one
// unavailable toolchain) confirming configuration identity and prior-session preservation.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import {
  buildFailingScratchInputForRun,
  buildPerTestRerunCommands,
  captureFailingScratchFixture,
  collectCompoundChildOutcomes,
  collectCompoundStepOutcomesForParent,
  collectPortOccupantsFromSessions,
  compareBenchmarkDistributions,
  compareRunConfigs,
  detectStalePortBeforeLaunch,
  explainRemoteLocalRunnerIncompatibility,
  isExplicitDebugAttachIntent,
  MASKED_SECRET_DISPLAY,
  parseBenchmarkSamplesFromOutput,
  planChangedTestRestart,
  resolveInheritedEnvOverrides,
  resolveToolchainIdentityAtLaunch,
  RunConfigSessionGuard,
  selectRunsToStopForCompound,
  snapshotRunConfigAtLaunch,
  summarizeCompoundStop,
  type DetectedSdkLike,
  type RunConfigLike,
} from '../src/modules/ide/ideRunDebugEnv.ts';
import {
  annotateDbWatchVisibility,
  compareStopVariables,
  DbWatchSnapshotVisibilityTracker,
  deriveDbWatchTxContext,
  evaluateWatchPauseFreshness,
  explainSkippedBreakpoints,
  extractThreadLockReports,
  groupExceptionsByProjectFrame,
  highlightBlockedLockOwners,
  linkLogLineToStop,
  planWatchEvaluationForStep,
  retainSelectedWatchesForRestart,
  UnityDomainReloadTracker,
  type WatchExpressionItem,
} from '../src/modules/ide/ideRunDebugSession.ts';
import {
  DEFAULT_OVERSIZED_CELL_BYTES,
  findInvalidatedNotebookCells,
  NotebookReproGuard,
  previewEmbeddedOutputSize,
  stripSelectedNotebookOutputs,
  summarizeKernelOwnershipAndPressure,
} from '../src/modules/ide/ideRunDebugNotebooks.ts';
import { groupBreakpoints } from '../src/modules/ide/debug/ideBreakpointList.ts';
import { VarChangeTracker } from '../src/modules/ide/debug/ideVarTree.ts';
import { UnityReloadSessionBridge } from '../src/modules/ide/debug/ideUnityReloadBridge.ts';
import { openReadOnlyRevisionTab } from '../src/modules/ide/debug/ideSourceRevisionView.ts';
import { splitArgs } from '../src/lib/shellArgs.ts';
import {
  getWatchMeta,
  markWatchDeferred,
  resetWatchMetaForTests,
  setWatchRetain,
  stampWatchEvaluation,
  clearWatchPauseMetadata,
  toWatchExpressionItems,
} from '../src/modules/ide/debug/ideWatchMeta.ts';
import { loadSource } from './sourceHarness.ts';

const AVAILABLE_SDKS: DetectedSdkLike[] = [
  { ecosystem: 'go', name: 'Go 1.24.1', version: '1.24.1', path: '/usr/local/go', valid: true },
  { ecosystem: 'python', name: 'Python 3.12', version: '3.12.4', path: '/opt/venv/bin/python', valid: true },
  { ecosystem: 'node', name: 'Node 22', version: '22.11.0', path: '/opt/node22', valid: true },
];

const CONFIG_AVAILABLE: RunConfigLike = {
  id: 'cfg-api-go',
  name: 'API Service (Go 1.24)',
  runner: 'go_test',
  args: ['-v', '-race'],
  cwd: 'services/api',
  toolchain_id: 'go:1.24.1',
  inherit_shell_env: true,
  env_overrides: {
    LOG_LEVEL: 'debug',
    API_SECRET: 'live-secret-should-never-display',
  },
};

const CONFIG_UNAVAILABLE_TOOLCHAIN: RunConfigLike = {
  id: 'cfg-rust-missing',
  name: 'Rust Worker (Rust 1.99 missing)',
  runner: 'cargo_test',
  args: ['--nocapture'],
  cwd: 'services/worker',
  toolchain_id: 'rust:1.99.0',
  inherit_shell_env: false,
  env_overrides: {
    LOG_LEVEL: 'warn',
    API_SECRET: 'staging-secret-also-masked',
    WORKER_CONCURRENCY: '8',
  },
};

function verifyTwoConfigSessionPreservation(
  priorPayload: Record<string, unknown>,
): { priorSessionId: string; failedConfigId: string; missingToolchain: string } {
  const guard = new RunConfigSessionGuard();
  const ok = guard.tryLaunch(CONFIG_AVAILABLE, AVAILABLE_SDKS, 'sess-prior-1', priorPayload);
  assert.equal(ok.accepted, true);
  if (ok.accepted) {
    assert.equal(ok.session.configId, 'cfg-api-go');
    assert.equal(ok.session.configName, 'API Service (Go 1.24)');
  }

  const fail = guard.tryLaunch(CONFIG_UNAVAILABLE_TOOLCHAIN, AVAILABLE_SDKS, 'sess-failed-2');
  assert.equal(fail.accepted, false);
  if (fail.accepted) throw new Error('expected launch rejection');
  assert.equal(fail.failedConfigId, 'cfg-rust-missing');
  assert.equal(fail.failedConfigName, 'Rust Worker (Rust 1.99 missing)');
  assert.equal(fail.missingToolchain, 'rust:1.99.0');
  assert.equal(fail.preservedSession?.sessionId, 'sess-prior-1');
  assert.equal(fail.preservedSession?.configId, 'cfg-api-go');
  assert.deepEqual(fail.preservedSession?.payload, priorPayload);
  assert.equal(guard.active?.sessionId, 'sess-prior-1');

  return {
    priorSessionId: fail.preservedSession.sessionId,
    failedConfigId: fail.failedConfigId,
    missingToolchain: fail.missingToolchain,
  };
}

describe('Area 13 Pass 5 — Run, Debug & Notebooks (OT-17.04 .. OT-17.26)', () => {
  it('OT-17.04: shows inherited environment overrides without displaying secret values', () => {
    const preview = resolveInheritedEnvOverrides(
      CONFIG_AVAILABLE,
      [
        { key: 'API_SECRET', value: 'project-secret-raw', secret: true, has_secret: true },
        { key: 'LOG_LEVEL', value: 'info', secret: false },
      ],
      { LOG_LEVEL: 'warn', SHELL_ONLY: 'yes' },
      { DATABASE_URL: 'postgres://user:supersecret@localhost:5432/app' },
    );

    assert.equal(preview.configId, 'cfg-api-go');
    const secretRow = preview.rows.find((r) => r.key === 'API_SECRET');
    assert.ok(secretRow);
    assert.equal(secretRow.isSecret, true);
    assert.equal(secretRow.displayValue, MASKED_SECRET_DISPLAY);
    assert.equal(secretRow.valuePreview, null);
    assert.deepEqual(secretRow.overriddenLayers, ['project_env']);
    assert.equal(secretRow.effectiveLayer, 'run_config');

    const dbRow = preview.rows.find((r) => r.key === 'DATABASE_URL');
    assert.ok(dbRow);
    assert.equal(dbRow.isSecret, true);
    assert.equal(dbRow.displayValue.includes('supersecret'), false);

    const logRow = preview.rows.find((r) => r.key === 'LOG_LEVEL');
    assert.ok(logRow);
    assert.equal(logRow.displayValue, 'debug');
    assert.deepEqual(logRow.overriddenLayers, ['shell', 'project_env']);

    verifyTwoConfigSessionPreservation({ envPreviewKeys: preview.totalKeys });
  });

  it('OT-17.05: compares two run configurations field by field with secrets masked', () => {
    const diff = compareRunConfigs(CONFIG_AVAILABLE, CONFIG_UNAVAILABLE_TOOLCHAIN, new Set(['API_SECRET']));
    assert.equal(diff.identical, false);
    assert.equal(diff.leftId, 'cfg-api-go');
    assert.equal(diff.rightId, 'cfg-rust-missing');
    assert.ok(diff.changedFields.some((f) => f.field === 'toolchain_id' && f.leftValue === 'go:1.24.1' && f.rightValue === 'rust:1.99.0'));
    assert.ok(diff.changedFields.some((f) => f.field === 'runner'));
    assert.ok(diff.changedFields.some((f) => f.field === 'inherit_shell_env'));

    const secEnv = diff.envDiffs.find((e) => e.key === 'API_SECRET');
    assert.ok(secEnv);
    assert.equal(secEnv.kind, 'changed');
    assert.equal(secEnv.leftDisplay, MASKED_SECRET_DISPLAY);
    assert.equal(secEnv.rightDisplay, MASKED_SECRET_DISPLAY);

    const addedEnv = diff.envDiffs.find((e) => e.key === 'WORKER_CONCURRENCY');
    assert.equal(addedEnv?.kind, 'added');
    assert.equal(addedEnv?.rightDisplay, '8');

    verifyTwoConfigSessionPreservation({ diffFieldCount: diff.changedFields.length });
  });

  it('OT-17.06: detects a stale port assignment before a debug launch', () => {
    const diag = detectStalePortBeforeLaunch(
      CONFIG_AVAILABLE.id,
      { attach_port: 9229 },
      [{ port: 9229, pid: 51204, processName: 'dlv', configId: 'cfg-old', fromPriorSession: true }],
    );
    assert.ok(diag);
    assert.equal(diag.configId, 'cfg-api-go');
    assert.equal(diag.status, 'occupied_stale_session');
    assert.equal(diag.blocksLaunch, true);
    assert.equal(diag.suggestedFreePort, 9230);
    assert.ok(diag.remediation.includes('51204'));

    const freeDiag = detectStalePortBeforeLaunch(CONFIG_AVAILABLE.id, { args: ['--inspect=127.0.0.1:9231'] }, [
      { port: 9229, pid: 51204, processName: 'dlv', fromPriorSession: true },
    ]);
    assert.equal(freeDiag?.status, 'available');
    assert.equal(freeDiag?.blocksLaunch, false);

    verifyTwoConfigSessionPreservation({ blockedPort: diag.port });
  });

  it('OT-17.07: offers restart from a changed test with the same parameters', () => {
    const offer = planChangedTestRestart(
      CONFIG_AVAILABLE,
      [
        { name: 'TestCreateOrder', suite: './pkg/orders', status: 'failed', file: 'services/api/orders_test.go', line: 28 },
        { name: 'TestHealth', suite: './pkg/health', status: 'passed', file: 'services/api/health_test.go', line: 10 },
      ],
      ['services/api/orders_test.go'],
    );
    assert.ok(offer);
    assert.equal(offer.configId, 'cfg-api-go');
    assert.deepEqual(offer.matchedTestNames, ['TestCreateOrder']);
    assert.deepEqual(offer.preservedArgs, ['-v', '-race']);
    assert.equal(offer.restartConfig.toolchain_id, 'go:1.24.1');
    assert.equal(offer.restartConfig.test_filter, '^(TestCreateOrder)$');
    assert.deepEqual(offer.restartConfig.env_overrides, CONFIG_AVAILABLE.env_overrides);

    verifyTwoConfigSessionPreservation({ restartFilter: offer.restartConfig.test_filter });
  });

  it('OT-17.08: explains skipped breakpoints using adapter responses', () => {
    const explained = explainSkippedBreakpoints([
      {
        path: 'services/api/worker.go',
        requestedLine: 19,
        verified: false,
        adapterReason: 'pending',
        adapterMessage: 'Module not loaded yet',
        adapterName: 'dlv',
      },
      {
        path: 'services/api/main.go',
        requestedLine: 40,
        boundLine: 42,
        verified: true,
        adapterName: 'dlv',
      },
      {
        path: 'services/api/calc.go',
        requestedLine: 88,
        verified: false,
        adapterMessage: 'function was inlined and optimized out',
        adapterName: 'dlv',
      },
    ]);
    assert.equal(explained[0].category, 'unloaded_module');
    assert.equal(explained[1].category, 'moved_to_nearest_line');
    assert.equal(explained[1].boundLine, 42);
    assert.equal(explained[2].category, 'optimized_out');

    // Also verify integration with groupBreakpoints in ideBreakpointList.ts.
    const groups = groupBreakpoints(
      [{ path: 'services/api/worker.go', line: 19, enabled: true, verified: false, message: 'Module not loaded yet' }],
      () => null,
      'dlv',
    );
    assert.equal(groups[0].rows[0].skipExplanation?.category, 'unloaded_module');

    verifyTwoConfigSessionPreservation({ skippedCount: 2 });
  });

  it('OT-17.09: groups exceptions by their first project-owned frame', () => {
    const groups = groupExceptionsByProjectFrame(
      [
        {
          id: 'ex-1',
          configId: 'cfg-api-go',
          exceptionType: 'NullPointerException',
          message: 'nil order',
          threadId: 1,
          timestampMs: 1000,
          frames: [
            { id: 1, name: 'panic', path: '/usr/local/go/src/runtime/panic.go', line: 770 },
            { id: 2, name: 'processOrder', path: '/repo/services/api/order.go', line: 64 },
          ],
        },
        {
          id: 'ex-2',
          configId: 'cfg-api-go',
          exceptionType: 'NullPointerException',
          message: 'nil order item',
          threadId: 2,
          timestampMs: 2000,
          frames: [
            { id: 3, name: 'panic', path: '/usr/local/go/src/runtime/panic.go', line: 774 },
            { id: 4, name: 'processOrder', path: '/repo/services/api/order.go', line: 64 },
          ],
        },
      ],
      ['/repo'],
    );
    assert.equal(groups.length, 1);
    assert.equal(groups[0].count, 2);
    assert.equal(groups[0].firstProjectFrame?.path, '/repo/services/api/order.go');
    assert.equal(groups[0].firstProjectFrame?.line, 64);

    verifyTwoConfigSessionPreservation({ groupedExceptionKey: groups[0].groupKey });
  });

  it('OT-17.10: retains selected watch expressions across debug restarts', () => {
    const watches: WatchExpressionItem[] = [
      { id: 'w1', expression: 'order.total', selectedToRetain: true, lastValue: '99', evaluatedAtStopSeq: 4 },
      { id: 'w2', expression: 'tempVar', selectedToRetain: false, lastValue: '1', evaluatedAtStopSeq: 4 },
    ];
    const retained = retainSelectedWatchesForRestart(watches, false);
    assert.equal(retained.length, 1);
    assert.equal(retained[0].expression, 'order.total');
    assert.equal(retained[0].evaluatedAtStopSeq, null);
    assert.equal(retained[0].lastValue, null);

    verifyTwoConfigSessionPreservation({ retainedWatches: retained.map((w) => w.expression) });
  });

  it('OT-17.11: compares variable values between consecutive stops', () => {
    const diff = compareStopVariables(
      3,
      {
        'Locals/count': { name: 'count', value: '1', varType: 'int' },
        'Locals/stale': { name: 'stale', value: 'true', varType: 'bool' },
      },
      4,
      {
        'Locals/count': { name: 'count', value: '2', varType: 'int' },
        'Locals/fresh': { name: 'fresh', value: '"ok"', varType: 'string' },
      },
    );
    assert.equal(diff.changed.length, 1);
    assert.equal(diff.changed[0].previousValue, '1');
    assert.equal(diff.changed[0].currentValue, '2');
    assert.deepEqual(diff.added, ['Locals/fresh']);
    assert.deepEqual(diff.removed, ['Locals/stale']);

    // Also verify VarChangeTracker.diffFromPrevious integration.
    const tracker = new VarChangeTracker();
    tracker.observe('stop-3', { 'Locals␟count': '1' });
    tracker.observe('stop-4', { 'Locals␟count': '2' });
    const trackedDiff = tracker.diffFromPrevious();
    assert.equal(trackedDiff.length, 1);
    assert.equal(trackedDiff[0].label, 'Locals/count');

    verifyTwoConfigSessionPreservation({ changedVars: diff.changed.length });
  });

  it('OT-17.12: highlights the thread that owns a blocked lock when reported', () => {
    const highlights = highlightBlockedLockOwners([
      { threadId: 10, threadName: 'writer-1', heldLockIds: ['mu:cache'], lockLabel: 'cache.mu' },
      { threadId: 11, threadName: 'reader-2', waitingOnLockId: 'mu:cache', reportedOwnerThreadId: 10, lockLabel: 'cache.mu' },
      { threadId: 12, threadName: 'reader-3', waitingOnLockId: 'mu:cache', lockLabel: 'cache.mu' },
    ]);
    assert.equal(highlights.length, 1);
    assert.equal(highlights[0].ownerThreadId, 10);
    assert.equal(highlights[0].ownerThreadName, 'writer-1');
    assert.deepEqual(highlights[0].blockedThreadIds, [11, 12]);
    assert.equal(highlights[0].partOfDeadlockCycle, false);

    // Deadlock cycle detection
    const deadlock = highlightBlockedLockOwners([
      { threadId: 1, threadName: 'T1', heldLockIds: ['L1'], waitingOnLockId: 'L2', lockLabel: 'L2' },
      { threadId: 2, threadName: 'T2', heldLockIds: ['L2'], waitingOnLockId: 'L1', lockLabel: 'L1' },
    ]);
    assert.equal(deadlock.every((h) => h.partOfDeadlockCycle), true);

    verifyTwoConfigSessionPreservation({ lockOwner: highlights[0].ownerThreadId });
  });

  it('OT-17.13: links a log line to the matching debugger stop', () => {
    const stops = [
      { stopSeq: 1, outputSeqAtStop: 10, configId: 'cfg-api-go', file: 'services/api/order.go', line: 42 },
      { stopSeq: 2, outputSeqAtStop: 25, configId: 'cfg-api-go', file: 'services/api/order.go', line: 58 },
    ];
    const locLink = linkLogLineToStop({ seq: 21, text: 'charging card order.go:58' }, stops);
    assert.equal(locLink?.stopSeq, 2);
    assert.equal(locLink?.matchBasis, 'file_line_and_sequence');

    const seqLink = linkLogLineToStop({ seq: 8, text: 'booting worker' }, stops);
    assert.equal(seqLink?.stopSeq, 1);
    assert.equal(seqLink?.matchBasis, 'preceding_stop_window');

    verifyTwoConfigSessionPreservation({ linkedStopSeq: locLink?.stopSeq });
  });

  it('OT-17.14: limits expensive watch evaluation during automatic stepping', () => {
    const watches: WatchExpressionItem[] = [
      { id: 'w-cheap', expression: 'order.id', selectedToRetain: true, lastEvalMs: 3 },
      { id: 'w-slow', expression: 'items.len', selectedToRetain: true, lastEvalMs: 240 },
      { id: 'w-call', expression: 'db.fetchAll()', selectedToRetain: true, lastEvalMs: 5 },
    ];
    const autoPlan = planWatchEvaluationForStep(watches, { autoStepping: true, slowThresholdMs: 80 });
    assert.equal(autoPlan[0].action, 'evaluate_now');
    assert.equal(autoPlan[1].action, 'defer_during_auto_step');
    assert.equal(autoPlan[2].action, 'defer_during_auto_step');

    const manualPlan = planWatchEvaluationForStep(watches, { autoStepping: false });
    assert.equal(manualPlan.every((p) => p.action === 'evaluate_now'), true);

    verifyTwoConfigSessionPreservation({ deferredWatches: 2 });
  });

  it('OT-17.15: annotates DB Watch snapshots with transaction visibility', () => {
    const observer = annotateDbWatchVisibility({
      connectionId: 'pg-local',
      sameSessionAsDebuggee: false,
      debuggeeHasOpenTx: true,
      txId: 'tx-901',
      isolationLevel: 'read_committed',
    });
    assert.equal(observer.seesUncommittedWrites, false);
    assert.ok(observer.warning?.includes('tx-901'));

    const sameSession = annotateDbWatchVisibility({
      connectionId: 'pg-local',
      sameSessionAsDebuggee: true,
      debuggeeHasOpenTx: true,
      txId: 'tx-901',
      isolationLevel: 'repeatable_read',
    });
    assert.equal(sameSession.seesUncommittedWrites, true);
    assert.equal(sameSession.warning, null);

    verifyTwoConfigSessionPreservation({ txBadge: observer.badgeLabel });
  });

  it('OT-17.16: shows when a watch value came from a previous pause', () => {
    const freshness = evaluateWatchPauseFreshness(
      [
        { id: 'w1', expression: 'total', selectedToRetain: true, lastValue: '42', evaluatedAtStopSeq: 2, evaluatedAtFrameId: 10 },
        { id: 'w2', expression: 'count', selectedToRetain: true, lastValue: '7', evaluatedAtStopSeq: 5, evaluatedAtFrameId: 10 },
      ],
      5,
      10,
    );
    assert.equal(freshness[0].isFromPreviousPause, true);
    assert.equal(freshness[0].pausesAgo, 3);
    assert.equal(freshness[0].badgeLabel, 'From pause #2 (3 stops ago)');
    assert.equal(freshness[1].isFromPreviousPause, false);
    assert.equal(freshness[1].badgeLabel, null);

    verifyTwoConfigSessionPreservation({ staleWatchBadge: freshness[0].badgeLabel });
  });

  it('OT-17.17: provides per-test rerun commands from structured output', () => {
    const cmds = buildPerTestRerunCommands(CONFIG_AVAILABLE, [
      { name: 'TestCharge/declined', suite: './pkg/billing', status: 'failed', file: 'pkg/billing/charge_test.go', line: 51 },
    ]);
    assert.equal(cmds.length, 1);
    assert.equal(cmds[0].configId, 'cfg-api-go');
    assert.ok(cmds[0].commandLine.includes('go test ./pkg/billing -run'));
    assert.ok(cmds[0].commandLine.includes('TestCharge'));

    const pyCmds = buildPerTestRerunCommands(
      { id: 'cfg-py', name: 'Pytest', runner: 'pytest' },
      [{ name: 'test_refund', suite: 'TestBilling', status: 'failed', file: 'tests/test_billing.py' }],
    );
    assert.equal(pyCmds[0].commandLine, 'pytest tests/test_billing.py::TestBilling::test_refund');

    verifyTwoConfigSessionPreservation({ rerunCommand: cmds[0].commandLine });
  });

  it('OT-17.18: reports terminated children after stopping a compound run', () => {
    const report = summarizeCompoundStop('cfg-stack', 'Full Stack', [
      { configId: 'cfg-api-go', configName: 'API', pid: 4001, status: 'terminated_gracefully', exitCode: 0, elapsedMs: 32 },
      { configId: 'cfg-web', configName: 'Web', pid: 4002, status: 'force_killed', exitCode: -9, elapsedMs: 3001 },
    ]);
    assert.equal(report.allStopped, true);
    assert.equal(report.totalChildren, 2);
    assert.equal(report.terminatedGracefully, 1);
    assert.equal(report.forceKilled, 1);
    assert.ok(report.summary.includes('Full Stack'));

    verifyTwoConfigSessionPreservation({ terminatedChildren: report.totalChildren });
  });

  it('OT-17.19: compares benchmark distributions across toolchain versions', () => {
    const diffs = compareBenchmarkDistributions(
      [{ benchmarkName: 'BenchMarshal', configId: 'cfg-go-123', toolchainVersion: 'go:1.23.0', samplesNs: [1200, 1210, 1190, 1205, 1195] }],
      [{ benchmarkName: 'BenchMarshal', configId: 'cfg-api-go', toolchainVersion: 'go:1.24.1', samplesNs: [920, 935, 910, 925, 930] }],
    );
    assert.equal(diffs.length, 1);
    assert.equal(diffs[0].verdict, 'improved');
    assert.ok(diffs[0].medianDeltaPct < -20);

    verifyTwoConfigSessionPreservation({ benchmarkVerdict: diffs[0].verdict });
  });

  it('OT-17.20: tracks cell dependencies invalidated by a changed notebook input', () => {
    const nb = JSON.stringify({
      cells: [
        { cell_type: 'code', id: 'c0', source: 'alpha = 0.25\n', outputs: [] },
        { cell_type: 'code', id: 'c1', source: 'scaled = alpha * 10\n', outputs: [] },
        { cell_type: 'code', id: 'c2', source: 'summary = scaled + 1\nprint(summary)\n', outputs: [] },
        { cell_type: 'code', id: 'c3', source: 'unrelated = 99\n', outputs: [] },
      ],
    });
    const rep = findInvalidatedNotebookCells(nb, 0);
    assert.deepEqual(rep.changedSymbols, ['alpha']);
    assert.deepEqual(rep.invalidatedCells.map((c) => c.cellIndex), [1, 2]);
    assert.deepEqual(rep.invalidatedCells[0].viaSymbols, ['alpha']);
    assert.equal(rep.invalidatedCells[1].depth, 2);

    verifyTwoConfigSessionPreservation({ invalidatedCells: rep.invalidatedCells.length });
  });

  it('OT-17.21: previews embedded output size before saving a notebook', () => {
    const nb = JSON.stringify({
      cells: [
        {
          cell_type: 'code',
          id: 'plot',
          execution_count: 1,
          source: 'plot()',
          outputs: [{ output_type: 'display_data', data: { 'image/png': 'X'.repeat(4096), 'text/plain': '<Fig>' } }],
        },
      ],
    });
    const preview = previewEmbeddedOutputSize(nb, 2048);
    assert.ok(preview);
    assert.equal(preview.bloatRisk, 'high');
    assert.deepEqual(preview.oversizedCellIndices, [0]);
    assert.ok(preview.mimeTotals['image/png'] >= 4096);

    verifyTwoConfigSessionPreservation({ totalOutputBytes: preview.totalOutputBytes });
  });

  it('OT-17.22: lets users strip selected outputs before committing', () => {
    const nb = JSON.stringify({
      cells: [
        {
          cell_type: 'code',
          id: 'plot',
          execution_count: 2,
          source: 'plot()',
          outputs: [{ output_type: 'display_data', data: { 'image/png': 'Z'.repeat(3000), 'text/plain': '<Figure>' } }],
        },
        {
          cell_type: 'code',
          id: 'notes',
          execution_count: 3,
          source: 'print("keep")',
          outputs: [{ output_type: 'stream', name: 'stdout', text: 'keep\n' }],
        },
      ],
    });
    const stripped = stripSelectedNotebookOutputs(nb, { cellIndices: [0], mimeTypes: ['image/png'] });
    assert.ok(stripped);
    assert.ok(stripped.bytesSaved > 2500);
    assert.equal(stripped.cleanedIpynb.includes('ZZZZ'), false);
    assert.equal(stripped.cleanedIpynb.includes('<Figure>'), true);
    assert.equal(stripped.cleanedIpynb.includes('keep\\n'), true);
    assert.deepEqual(stripped.strippedCellIndices, [0]);

    verifyTwoConfigSessionPreservation({ bytesSaved: stripped.bytesSaved });
  });

  it('OT-17.23: displays active kernel ownership and memory pressure', () => {
    const report = summarizeKernelOwnershipAndPressure(
      [
        {
          kernelId: 'k-train',
          owner: 'alice',
          projectKey: 'ml-lab',
          notebookPath: 'train.ipynb',
          configId: 'cfg-py',
          configName: 'Python 3.12 ML',
          language: 'python',
          interpreter: '/opt/venv/bin/python',
          state: 'busy',
          pid: 9101,
          rssBytes: 3 * 1024 * 1024 * 1024,
          idleSecs: 0,
        },
        {
          kernelId: 'k-eda',
          owner: 'alice',
          projectKey: 'ml-lab',
          notebookPath: 'eda.ipynb',
          configId: 'cfg-py',
          configName: 'Python 3.12 ML',
          language: 'python',
          interpreter: '/opt/venv/bin/python',
          state: 'idle',
          pid: 9102,
          rssBytes: 1024 * 1024 * 1024,
          idleSecs: 1200,
        },
      ],
      4 * 1024 * 1024 * 1024,
      12,
    );
    assert.equal(report.pressureLevel, 'critical');
    assert.equal(report.utilizationPct, 100);
    const evict = report.kernels.find((k) => k.evictionCandidate);
    assert.equal(evict?.kernelId, 'k-eda');
    assert.ok(report.recommendedAction?.includes('eda.ipynb'));

    verifyTwoConfigSessionPreservation({ pressureLevel: report.pressureLevel });
  });

  it('OT-17.24: captures a failing scratch run as an isolated test fixture with secrets redacted', () => {
    const fx = captureFailingScratchFixture({
      scratchName: 'Decode Webhook',
      language: 'python',
      configId: 'cfg-py',
      toolchainId: 'python:3.12.4',
      sourceCode: 'assert decode(b"bad") == {}',
      args: ['--strict'],
      env: { WEBHOOK_SECRET: 'whsec_live_999', ENV: 'local' },
      exitCode: 1,
      stdout: '',
      stderr: 'AssertionError',
    });
    assert.equal(fx.configId, 'cfg-py');
    assert.equal(fx.reproducesExitCode, 1);
    assert.deepEqual(fx.redactedEnvKeys, ['WEBHOOK_SECRET']);
    assert.equal(fx.manifestJson.includes('whsec_live_999'), false);
    assert.equal(fx.suggestedTestPath, 'tests/fixtures/test_decode_webhook_repro.py');

    verifyTwoConfigSessionPreservation({ fixtureId: fx.fixtureId });
  });

  it('OT-17.25: explains why a remote target cannot use a local runner', () => {
    const exp = explainRemoteLocalRunnerIncompatibility(
      { kind: 'ssh', root: '/srv/unity-project' },
      { id: 'cfg-unity', name: 'Unity Editor', runner: 'unity_attach' },
    );
    assert.equal(exp.incompatible, true);
    assert.equal(exp.reasonCode, 'unity_editor_local_only');
    assert.ok(exp.alternatives.length >= 2);

    const sdkExp = explainRemoteLocalRunnerIncompatibility(
      { kind: 'ssh', root: '/srv/app' },
      { id: 'cfg-sdk', name: 'Go Remote', runner: 'go_test', sdk_path: '/opt/homebrew/opt/go' },
    );
    assert.equal(sdkExp.incompatible, true);
    assert.equal(sdkExp.reasonCode, 'local_host_sdk_path');

    verifyTwoConfigSessionPreservation({ reasonCode: exp.reasonCode });
  });

  it('OT-17.26: preserves Unity breakpoint intent across a domain reload and shows failed bindings', () => {
    const tracker = new UnityDomainReloadTracker();
    const reloadSeq = tracker.beginDomainReload([
      { path: 'Assets/Scripts/Player.cs', line: 34, enabled: true, condition: 'hp <= 0' },
      { path: 'Assets/Scripts/Enemy.cs', line: 88, enabled: true },
    ]);
    assert.equal(reloadSeq, 1);

    const report = tracker.completeDomainReload('cfg-unity', [
      { path: 'Assets/Scripts/Player.cs', requestedLine: 34, boundLine: 34, verified: true, adapterName: 'monodbg' },
      {
        path: 'Assets/Scripts/Enemy.cs',
        requestedLine: 88,
        verified: false,
        adapterMessage: 'Method signature changed after domain reload',
        adapterName: 'monodbg',
      },
    ]);
    assert.equal(report.intentPreserved, true);
    assert.equal(report.intendedBreakpoints.length, 2);
    assert.equal(report.reboundCount, 1);
    assert.equal(report.failedBindings.length, 1);
    assert.equal(report.failedBindings[0].path, 'Assets/Scripts/Enemy.cs');
    assert.equal(report.failedBindings[0].requestedLine, 88);

    verifyTwoConfigSessionPreservation({ unityReloadSeq: report.reloadSeq });
  });
});

describe('OT-17 Round 2 — Codex review finding regressions & live wiring', () => {
  it('OT-17.05: compares argument arrays element by element (["a b"] vs ["a","b"])', () => {
    const left: RunConfigLike = { id: 'c1', name: 'Same', runner: 'custom', args: ['a b'] };
    const right: RunConfigLike = { id: 'c2', name: 'Same', runner: 'custom', args: ['a', 'b'] };
    const diff = compareRunConfigs(left, right);
    assert.equal(diff.identical, false);
    const argDiff = diff.changedFields.find((f) => f.field === 'args');
    assert.ok(argDiff, 'args must be reported as changed');
    assert.notEqual(argDiff.leftValue, argDiff.rightValue);
    assert.equal(argDiff.leftValue, '["a b"]');
    assert.equal(argDiff.rightValue, '["a","b"]');
  });

  it('OT-17.06: distinguishes intended attach listeners from stale port occupants', () => {
    const occupants = collectPortOccupantsFromSessions(
      [{ id: 'dbg-old', state: 'paused', adapter: 'dlv', config_id: 'cfg-old', launch: { attach_port: 9229 } }],
      [{ pid: 8821, name: 'node', command: 'node --inspect=127.0.0.1:9235 server.js' }],
    );
    const staleLaunch = detectStalePortBeforeLaunch('cfg-new', { attach_port: 9229, mode: 'launch' }, occupants);
    assert.equal(staleLaunch?.blocksLaunch, true);
    assert.equal(staleLaunch?.suggestedFreePort, 9230);

    const intendedAttach = detectStalePortBeforeLaunch(
      'cfg-attach',
      { attach_port: 9240, mode: 'attach' },
      [{ port: 9240, pid: 9901, processName: 'my-service', fromPriorSession: false, intendedAttachTarget: true }],
    );
    assert.equal(intendedAttach?.status, 'intended_attach_listener');
    assert.equal(intendedAttach?.blocksLaunch, false);
  });

  it('OT-17.08: prefers source mismatch over bare module noun and retains original adapter detail', () => {
    const groups = groupBreakpoints(
      [
        {
          path: 'services/api/handler.go',
          line: 27,
          enabled: true,
          verified: false,
          message: 'Source mismatch in module api',
        },
      ],
      () => null,
      'dlv',
    );
    const exp = groups[0].rows[0].skipExplanation;
    assert.ok(exp);
    assert.equal(exp.category, 'source_mismatch');
    assert.ok(exp.explanation.includes('Source mismatch in module api'));
    assert.equal(exp.rawAdapterMessage, 'Source mismatch in module api');
  });

  it('OT-17.09: resolves relative frame paths against project roots so ../vendorlib escapes /repo', () => {
    const groups = groupExceptionsByProjectFrame(
      [
        {
          id: 'ev-rel-1',
          configId: 'cfg-py',
          exceptionType: 'ValueError',
          message: 'bad payload',
          threadId: 1,
          timestampMs: 500,
          frames: [
            { id: 1, name: 'parse', path: '../vendorlib/external.py', line: 15 },
            { id: 2, name: 'handle', path: '/repo/app.py', line: 42 },
          ],
        },
      ],
      ['/repo'],
    );
    assert.equal(groups.length, 1);
    assert.equal(groups[0].firstProjectFrame?.path, '/repo/app.py');
    assert.equal(groups[0].firstProjectFrame?.line, 42);
  });

  it('OT-17.10, OT-17.14, OT-17.16: watch retention on restart, auto-step deferral, and pause provenance', async () => {
    resetWatchMetaForTests();
    const postedExprs: string[] = [];
    const sync = loadSource(
      new URL('../src/modules/ide/store/ideDebugSnapshotSync.ts', import.meta.url),
      {
        '../../../lib/api/client': {
          api: {
            bg: {
              post: async (_path: string, body?: unknown) => {
                const expr = (body as { expression?: string })?.expression ?? '';
                postedExprs.push(expr);
                return { result: `val(${expr})`, var_type: 'int' };
              },
            },
          },
        },
        '../../../lib/loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
        '../shell/ideProjectHelpers': { canonicalizeLocalProjectPath: (p: string) => p },
        './ideTypes': {
          ideTargetKey: () => 'local:/repo',
          streamIdeSse: async () => {},
        },
        '../debug/ideWatchMeta.ts': {
          clearWatchPauseMetadata,
          markWatchDeferred,
          stampWatchEvaluation,
          toWatchExpressionItems,
        },
        '../ideRunDebugSession.ts': {
          planWatchEvaluationForStep,
          retainSelectedWatchesForRestart,
        },
      },
    ) as {
      refreshWatchValues: (host: Record<string, unknown>, force?: boolean, opts?: { autoStepping?: boolean }) => Promise<void>;
      resetForNewDebugSession: (host: Record<string, unknown>, prev: { id: string }, next: { id: string }) => void;
      applyWatchRetentionOnRestart: (host: Record<string, unknown>) => void;
    };

    try {
      const host = {
        activeDebug: {
          id: 'sess-1',
          state: 'paused',
          stop_seq: 1,
          active_thread_id: 1,
          active_frame_id: 10,
          stopped_reason: 'breakpoint',
        },
        watches: [
          { id: 'w1', expression: 'count', value: '…', var_type: null, error: null },
          { id: 'w2', expression: 'slowTotal', value: '…', var_type: null, error: null },
        ],
        replEntries: [],
      };

      // Stop #1 (manual breakpoint): evaluates both watches and stamps provenance.
      await sync.refreshWatchValues(host, false);
      assert.deepEqual(postedExprs, ['count', 'slowTotal']);
      assert.equal(getWatchMeta('w1', 'count').evaluatedAtStopSeq, 1);
      assert.equal(getWatchMeta('w1', 'count').evaluatedAtFrameId, 10);
      assert.equal(getWatchMeta('w1', 'count').evaluatedSessionId, 'sess-1');

      // Record w2 as a 240 ms slow watch, then step automatically to Stop #2.
      stampWatchEvaluation('w2', 'slowTotal', { sessionId: 'sess-1', stopSeq: 1, frameId: 10, evalMs: 240 });
      postedExprs.length = 0;
      host.activeDebug = {
        ...host.activeDebug,
        stop_seq: 2,
        stopped_reason: 'step',
      };
      await sync.refreshWatchValues(host, false, { autoStepping: true });
      // OT-17.14: slow 240 ms watch must be OMITTED from POST /evaluate during auto-step!
      assert.deepEqual(postedExprs, ['count']);
      assert.ok(getWatchMeta('w2', 'slowTotal').deferredReason?.includes('240ms'));

      // OT-17.16: w2 still displays Stop #1 result and is flagged as from previous pause!
      const freshness = evaluateWatchPauseFreshness(toWatchExpressionItems(host.watches), 2, 10);
      assert.equal(freshness[0].isFromPreviousPause, false);
      assert.equal(freshness[1].isFromPreviousPause, true);
      assert.equal(freshness[1].badgeLabel, 'From pause #1 (1 stop ago)');

      // Manual refresh (force = true) evaluates BOTH watches and clears staleness.
      postedExprs.length = 0;
      await sync.refreshWatchValues(host, true);
      assert.deepEqual(postedExprs, ['count', 'slowTotal']);
      assert.equal(getWatchMeta('w2', 'slowTotal').evaluatedAtStopSeq, 2);

      // OT-17.10: switching sessions MUST NOT drop unchecked watches; restarting (even in-place
      // with the SAME session ID) applies retention and clears provenance.
      setWatchRetain('w1', 'count', true);
      setWatchRetain('w2', 'slowTotal', false);
      sync.resetForNewDebugSession(host, { id: 'sess-1' }, { id: 'sess-2' });
      assert.deepEqual(
        Array.from(host.watches, (w) => w.id),
        ['w1', 'w2'],
        'merely switching sessions must not drop deselected watches',
      );
      sync.applyWatchRetentionOnRestart(host);
      assert.deepEqual(
        Array.from(host.watches, (w) => w.id),
        ['w1'],
        'successful restart (including same session ID) retains only checked watches',
      );
      assert.equal(host.watches[0].value, '…');
      assert.equal(getWatchMeta('w1', 'count').evaluatedAtStopSeq, null);
      assert.equal(getWatchMeta('w1', 'count').evaluatedSessionId, null);
    } finally {
      resetWatchMetaForTests();
    }
  });

  it('OT-17.11: VarChangeTracker refreshes prior-to-current diffs across consecutive stops', () => {
    const tracker = new VarChangeTracker();
    tracker.observe('s:1', { 'Locals␟count': '1' });
    assert.deepEqual(tracker.diffFromPrevious(), []);
    tracker.observe('s:2', { 'Locals␟count': '2' });
    assert.deepEqual(tracker.diffFromPrevious(), [
      { path: 'Locals␟count', label: 'Locals/count', previousValue: '1', currentValue: '2' },
    ]);
    tracker.observe('s:3', { 'Locals␟count': '3' });
    assert.deepEqual(tracker.diffFromPrevious(), [
      { path: 'Locals␟count', label: 'Locals/count', previousValue: '2', currentValue: '3' },
    ]);
  });

  it('OT-17.12: extracts lock ownership from live thread metadata and output', () => {
    const reports = extractThreadLockReports([
      { id: 10, name: 'worker-owner holds lock=mu-orders' },
      { id: 11, name: 'worker-1 [waiting lock=mu-orders owner=#10]' },
      { id: 12, name: 'worker-2 [waiting lock=mu-orders owner=#10]' },
    ]);
    const highlights = highlightBlockedLockOwners(reports);
    assert.equal(highlights.length, 1);
    assert.equal(highlights[0].ownerThreadId, 10);
    assert.deepEqual(highlights[0].blockedThreadIds, [11, 12]);
  });

  it('OT-17.13: parses complete file:line so app.go:123 does not match app.go:12', () => {
    const stops = [
      { stopSeq: 1, outputSeqAtStop: 10, configId: 'cfg-api', file: 'src/app.go', line: 12, reason: 'breakpoint' },
      { stopSeq: 2, outputSeqAtStop: 20, configId: 'cfg-api', file: 'src/app.go', line: 123, reason: 'step' },
    ];
    const link = linkLogLineToStop({ seq: 19, text: 'error at app.go:123 writing order', configId: 'cfg-api' }, stops);
    assert.ok(link);
    assert.equal(link.stopSeq, 2);
    assert.equal(link.line, 123);
    assert.equal(link.matchBasis, 'file_line_and_sequence');
  });

  it('OT-17.15: derives DB Watch transaction visibility and explicit unknown state from live debug context', () => {
    const openTxCtx = deriveDbWatchTxContext(
      { target: { label: 'pg-dev', engine: 'postgres' } },
      { state: 'paused', scopes: [{ variables: [{ name: 'tx', value: 'tx-901', var_type: '*sql.Tx' }] }] },
    );
    assert.ok(openTxCtx);
    assert.equal(openTxCtx.debuggeeHasOpenTx, true);
    const vis = annotateDbWatchVisibility(openTxCtx);
    assert.equal(vis.seesUncommittedWrites, false);
    assert.ok(vis.warning?.includes('observer connection'));

    const unknownCtx = deriveDbWatchTxContext(
      { target: { label: 'pg-dev', engine: 'postgres' } },
      { state: 'paused', scopes: [{ variables: [{ name: 'x', value: '1', var_type: 'int' }] }] },
    );
    assert.ok(unknownCtx);
    assert.equal(unknownCtx.txStateUnknown, true);
    const unkVis = annotateDbWatchVisibility(unknownCtx);
    assert.ok(unkVis.badgeLabel.includes('tx unknown'));
  });

  it('OT-17.17: Go subtest rerun command preserves full ^Parent$/^subtest$ selector against siblings', () => {
    const cmds = buildPerTestRerunCommands(
      { id: 'cfg-go', name: 'Billing', runner: 'go_test' },
      [
        { name: 'TestCharge/declined', suite: './pkg/billing', status: 'failed' },
        { name: 'TestCharge/approved', suite: './pkg/billing', status: 'passed' },
      ],
    );
    const declined = cmds[0];
    assert.equal(declined.runConfig.test_filter, '^TestCharge$/^declined$');
    assert.ok(declined.commandLine.includes("'^TestCharge$/^declined$'"));
    // Verify the parent and subtest regex segments match ONLY TestCharge/declined, not sibling TestCharge/approved.
    const [parentPat, childPat] = (declined.runConfig.test_filter ?? '').split('/');
    assert.equal(new RegExp(parentPat).test('TestCharge') && new RegExp(childPat).test('declined'), true);
    assert.equal(new RegExp(parentPat).test('TestCharge') && new RegExp(childPat).test('approved'), false);
    assert.equal(new RegExp(parentPat).test('TestCharge') && new RegExp(childPat).test('declined_retry'), false);
  });

  it('OT-17.18: collects actual child outcomes including still-running stragglers on compound stop', () => {
    const children = collectCompoundChildOutcomes(
      [
        { configId: 'api', configName: 'API' },
        { configId: 'worker', configName: 'Worker' },
        { configId: 'cron', configName: 'Cron' },
      ],
      [
        { id: 'r1', config_id: 'api', title: 'API', status: 'stopped', exit_code: 0, duration_ms: 120 },
        { id: 'r2', config_id: 'worker', title: 'Worker', status: 'stopped', exit_code: -9, duration_ms: 2100 },
        { id: 'r3', config_id: 'cron', title: 'Cron', status: 'running', exit_code: null, duration_ms: null },
      ],
      new Set(['r2']),
    );
    const summary = summarizeCompoundStop('cmp-1', 'Full Stack', children);
    assert.equal(summary.terminatedGracefully, 1);
    assert.equal(summary.forceKilled, 1);
    assert.equal(summary.stragglerCount, 1);
    assert.equal(summary.allStopped, false);
  });

  it('OT-17.19: parses benchmark samples from two Go SDK runs and compares distributions', () => {
    const base = parseBenchmarkSamplesFromOutput(
      [
        'BenchMarshal-8   100000   1200 ns/op',
        'BenchMarshal-8   100000   1210 ns/op',
        'BenchMarshal-8   100000   1195 ns/op',
        'BenchMarshal-8   100000   1205 ns/op',
      ],
      { configId: 'cfg-go123', toolchainVersion: 'go:1.23.0' },
    );
    const cand = parseBenchmarkSamplesFromOutput(
      [
        'BenchMarshal-8   100000   910 ns/op',
        'BenchMarshal-8   100000   905 ns/op',
        'BenchMarshal-8   100000   915 ns/op',
        'BenchMarshal-8   100000   900 ns/op',
      ],
      { configId: 'cfg-go124', toolchainVersion: 'go:1.24.1' },
    );
    const diffs = compareBenchmarkDistributions(base, cand);
    assert.equal(diffs.length, 1);
    assert.equal(diffs[0].baselineToolchain, 'go:1.23.0');
    assert.equal(diffs[0].candidateToolchain, 'go:1.24.1');
    assert.equal(diffs[0].verdict, 'improved');
  });

  it('OT-17.20: tracks reads before assignment (x=1, x=x+1, print(x)) and ignores unrelated cell', () => {
    const nb = JSON.stringify({
      cells: [
        { cell_type: 'code', id: 'c0', source: 'x = 1\n', outputs: [] },
        { cell_type: 'code', id: 'c1', source: 'x = x + 1\n', outputs: [] },
        { cell_type: 'code', id: 'c2', source: 'print(x)\n', outputs: [] },
        { cell_type: 'code', id: 'c3', source: 'other = 99\n', outputs: [] },
      ],
    });
    const rep = findInvalidatedNotebookCells(nb, 0);
    assert.deepEqual(
      rep.invalidatedCells.map((c) => c.cellIndex),
      [1, 2],
    );
    assert.deepEqual(rep.invalidatedCells[0].viaSymbols, ['x']);
    assert.equal(rep.invalidatedCells[1].depth, 2);
  });

  it('OT-17.21 & OT-17.22: measures UTF-8 bytes for 200k CJK chars and strips stream-only selected cell without hidden MIME filter', () => {
    const cjk = '中'.repeat(200_000);
    const nb = JSON.stringify({
      cells: [
        { cell_type: 'code', id: 'c0', source: 'print(cjk)', outputs: [{ output_type: 'stream', name: 'stdout', text: cjk }] },
        { cell_type: 'code', id: 'c1', source: 'print("keep")', outputs: [{ output_type: 'stream', name: 'stdout', text: 'keep\n' }] },
      ],
    });
    const preview = previewEmbeddedOutputSize(nb, DEFAULT_OVERSIZED_CELL_BYTES);
    assert.ok(preview);
    assert.ok(preview.totalOutputBytes > DEFAULT_OVERSIZED_CELL_BYTES, 'UTF-8 bytes must exceed 512 KiB');
    assert.equal(preview.bloatRisk, 'high');
    assert.deepEqual(preview.oversizedCellIndices, [0]);

    // Empty mimeTypes strips all outputs in selected cell 0 while preserving unselected cell 1.
    const stripped = stripSelectedNotebookOutputs(nb, { cellIndices: [0], mimeTypes: [] });
    assert.ok(stripped);
    assert.equal(stripped.strippedOutputItems, 1);
    assert.equal(stripped.preservedOutputItems, 1);
    assert.ok(stripped.cleanedIpynb.includes('keep\\n'));
    assert.equal(stripped.cleanedIpynb.includes('中'), false);
  });

  it('OT-17.24: generated Python scratch fixture actually FAILS on assert False and PASSES when corrected', () => {
    const fx = captureFailingScratchFixture({
      scratchName: 'Assert Failure',
      language: 'python',
      configId: 'cfg-py',
      sourceCode: 'import os\nassert os.environ.get("MODE") == "repro"\nassert False\n',
      args: [],
      env: { MODE: 'repro', API_SECRET: 'must-not-leak' },
      exitCode: 1,
      stdout: '',
      stderr: 'AssertionError',
    });
    assert.equal(fx.testSource.includes('must-not-leak'), false);
    assert.equal(fx.manifestJson.includes('must-not-leak'), false);

    const pyCheck = spawnSync('python3', ['--version'], { encoding: 'utf8' });
    if (pyCheck.status !== 0) return;

    const dir = mkdtempSync(join(tmpdir(), 'otto-ot1724-'));
    try {
      const failScript = join(dir, 'run_fail.py');
      writeFileSync(failScript, `${fx.testSource}\ntest_assert_failure_repro()\n`, 'utf8');
      const failRes = spawnSync('python3', [failScript], { encoding: 'utf8' });
      assert.notEqual(failRes.status, 0, 'generated fixture must FAIL when executing assert False');

      const fixedSource = fx.testSource.replace('assert False', 'assert True');
      const passScript = join(dir, 'run_pass.py');
      writeFileSync(passScript, `${fixedSource}\ntest_assert_failure_repro()\n`, 'utf8');
      const passRes = spawnSync('python3', [passScript], { encoding: 'utf8' });
      assert.equal(passRes.status, 0, `generated fixture must PASS once corrected, got stderr: ${passRes.stderr}`);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it('OT-17.26: UnityReloadSessionBridge waits for post-rebind response instead of completing from stale notice verified rows', () => {
    const bridge = new UnityReloadSessionBridge();
    let sentIntentCount = 0;
    let sentCondition: string | null = null;
    let sentSeq = 0;
    // Step 1: reload notice arrives while prior breakpoints STILL have verified=true.
    const noticeReport = bridge.observeSnapshot(
      {
        id: 'unity-sess-1',
        revision: 10,
        adapter: 'monodbg',
        config_id: 'cfg-unity',
        output: [{ seq: 1, text: 'Unity Editor: Reloading assemblies (domain reload)' }],
        breakpoints: [
          { path: 'Assets/Scripts/Player.cs', line: 34, verified: true },
          { path: 'Assets/Scripts/Enemy.cs', line: 88, verified: true },
        ],
      },
      [
        { path: 'Assets/Scripts/Player.cs', line: 34, enabled: true, condition: 'hp <= 0' },
        { path: 'Assets/Scripts/Enemy.cs', line: 88, enabled: true },
      ],
      (intended, rebindSeq) => {
        sentIntentCount = intended.length;
        sentCondition = intended[0]?.condition ?? null;
        sentSeq = rebindSeq;
      },
    );
    assert.equal(sentIntentCount, 2);
    assert.equal(sentCondition, 'hp <= 0');
    assert.equal(sentSeq, 1);
    assert.equal(noticeReport, null, 'reload notice with old verified rows must NOT complete reload prematurely');
    assert.equal(bridge.isReloadInFlight('unity-sess-1'), true);

    // Step 2: later binding response rejects Enemy.cs:88.
    const report = bridge.observeSnapshot(
      {
        id: 'unity-sess-1',
        revision: 11,
        adapter: 'monodbg',
        config_id: 'cfg-unity',
        output: [{ seq: 1, text: 'Unity Editor: Reloading assemblies (domain reload)' }],
        breakpoints: [
          { path: 'Assets/Scripts/Player.cs', line: 34, verified: true },
          { path: 'Assets/Scripts/Enemy.cs', line: 88, verified: false, message: 'Method removed after compile' },
        ],
      },
      [], // even if caller passes different current list, saved intent from Step 1 is used!
    );
    assert.ok(report);
    assert.equal(bridge.isReloadInFlight('unity-sess-1'), false);
    assert.equal(report.reboundCount, 1);
    assert.equal(report.failedBindings.length, 1);
    assert.equal(report.failedBindings[0].path, 'Assets/Scripts/Enemy.cs');
    assert.equal(report.intendedBreakpoints[0].condition, 'hp <= 0');
    assert.ok(report.failedBindings[0].reason.includes('Method removed'));
  });
});

describe('OT-17 Post-Round-2 — Codex review finding regressions (all UI & blocker fixes)', () => {
  it('OT-17.02: inspectMatchingSourceRevision opens returned revision content in read-only tab distinct from edited workspace file', () => {
    const workspaceTab = {
      path: '/repo/src/billing.go',
      name: 'billing.go',
      content: 'package billing\n// EDITED WORKSPACE VERSION\nfunc Charge() int { return 999 }\n',
      savedContent: 'package billing\n// EDITED WORKSPACE VERSION\nfunc Charge() int { return 999 }\n',
      language: 'go',
      dirty: true,
      readOnly: false,
      truncated: false,
      binary: false,
      loading: false,
      error: null,
      preview: false,
      pinned: false,
      lastAccessedAt: 1,
    };
    const jumped: Array<{ path: string; line: number }> = [];
    const host = {
      tabs: [workspaceTab],
      activePath: workspaceTab.path as string | null,
      jumpTo: (path: string, line: number) => jumped.push({ path, line }),
    };

    const revTab = openReadOnlyRevisionTab(host, {
      filePath: 'src/billing.go',
      revision: 'deadbeef12345678',
      content: 'package billing\n// MATCHING BUILT REVISION\nfunc Charge() int { return 42 }\n',
      line: 3,
    });
    assert.equal(revTab.readOnly, true);
    assert.equal(host.activePath, revTab.path);
    assert.notEqual(revTab.path, workspaceTab.path);
    assert.notEqual(revTab.content, workspaceTab.content);
    assert.ok(revTab.content.includes('MATCHING BUILT REVISION'));
    assert.ok(workspaceTab.content.includes('EDITED WORKSPACE VERSION'), 'workspace tab remains untouched');
    assert.deepEqual(jumped, [{ path: revTab.path, line: 3 }]);
  });

  it('OT-17.03: NotebookReproGuard ties reports to document version, invalidates on edit, and ignores late stale completions', () => {
    const guard = new NotebookReproGuard<{ safe_to_share: boolean; summary: string }>();
    const v1Raw = JSON.stringify({ cells: [{ cell_type: 'code', source: 'x = 1\nprint(x)' }] });
    const v2Raw = JSON.stringify({ cells: [{ cell_type: 'code', source: 'print(undefined_name)' }] });

    const tok1 = guard.beginVerification('/repo/analysis.ipynb', v1Raw);
    assert.equal(guard.commitVerification(tok1, { safe_to_share: true, summary: 'Clean replay' }), true);
    assert.equal(guard.report?.safe_to_share, true);

    // Edit cell to reference undefined_name -> previous Reproducible badge clears immediately.
    guard.markEdited('/repo/analysis.ipynb', v2Raw);
    assert.equal(guard.report, null, 'editing a cell must invalidate previous Reproducible report');

    // Start verification on v2, edit again to v3 before response returns -> late v2 completion is ignored!
    const tok2 = guard.beginVerification('/repo/analysis.ipynb', v2Raw);
    const v3Raw = JSON.stringify({ cells: [{ cell_type: 'code', source: 'x = 2\nprint(x)' }] });
    guard.markEdited('/repo/analysis.ipynb', v3Raw);
    assert.equal(
      guard.commitVerification(tok2, { safe_to_share: false, summary: 'Stale v2 failure' }),
      false,
      'stale late response must not overwrite newer buffer state',
    );
    assert.equal(guard.report, null);
  });

  it('OT-17.05: draft parser uses splitArgs so empty quoted argument [""] vs [] is detected in diff', () => {
    const draftWithEmpty = splitArgs('""');
    const draftWithout = splitArgs('');
    assert.deepEqual(draftWithEmpty, ['']);
    assert.deepEqual(draftWithout, []);
    const diff = compareRunConfigs(
      { id: 'c1', name: 'Draft', runner: 'custom', args: draftWithEmpty },
      { id: 'c2', name: 'Saved', runner: 'custom', args: draftWithout },
    );
    assert.equal(diff.identical, false);
    const argDiff = diff.changedFields.find((f) => f.field === 'args');
    assert.ok(argDiff, 'empty quoted argument must show up as an args diff');
    assert.equal(argDiff.leftValue, '[""]');
    assert.notEqual(argDiff.leftValue, argDiff.rightValue);
  });

  it('OT-17.06: process collector + prelaunch gate recognize intended node --inspect=9229 attach listener even when program is set', () => {
    const occupants = collectPortOccupantsFromSessions(
      [],
      [{ pid: 44123, name: 'node', command: 'node --inspect=9229 server.js' }],
    );
    assert.equal(occupants.length, 1);
    assert.equal(occupants[0].fromPriorSession, false, 'external node --inspect process is NOT a prior IDE session');

    const isAttach = isExplicitDebugAttachIntent(
      { runner: 'node' },
      { attach_port: 9229 },
    );
    assert.equal(isAttach, true, 'attach_port establishes explicit attach intent even when program is populated');

    const attachDiag = detectStalePortBeforeLaunch(
      'cfg-node-attach',
      { attach_port: 9229, mode: isAttach ? 'attach' : 'launch' },
      occupants,
    );
    assert.equal(attachDiag?.status, 'intended_attach_listener');
    assert.equal(attachDiag?.blocksLaunch, false);

    // Launching a NEW debug session on the same port still blocks and suggests 9230.
    const launchDiag = detectStalePortBeforeLaunch(
      'cfg-node-launch',
      { args: ['--inspect=9229', 'app.js'], mode: 'launch' },
      occupants,
    );
    assert.equal(launchDiag?.blocksLaunch, true);
    assert.equal(launchDiag?.suggestedFreePort, 9230);
  });

  it('OT-17.07: snapshotted launch parameters preserve -race even after saved config is edited to remove -race', () => {
    const savedConfig: RunConfigLike = {
      id: 'cfg-go-test',
      name: 'Billing Tests',
      runner: 'go_test',
      args: ['-race', '-v'],
      target_path: 'pkg/billing/charge_test.go',
    };
    const frozen = snapshotRunConfigAtLaunch(savedConfig, {
      id: 'run_1',
      name: 'Billing Tests',
      runner: 'go_test',
    });

    // Mutate the saved configuration after the run started (remove -race).
    savedConfig.args = ['-v'];

    const offer = planChangedTestRestart(
      frozen,
      [{ name: 'TestCharge', file: 'pkg/billing/charge_test.go', status: 'passed' }],
      ['pkg/billing/charge_test.go'],
    );
    assert.ok(offer);
    assert.deepEqual(offer.restartConfig.args, ['-race', '-v']);
    assert.deepEqual(offer.preservedArgs, ['-race', '-v']);
  });

  it('OT-17.15: snapshot transaction visibility is pinned on capture, retained on resume, and unknown when unavailable', () => {
    const tracker = new DbWatchSnapshotVisibilityTracker();
    const watch = { target: { label: 'pg-local', engine: 'postgres' } };

    // Capture snapshot #1 while paused with an open transaction.
    const pausedOpenTx = deriveDbWatchTxContext(watch, {
      state: 'paused',
      scopes: [{ variables: [{ name: 'tx', value: 'tx-42', var_type: '*sql.Tx' }] }],
    });
    const visPaused = tracker.observe('w1:1:1000', pausedOpenTx);
    assert.ok(visPaused?.warning?.includes('observer connection'));

    // Resume without taking another snapshot -> same snapshot key retains open-tx warning!
    const runningCtx = deriveDbWatchTxContext(watch, { state: 'running', scopes: [] });
    assert.equal(runningCtx?.txStateUnknown, true, 'running state must be unknown, never falsely Committed');
    const visAfterResume = tracker.observe('w1:1:1000', runningCtx);
    assert.deepEqual(visAfterResume, visPaused, 'resuming without a new snapshot must retain the open-tx warning');

    // A brand-new snapshot captured while running indicates tx unknown, NOT Committed.
    const visRunningSnap = tracker.observe('w1:2:2000', runningCtx);
    assert.ok(visRunningSnap?.badgeLabel.includes('tx unknown'));
    assert.equal(visRunningSnap?.badgeLabel.includes('Committed'), false);
  });

  it('OT-17.16: reversed pause evaluation responses never mislabel Stop #2 with Stop #1 metadata', async () => {
    resetWatchMetaForTests();
    let resolveStop1!: (v: { result: string; var_type?: string }) => void;
    let resolveStop2!: (v: { result: string; var_type?: string }) => void;
    let callCount = 0;

    const sync = loadSource(
      new URL('../src/modules/ide/store/ideDebugSnapshotSync.ts', import.meta.url),
      {
        '../../../lib/api/client': {
          api: {
            bg: {
              post: () => {
                callCount += 1;
                if (callCount === 1) return new Promise((r) => { resolveStop1 = r; });
                return new Promise((r) => { resolveStop2 = r; });
              },
            },
          },
        },
        '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
        '../shell/ideProjectHelpers': { canonicalizeLocalProjectPath: (p: string) => p },
        './ideTypes': { ideTargetKey: () => 'local:/repo', streamIdeSse: async () => {} },
        '../debug/ideWatchMeta.ts': {
          clearWatchPauseMetadata,
          markWatchDeferred,
          stampWatchEvaluation,
          toWatchExpressionItems,
        },
        '../ideRunDebugSession.ts': { planWatchEvaluationForStep, retainSelectedWatchesForRestart },
      },
    ) as {
      refreshWatchValues: (host: Record<string, unknown>, force?: boolean) => Promise<void>;
    };

    try {
      const host = {
        activeDebug: { id: 's1', state: 'paused', stop_seq: 1, active_thread_id: 1, active_frame_id: 10 },
        watches: [{ id: 'w1', expression: 'total', value: '…', var_type: null, error: null }],
        replEntries: [],
      };

      // Kick off Stop #1 evaluation, then advance to Stop #2 and resolve Stop #2 FIRST.
      const p1 = sync.refreshWatchValues(host, false);
      host.activeDebug = { id: 's1', state: 'paused', stop_seq: 2, active_thread_id: 1, active_frame_id: 10 };
      const p2 = sync.refreshWatchValues(host, false);

      resolveStop2({ result: '200', var_type: 'int' });
      await p2;
      assert.equal(host.watches[0].value, '200');
      assert.equal(getWatchMeta('w1', 'total').evaluatedAtStopSeq, 2);

      // Now delayed Stop #1 resolves late — MUST NOT overwrite Stop #2 value OR Stop #2 provenance!
      resolveStop1({ result: '100', var_type: 'int' });
      await p1;
      assert.equal(host.watches[0].value, '200');
      assert.equal(getWatchMeta('w1', 'total').evaluatedAtStopSeq, 2, 'late Stop #1 must not stamp Stop #1 over Stop #2');
      const freshness = evaluateWatchPauseFreshness(toWatchExpressionItems(host.watches), 2, 10);
      assert.equal(freshness[0].isFromPreviousPause, false);
    } finally {
      resetWatchMetaForTests();
    }
  });

  it('OT-17.17: duplicate test_refund across two Python suites gets distinct stable rowKeys and commands', () => {
    const cmds = buildPerTestRerunCommands(
      { id: 'cfg-py', name: 'Pytest', runner: 'pytest' },
      [
        { name: 'test_refund', suite: 'TestCardBilling', file: 'tests/test_cards.py', status: 'failed' },
        { name: 'test_refund', suite: 'TestAchBilling', file: 'tests/test_ach.py', status: 'failed' },
      ],
    );
    assert.equal(cmds.length, 2);
    assert.notEqual(cmds[0].rowKey, cmds[1].rowKey, 'rowKey must distinguish same testName across suites');
    assert.equal(cmds[0].commandLine, 'pytest tests/test_cards.py::TestCardBilling::test_refund');
    assert.equal(cmds[1].commandLine, 'pytest tests/test_ach.py::TestAchBilling::test_refund');
  });

  it('OT-17.18 BLOCKER: stopping compound Stack leaves independent API run untouched and reports actual step outcomes by parent run ID', () => {
    const allRuns = [
      { id: 'run_api_independent', config_id: 'cfg-api', title: 'API', status: 'running', exit_code: null, duration_ms: null },
      {
        id: 'run_stack',
        config_id: 'cfg-stack',
        title: 'Stack',
        status: 'stopped',
        exit_code: null,
        duration_ms: 1500,
        output: [
          '── [1/go_run] API ──',
          '$ go run ./cmd/api',
          '── [2/npm] Web ──',
          '$ npm run dev',
          '[Stopping: Stop again to kill]',
        ],
      },
    ];
    const launchById = {
      run_api_independent: { configId: 'cfg-api', parentRunId: null },
      run_stack: { configId: 'cfg-stack', parentRunId: null },
    };

    // 1. Stopping Stack MUST NOT include the independent running API run!
    const stopSelection = selectRunsToStopForCompound('run_stack', allRuns, launchById);
    assert.deepEqual(
      stopSelection.verifiedChildRunIdsToStop,
      [],
      'independent running API must NEVER be selected when stopping Stack',
    );

    // 2. Step outcomes for run_stack come from run_stack's actual step output (NOT from run_api_independent!).
    const outcomes = collectCompoundStepOutcomesForParent(
      'run_stack',
      [
        { configId: 'cfg-api', configName: 'API' },
        { configId: 'cfg-web', configName: 'Web' },
      ],
      allRuns[1],
      allRuns.map((r) => ({ ...r, parent_run_id: launchById[r.id as keyof typeof launchById]?.parentRunId ?? null })),
    );
    assert.equal(outcomes.length, 2);
    assert.equal(outcomes[0].configName, 'API');
    assert.equal(outcomes[0].status, 'already_exited', 'step 1 finished before step 2 started; must not read independent running API');
    assert.equal(outcomes[1].configName, 'Web');
    assert.equal(outcomes[1].status, 'terminated_gracefully');
  });

  it('OT-17.19: benchmark comparison uses persisted per-run toolchain versions even after saved config SDK changes', () => {
    const toolchains = [
      { ecosystem: 'go', installed: [{ version: '1.23.0', path: '/opt/go123', active: false }, { version: '1.24.1', path: '/opt/go124', active: true }] },
    ];
    const cfg: RunConfigLike = { id: 'cfg-bench', name: 'Bench', runner: 'go_test', sdk_path: '/opt/go123' };
    const run1Toolchain = resolveToolchainIdentityAtLaunch(cfg, 'go_test', toolchains);
    // User edits the SAME saved config to Go 1.24.1 before running the second benchmark.
    cfg.sdk_path = '/opt/go124';
    const run2Toolchain = resolveToolchainIdentityAtLaunch(cfg, 'go_test', toolchains);

    assert.equal(run1Toolchain, 'go:1.23.0');
    assert.equal(run2Toolchain, 'go:1.24.1');

    const base = parseBenchmarkSamplesFromOutput(
      ['BenchEncode-8 1000 1200 ns/op', 'BenchEncode-8 1000 1210 ns/op', 'BenchEncode-8 1000 1190 ns/op'],
      { configId: 'cfg-bench', toolchainVersion: run1Toolchain },
    );
    const cand = parseBenchmarkSamplesFromOutput(
      ['BenchEncode-8 1000 900 ns/op', 'BenchEncode-8 1000 910 ns/op', 'BenchEncode-8 1000 890 ns/op'],
      { configId: 'cfg-bench', toolchainVersion: run2Toolchain },
    );
    const diffs = compareBenchmarkDistributions(base, cand);
    assert.equal(diffs.length, 1);
    assert.equal(diffs[0].baselineToolchain, 'go:1.23.0');
    assert.equal(diffs[0].candidateToolchain, 'go:1.24.1');
    assert.equal(diffs[0].verdict, 'improved');
  });

  it('OT-17.23: two notebooks sharing one Jupyter kernelspec get distinct composite rowKeys and eviction selection', () => {
    const report = summarizeKernelOwnershipAndPressure(
      [
        {
          kernelId: 'python3',
          owner: 'alice',
          projectKey: 'ml-lab',
          notebookPath: 'nb_one.ipynb',
          configId: 'python3',
          configName: 'Python 3 (ipykernel)',
          language: 'python',
          interpreter: 'Python 3',
          state: 'idle',
          pid: 5001,
          rssBytes: 2 * 1024 * 1024 * 1024,
          idleSecs: 30,
        },
        {
          kernelId: 'python3',
          owner: 'alice',
          projectKey: 'ml-lab',
          notebookPath: 'nb_two.ipynb',
          configId: 'python3',
          configName: 'Python 3 (ipykernel)',
          language: 'python',
          interpreter: 'Python 3',
          state: 'idle',
          pid: 5002,
          rssBytes: 2 * 1024 * 1024 * 1024,
          idleSecs: 900,
        },
      ],
      4 * 1024 * 1024 * 1024,
      12,
    );
    assert.equal(report.kernels.length, 2);
    assert.notEqual(report.kernels[0].rowKey, report.kernels[1].rowKey);
    const evicts = report.kernels.filter((k) => k.evictionCandidate);
    assert.equal(evicts.length, 1);
    assert.equal(evicts[0].notebookPath, 'nb_two.ipynb');
  });

  it('OT-17.24: failing scratch export uses executed source captured at launch even after editing or closing original tab', () => {
    const failedRun = {
      id: 'run_scratch_1',
      title: 'Run scratch.py',
      runner: 'python',
      status: 'failed',
      exit_code: 1,
      output: ['AssertionError'],
    };
    const frozenConfig = snapshotRunConfigAtLaunch(
      { id: 'adhoc', name: 'Run scratch.py', runner: 'python', target_path: '/scratches/scratch.py' },
      { id: 'run_scratch_1', name: 'Run scratch.py', runner: 'python' },
    );
    // Executed source captured at launch had `assert False`, even though the user later edited
    // the tab to `assert True` or closed it completely while another unrelated tab is active.
    const memo = {
      adhoc: { target_path: '/scratches/scratch.py' },
      executedSource: {
        path: '/scratches/scratch.py',
        name: 'scratch.py',
        language: 'python',
        content: 'assert False\n',
      },
    };
    const input = buildFailingScratchInputForRun({
      run: failedRun,
      hasHistorySession: false,
      testCount: 0,
      memo,
      runConfig: frozenConfig,
      baselineTabSnapshot: null,
    });
    assert.ok(input);
    assert.equal(input.sourceCode, 'assert False\n');

    // If no executed source or matching baseline exists, NEVER substitute an unrelated active tab.
    const missing = buildFailingScratchInputForRun({
      run: failedRun,
      hasHistorySession: false,
      testCount: 0,
      memo: { adhoc: { target_path: '/scratches/closed.py' }, executedSource: null },
      runConfig: frozenConfig,
      baselineTabSnapshot: { '/repo/unrelated.py': 'print("unrelated")\n' },
    });
    assert.equal(missing, null, 'must never substitute unrelated active tab when original scratch source is absent');
  });
});
