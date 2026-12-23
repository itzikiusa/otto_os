import { test } from 'node:test';
import assert from 'node:assert/strict';
import { checkpoint, stillCurrent, workTarget, patchTotals, reportedTests, workEvidence, workState, workWord, workerCounts, type WorkRow, type Projection } from '../src/modules/agents/workEvidence.ts';
import { matchesEdit } from '../src/modules/agents/editReference.ts';
import type { ProviderTurn, RuntimeSession, Turn, TurnItem } from '../src/lib/api/types.ts';

const turn = { id: 'a', ordinal: 4, status: 'completed' } as ProviderTurn;
const cmd = { id: 'b', type: 'command_execution', turn_id: 'a', ordinal: 3, input: 'cargo test private-module',
  completed_at: '2026-01-01', status: 'completed', exit_code: 0,
  output: 'private path\ntest result: ok. 6 passed; 0 failed; 3 ignored;' } as TurnItem;
const patch = '--- a/file\n+++ b/file\n@@ -3,2 +3,3 @@\n old\n-a\n+b\n+c\n';
const edit = { id: 'c', type: 'file_change', turn_id: 'a', ordinal: 7, status: 'completed', file_name: '/private-file', diff_str: patch } as TurnItem;
const scope = (items: TurnItem[], turns = [turn]): { projection: Projection } => ({ projection: { items, turns, lastSequence: 9 } });

test('work state prioritizes closed or stale sessions, actual work and approvals over a previous completion', () => {
  const row = { session: { id: 's', status: 'working' }, kind: 'working' } as WorkRow;
  const thread = { status: 'working', last_turn_status: 'completed' } as RuntimeSession;
  assert.equal(workState(row, { ...thread, status: 'closed' }), 'Stopped');
  assert.equal(workState({ ...row, stale: true }, thread), 'Unknown');
  assert.equal(workState(row, thread), 'Active');
  assert.equal(workState(row, { ...thread, status: 'awaiting_permission' }), 'Waiting');
  assert.equal(workState(row, { ...thread, status: 'idle', last_turn_status: 'interrupted' }), 'Stopped');
  const scheduled = { ...thread, status: 'idle', meta: { resume_at: '2026-01-01T01:00:00Z' } } as RuntimeSession;
  assert.equal(workState(row, scheduled), 'Scheduled');
  assert.match(checkpoint('Scheduled', row, scheduled, 0), /Resume requested/);
  assert.match(checkpoint('Scheduled', row, scheduled, Date.parse('2026-01-02')), /Refresh to confirm start/);
  const structured = { ...row, session: { ...row.session, meta: { runtime: 'structured' } } };
  assert.equal(workState(structured, null), 'Unknown');
  assert.equal(workState(structured, { ...thread, id: 'other' }), 'Unknown');
  assert.equal(workState({ ...structured, session: { ...structured.session, live: false } }, thread), 'Stopped');
});

test('the work log says Quiet where the session row does, and still counts it as idle', () => {
  const row = { session: { id: 's', status: 'idle' }, kind: 'rest', status: 'Quiet' } as WorkRow;
  assert.equal(workState(row), 'Idle');
  assert.equal(workWord(workState(row), row), 'Quiet');
  assert.equal(workWord('Idle', { ...row, status: 'Idle' }), 'Idle');
  assert.equal(workWord('Stopped', row), 'Stopped');
});

test('only a complete single-file unified diff yields exact line counts', () => {
  assert.deepEqual(patchTotals(patch), { added: 2, removed: 1, hunks: 1 });
  assert.deepEqual(patchTotals('@@ -0,0 +1,1 @@\n+++header-like\n'), { added: 1, removed: 0, hunks: 1 });
  assert.equal(patchTotals(patch + patch), null);
  assert.equal(patchTotals('@@ -1,2 +1 @@\n-lost\n+ok'), null);
  const data = workEvidence(scope([edit, { ...edit, id: 'd', detail_omitted: true }]), 'Idle');
  assert.equal(data.files, 1);
  assert.equal(data.added, 2);
  assert.ok(data.incomplete);
});

