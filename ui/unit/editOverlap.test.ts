import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { Session, Turn, TurnItem } from '../src/lib/api/types.ts';
import { addedRanges, EDIT_MINUTES, sharedEdits } from '../src/modules/agents/editOverlap.ts';

const now = Date.parse('2026-10-20T10:00:01Z');
const at = new Date(now - 1000).toISOString();
function row(id: string, extra: Partial<Session> = {}) {
  const session: Session = {
    id, title: id, workspace_id: 'release', cwd: '/src/main', status: 'idle', kind: 'agent',
    provider: 'claude', provider_session_id: null, connection_id: null, archived: false, created_by: 'owner',
    created_at: '2026-10-20T09:00:00Z', last_active_at: at, meta: {}, ...extra,
  };
  return { session, stale: false };
}
const a = row('a'), b = row('b'), r = row('runtime', { meta: { runtime: 'structured' } });
const patch = '@@ -18,4 +18,5 @@\n before\n-old\n+new\n+extra\n same\n end\n';
const turn = (path = './src/Version.ts', diff: string | null = patch, ok = true): Turn => ({
  id: 'turn', role: 'assistant', ts: at, duration_ms: null, model: null, reasoning_steps: 0, system: [],
  blocks: [{
    kind: 'tool_call', id: 'call', tool: 'edit', name: 'Edit', title: 'Edit version', input: { old_string: 'one', new_string: 'two' },
    result: { ok, bytes: 0, file_path: path, patch: diff, truncated: false, text: null, image_ids: [] },
  }],
});
const item: TurnItem = {
  id: 'change', ordinal: 1, turn_id: 't', type: 'file_change', status: 'completed', title: null,
  started_at: at, completed_at: at, updated_at: at, file_name: '/src/main/src/Version.ts', diff_str: '@@ -20 +20 @@\n-a\n+b',
};
const records = { transcript: () => [turn()], runtime: () => [item] };

test('a shared context line is not a changed range and separate hunks stay distinct', () => {
  assert.deepEqual(addedRanges(patch + '@@ -100 +101 @@\n-c\n+d\n'), [{ start: 19, end: 20 }, { start: 101, end: 101 }]);
  const report = sharedEdits([a, r], [], { ...records, runtime: () => [{ ...item, diff_str: '@@ -18 +18 @@\n-a\n+b' }] }, now);
  assert.equal(report.shared.length, 1);
  assert.equal(report.shared[0].range, null);
});

test('added lines need well formed, single-file patch coordinates', () => {
  for (const invalid of [undefined, '', '@@ -1 +1 @@\n-x', '@@ -2 +2 @@\n-y\n+z\n@@ unfinished', '@@ -5 +4,0 @@\n-gone',
    '@@ -0,0 +0 @@\n+bad', '+++ b/a\n' + patch + '+++ b/b\n' + patch]) assert.deepEqual(addedRanges(invalid), []);
  assert.deepEqual(addedRanges('@@ -0,0 +1 @@\n+new'), [{ start: 1, end: 1 }]);
});

test('mixed runtime and transcript records repeat and overlap once per file', () => {
  const { shared } = sharedEdits([a, r, b], [], { ...records, transcript: () => [turn(), turn()] }, now);
  assert.equal(shared.length, 1);
  assert.equal(shared[0].owners.length, 3);
  assert.equal(shared[0].path, '/src/main/src/Version.ts');
  assert.deepEqual(shared[0].range, { start: 19, end: 20 });
  assert.deepEqual(sharedEdits([a, r], [], records, now).shared[0].range, { start: 20, end: 20 });
});

test('the same provider session in two panes cannot warn about itself', () => {
  const rows = ['a', 'b'].map(id => row(id, { provider_session_id: 'one' }));
  assert.deepEqual(sharedEdits(rows, [], records, now).shared, []);
});

test('identical relative paths remain separate across repositories, worktrees and workspaces', () => {
  for (const extra of [{ cwd: '/src/alternate' }, { cwd: '/src/main-worktree' }, { workspace_id: 'second' },
    { meta: { nested_cwd: '/src/other' } }, { connection_id: 'remote' }]) {
    assert.equal(sharedEdits([a, row('b', extra)], [], records, now).shared.length, 0);
  }
  const roots = ['/src/main', '/src/main/linked'].map(path => ({ path, workspace_id: 'release' }));
  assert.equal(sharedEdits([a, row('b', { cwd: '/src/main/linked' })], roots, records, now).shared.length, 0);
});

test('known repo roots reconcile cwd paths within one checkout without guessing aliases', () => {
  const repos = [{ workspace_id: 'release', path: '/src/main' }];
  const nested = row('b', { cwd: '/src/main/src' });
  const report = sharedEdits([a, nested], repos, { transcript: id => [id === 'a' ? turn() : turn('Version.ts')] }, now);
  assert.equal(report.shared.length, 1);
  for (const path of ['../src/Version.ts', '~/src/Version.ts', '/src/main/src/version.ts', '/src/main2/src/Version.ts']) {
    assert.equal(sharedEdits([a, b], repos, { transcript: id => [id === 'a' ? turn() : turn(path)] }, now).shared.length, 0);
  }
});

test('expired, earlier-session and disconnected records stop contributing immediately', () => {
  for (const stale of [{ ...b, stale: true }, row('b', { archived: true }), row('b', { live: false }),
    row('b', { status: 'reconnectable' }), row('b', { status: 'exited' }), row('b', { created_at: new Date(now).toISOString() })]) {
    assert.deepEqual(sharedEdits([a, stale], [], records, now).shared, []);
  }
  assert.deepEqual(sharedEdits([a, r], [], records, now + EDIT_MINUTES * 60_000).shared, []);
  assert.deepEqual(sharedEdits([a, b], [], records, now - 2000).shared, []);
});

test('no inferred line numbers from old/new snippets, missing detail or a failed edit', () => {
  const noPatch = { ...records, transcript: () => [turn('src/Version.ts', null)] };
  assert.equal(sharedEdits([a, b], [], noPatch, now).shared[0].range, null);
  assert.equal(sharedEdits([a, r], [], { ...records, runtime: () => [{ ...item, detail_omitted: true }] }, now).shared[0].range, null);
  for (const runtime of [{ parent_item_id: 'agent' }, { status: 'running' as const }, { error: 'unavailable' }]) {
    assert.deepEqual(sharedEdits([a, r], [], { ...records, runtime: () => [{ ...item, ...runtime }] }, now).shared, []);
  }
  assert.deepEqual(sharedEdits([a, r], [], { ...records, transcript: () => [turn(undefined, patch, false)] }, now).shared, []);
  assert.equal(sharedEdits([a, b], [], {}, now).loaded, 0);
});
