import { test } from 'node:test';
import assert from 'node:assert/strict';
import { selectionDetails } from '../src/lib/selectionInspector.ts';
import type { database } from '../src/lib/stores/database.svelte';
import type { K8sRow, PrSummary } from '../src/lib/api/types';
import type { IssueFull } from '../src/lib/api/types/product';

test('missing or mismatched selections never retain the previous action', () => {
  assert.equal(selectionDetails({ kind: 'thread', session: null }), null);
  assert.equal(selectionDetails({ kind: 'file', project: 'p', tab: null }), null);
  assert.equal(selectionDetails({ kind: 'pr', repo: 'one', number: 12, pr: { number: 9 } as PrSummary }), null);
  assert.equal(selectionDetails({ kind: 'issue', key: 'PL-1', issue: { key: 'PL-2' } as IssueFull }), null);
  assert.equal(selectionDetails({ kind: 'pod', cluster: 'test', pod: null }), null);
});

test('pod history distinguishes a reported zero from unavailable measurements', () => {
  const history = (restarts: number | null) => selectionDetails({ kind: 'pod', cluster: 'Test',
    pod: { name: 'worker', namespace: 'shop', restarts } as K8sRow,
  })?.history;
  assert.deepEqual(history(0), [['Created', null], ['Restarts', '0']]);
  assert.deepEqual(history(null), [['Created', null], ['Restarts', null]]);
});

test('only a matching, successful schema preview supplies table context', () => {
  const sql = 'SELECT * FROM "catalog"."orders"';
  const node = { id: 'schema:catalog/table:orders', label: 'orders', kind: 'table' };
  const tab = { name: 'orders', statement: sql, ran_statement: sql, running: false,
    result: { stats: { row_count: 0, duration_ms: 42 }, rows: [['fixture cell']] } };
  const db = {
    selectedConn: { name: 'Shop', kind: 'postgres', id: 'one' }, selectedConnId: 'one',
    mainTab: 'query', tab, tabs: [tab], childrenCache: new Map([['schema:catalog', [node]]]),
  };
  const read = () => selectionDetails({ kind: 'table', db: db as unknown as typeof database });
  const first = read();
  assert.deepEqual(first?.copy, ['table reference', '"catalog"."orders"']);
  assert.deepEqual(first?.history, [['Open preview', '0 rows · 42 ms']]);
  assert.doesNotMatch(JSON.stringify(first), /fixture cell|SELECT/);
  db.selectedConnId = 'two';
  assert.equal(read(), null);
  db.selectedConnId = 'one';
  tab.statement = sql + ' ORDER BY id';
  assert.equal(read(), null);
  tab.statement = sql;
  tab.running = true;
  assert.equal(read(), null);
  tab.running = false;
  node.id = 'schema:staging/table:orders';
  assert.equal(read(), null);
});

test('a file change updates the display without reading or retaining file contents', () => {
  const tab = { name: 'f', path: '/a/f', language: 'Go', readOnly: false, loading: false, error: null, dirty: true,
    get content(): never { throw new Error('unexpected content access'); } };
  const read = () => selectionDetails({ kind: 'file', project: 'Example', tab });
  assert.equal(read()?.facts.at(-1)?.[1], 'Unsaved changes');
  tab.dirty = false;
  tab.path = '/b/f';
  assert.deepEqual(read()?.copy, ['path', '/b/f']);
  assert.equal(read()?.facts.at(-1)?.[1], 'Saved');
});
