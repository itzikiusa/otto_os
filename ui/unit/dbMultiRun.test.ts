import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// "Run on…" multi-target helpers (src/modules/database/multi-run.ts): value
// lists, target fan-out, the typed-confirmation phrase and the summary line.

const mr = loadSource(new URL('../src/modules/database/multi-run.ts', import.meta.url), {});
const plain = (v: unknown): unknown => JSON.parse(JSON.stringify(v));

test('value lists split by line when multi-line, else by comma', () => {
  assert.deepEqual(plain(mr.parseValues('1, 2,3')), ['1', '2', '3']);
  assert.deepEqual(plain(mr.parseValues('a,b\nc\n\n')), ['a,b', 'c']);
  assert.deepEqual(plain(mr.parseValues('   ')), []);
});

test('scope options come from database / schema / keyspace roots', () => {
  const root = [
    { id: 'db:shop', label: 'shop', kind: 'database', has_children: true },
    { id: 'kdb:3', label: 'db3', kind: 'keyspace', has_children: true },
    { id: 'x', label: 'x', kind: 'folder', has_children: true },
  ];
  assert.deepEqual(plain(mr.scopeOptions(root)), [
    { value: 'shop', label: 'shop' },
    { value: 'kdb:3', label: 'db3' },
  ]);
});

test('targets fan out per picked scope; no scope = the default database', () => {
  const targets = mr.buildTargets(
    ['stg', 'prod', 'unpicked'],
    { stg: ['a', 'b'], prod: [] },
    { mode: 'auto' },
    { [mr.targetKey('stg', 'b')]: { mode: 'custom', name: ' main ' } },
  );
  assert.deepEqual(plain(targets), [
    { connection_id: 'stg', node: 'a', cluster_mode: 'auto' },
    { connection_id: 'stg', node: 'b', cluster_mode: 'custom', cluster_name: 'main' },
    { connection_id: 'prod', node: null, cluster_mode: 'auto' },
  ]);
});

test('the confirm phrase is the connection name for one guarded connection, else RUN n', () => {
  const target = (name: string) => ({ connection_name: name });
  const run = (t: number, needs: boolean) => ({ target: t, needs_confirm: needs });
  const one = { targets: [target('ch-prod'), target('ch-stg')], runs: [run(0, true), run(0, true), run(1, false)] };
  assert.equal(mr.confirmPhrase(one), 'ch-prod');
  const two = { targets: [target('a'), target('b')], runs: [run(0, true), run(1, true), run(1, true)] };
  assert.equal(mr.confirmPhrase(two), 'RUN 3');
  assert.ok(mr.phraseMatches('  run 3 ', 'RUN 3'));
  assert.ok(!mr.phraseMatches('run 2', 'RUN 3'));
});

test('summary omits zero counts', () => {
  const s = { total: 6, ok: 3, failed: 1, running: 0, pending: 2, skipped: 0, cancelled: 0 };
  assert.equal(mr.summaryText(s), '3 ok · 1 failed · 2 pending');
  assert.equal(mr.summaryText({ ...s, ok: 0, failed: 0, pending: 0 }), '6 runs');
});

test('cluster lines explain the decision', () => {
  const base = { mode: 'auto', detected: null, candidates: [], database_engine: null, applied: null, note: null };
  assert.equal(mr.clusterLine({ ...base, source: 'macro', detected: 'main', applied: 'main' }), 'ON CLUSTER main (from the {cluster} macro)');
  assert.equal(mr.clusterLine({ ...base, source: 'not_cluster' }), 'Single node — no ON CLUSTER');
  assert.equal(
    mr.clusterLine({ ...base, source: 'replicated_database', database_engine: 'Replicated' }),
    'Replicated database — DDL replicates itself',
  );
  assert.equal(mr.clusterLine({ ...base, mode: 'off', source: 'not_needed' }), 'ON CLUSTER off');
});

test('Re-run failed selects only the targets a failed run went to (C-089)', () => {
  const targets = [
    { connection_id: 'a', node: null },
    { connection_id: 'b', node: 'shop' },
    { connection_id: 'b', node: 'crm' },
  ];
  const items = [
    { target: 0, status: 'ok' },
    { target: 1, status: 'failed' },
    { target: 1, status: 'failed' },
    { target: 2, status: 'skipped' },
  ];
  assert.deepEqual(plain(mr.failedTargets({ targets, items })), { order: ['b'], picks: { b: ['shop'] } });
  assert.deepEqual(plain(mr.buildTargets(['b'], { b: ['shop'] }, { mode: 'auto' }).map((t: any) => [t.connection_id, t.node])), [['b', 'shop']]);
  const def = mr.failedTargets({ targets, items: [{ target: 0, status: 'failed' }] });
  assert.deepEqual(plain(mr.buildTargets(def.order, def.picks, { mode: 'auto' }).map((t: any) => t.node)), [null], 'the default database stays the default');
});

test('saved target groups round-trip and drop deleted connections (C-101)', () => {
  const g = { name: 'stg', order: ['a', 'gone', 'b'], picks: { a: [], gone: ['x'], b: ['shop'] } };
  const saved = JSON.stringify(mr.withGroup(mr.withGroup([], { name: 'zeta', order: ['a'], picks: { a: [] } }), g));
  const back = mr.readGroups(saved);
  assert.deepEqual(plain(back.map((x: any) => x.name)), ['stg', 'zeta'], 'sorted by name');
  assert.deepEqual(plain(mr.liveGroup(back[0], new Set(['a', 'b']))), { order: ['a', 'b'], picks: { a: [], b: ['shop'] } });
  assert.deepEqual(plain(mr.liveGroup(back[0], new Set()).order), [], 'every member gone: nothing to run on');
  assert.equal(mr.withGroup(back, { ...g, order: ['a'] }).length, 2, 'saving under the same name replaces it');
  assert.equal(mr.readGroups('not json').length, 0);
  assert.equal(mr.readGroups('[{"name":1}]').length, 0);
  assert.equal(mr.groupsKey('w1'), 'otto_db_multirun_groups:w1');
});