test('a stopped command or interrupted turn never inherits a successful exit or its counts', () => {
  for (const status of ['interrupted', 'cancelled'] as const) {
    for (const input of [scope([{ ...cmd, status }]), scope([cmd], [{ ...turn, status }])]) {
      const r = workEvidence(input, 'Stopped').tests[0];
      assert.equal(r.outcome, 'Stopped');
      assert.equal(r.counts, null);
      assert.equal(r.exit, undefined);
    }
  }
});

test('reported tests stay separate from command exits, partial results and private source data', () => {
  const input = scope([edit, cmd, { ...cmd, exit_code: 1, output: '', id: 'd' } as TurnItem,
    { ...cmd, status: 'running', id: 'e' }, { ...cmd, exit_code: undefined, detail_omitted: true } as TurnItem]);
  const result = workEvidence(input, 'Active');
  assert.deepEqual(result.tests.map(t => t.outcome), ['Exit 0', 'Failed', 'In progress', 'Unknown']);
  assert.deepEqual(result.tests[0].counts, { run: 6, failed: 0, skipped: 3 });
  assert.equal(result.tests.at(-1)?.counts, null);
  assert.equal(result.tests[2].counts, null);
  assert.equal(result.tests[2].exit, undefined);
  assert.doesNotMatch(JSON.stringify(result), /private|\+b|test result/);
  assert.deepEqual(reportedTests('ℹ pass 4\nℹ fail 2\nℹ cancelled 0\nℹ skipped 1'), { run: 6, failed: 2, skipped: 1 });
  assert.equal(reportedTests('# pass 4\n# fail 0\n# cancelled 3\n# skipped 0'), null);
  const summary = 'test result: ok. 1 passed; 0 failed; 0 ignored;\n';
  assert.equal(reportedTests(summary.repeat(2)), null);
  assert.equal(workEvidence(scope([{ ...cmd, input: 'cargo test || true' } as TurnItem]), 'Idle').tests.length, 0);
});

test('an assistant claim or an unresolved shell action is never counted as verified', () => {
  const turns = [{ id: 't', role: 'assistant', blocks: [{ kind: 'text', md: 'All tests passed' },
    { kind: 'tool_call', tool: 'shell', input: { command: 'npm test' }, result: null }] }] as Turn[];
  const result = workEvidence({ turns }, 'Idle');
  assert.equal(result.tests.length, 1);
  assert.equal(result.tests[0].outcome, 'Unknown');
  assert.equal(result.tests[0].counts, null);
  assert.equal(workEvidence({}, 'Idle').loaded, false);
});

test('an unusually long loaded conversation has a bounded summary with a visible partial flag', () => {
  const data = workEvidence(scope(Array.from({ length: 10000 }, (_, i) => ({ ...cmd, ordinal: i }))), 'Idle');
  assert.equal(data.tests.length, 500);
  assert.equal(data.tests[0].index, 9500);
  assert.equal(data.limited, true);
});

test('a checkpoint resolves one event first, then accepts only that exact revision after a layout change', () => {
  const evidence = workEvidence(scope([edit]), 'Idle');
  const target = { workspace: 'workspace', session: 'session', source: evidence.edits[0].source };
  const candidate = { workspace: 'workspace', session: { id: 'session' }, key: 'event-a',
    edit: { source: edit, patch, time: 12 } };
  const rebuilt = { ...candidate, edit: { ...candidate.edit, source: { ...edit } } };
  const revision = { key: candidate.key, patch, time: 12 };
  assert.equal(matchesEdit(target, undefined, candidate), true);
  assert.equal(matchesEdit(target, undefined, rebuilt), false);
  assert.equal(matchesEdit(target, revision, rebuilt), true);
  for (const change of [
    { workspace: 'another' }, { session: { id: 'another' } }, { key: 'event-b' },
    { edit: { ...rebuilt.edit, time: 13 } }, { edit: { ...rebuilt.edit, patch: patch + 'new' } },
  ]) assert.equal(matchesEdit(target, revision, { ...rebuilt, ...change }), false);
  assert.doesNotMatch(JSON.stringify(evidence), /private|event-a|source|@@/);
});

test('duplicate panes, a hidden parent and self references do not inflate delegated worker counts', () => {
  const row = (id: string, parentTitle: string | null = 'Parent') =>
    ({ session: { id }, parentId: 'p', parentTitle }) as WorkRow;
  const groups = workerCounts([
    { row: row('a'), state: 'Waiting' },
    { row: row('a'), state: 'Waiting' },
    { row: row('b'), state: 'Failed' },
    { row: row('c'), state: 'Active' },
    { row: row('d'), state: 'Stopped' },
    { row: row('e', null), state: 'Active' },
    { row: row('p'), state: 'Active' },
  ]);
  assert.deepEqual(groups.get('p'), {
    total: 4, active: 1, waiting: 1, failed: 1, stopped: 1, idle: 0, scheduled: 0, complete: 0, unknown: 0,
  });
});

test('confirmation is bound to an immutable owner and active turn, even for an in-place update', () => {
  const t = { id: 't', workspace_id: 'w', created_by: 'me', provider: 'codex', last_sequence: 8,
    status: 'working', meta: { last_turn_started_at: '2026-01-01T01:00:00Z' } } as RuntimeSession;
  const target = workTarget(t);
  assert.ok(stillCurrent(target, { ...t, last_sequence: 9 }));
  assert.ok(!stillCurrent(target, { ...t, last_sequence: 7 }));
  assert.ok(!stillCurrent(target, { ...t, meta: { ...t.meta, account_id: 'other' } }));
  assert.ok(!stillCurrent(target, { ...t, created_by: 'other' }));
  assert.ok(!stillCurrent(target, { ...t, workspace_id: 'other' }));
  t.meta!.last_turn_started_at = '2026-01-01T01:00:05Z';
  assert.ok(!stillCurrent(target, t));
  for (const status of ['awaiting_permission', 'dormant'] as const) {
    const before = workTarget({ ...t, status });
    assert.ok(!stillCurrent(before, { ...t, status, last_sequence: 9 }));
  }
});

test('an unfinished command, provider error or invalid exit cannot supply verified counts', () => {
  for (const event of [
    { ...cmd, status: 'running', exit_code: 1 },
    { ...cmd, status: 'failed', exit_code: 0 },
    { ...cmd, error: 'provider failed', exit_code: 0 },
    { ...cmd, exit_code: 1.5 },
  ]) {
    const result = workEvidence(scope([event as TurnItem]), 'Active').tests[0];
    assert.equal(result.exit, undefined);
    assert.equal(result.counts, null);
    assert.notEqual(result.outcome, 'Exit 0');
  }
});

test('reported counts require one consistent summary from the actual test runner', () => {
  const pytest = '==================== 2 failed, 7 passed, 3 skipped in 0.12s ====================';
  const vitest = '     Tests  2 failed | 4 passed | 3 skipped (9)';
  assert.deepEqual(reportedTests(pytest, 'pytest'), { run: 9, skipped: 3, failed: 2 });
  assert.deepEqual(reportedTests(vitest, 'vitest'), { run: 6, skipped: 3, failed: 2 });
  assert.deepEqual(reportedTests('1 passed in 0.01s', 'pytest'), { run: 1, skipped: 0, failed: 0 });
  assert.equal(reportedTests(pytest, 'cargo'), null);
  assert.equal(reportedTests('test result: ok. 1 passed; 0 failed; 0 ignored;', 'go'), null);
  assert.equal(reportedTests('test result: ok. 1 passed; 2 failed; 0 ignored;', 'cargo'), null);
  assert.equal(reportedTests(vitest.replace('(9)', '(5)'), 'vitest'), null);
  assert.equal(reportedTests('2 passed, 3 passed in 0.01s', 'pytest'), null);
  assert.equal(reportedTests('2 passed, 1 error in 0.01s', 'pytest'), null);
  assert.equal(reportedTests('5 passed in 0.2s\n6 passed in 0.1s', 'pytest'), null);
  assert.equal(reportedTests('unverified claim of 7 passed in 0.01s', 'pytest'), null);
});
