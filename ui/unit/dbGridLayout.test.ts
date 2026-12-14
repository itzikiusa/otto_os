import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// C-189: a table view's column layout persists per connection + db.table, the
// most recent LAYOUT_CAP tables only; saved names resolve onto the new result.
const { tableLayoutKey, readLayout, writeLayout, layoutState, layoutOf, LAYOUT_CAP } = loadSource(
  new URL('../src/modules/database/grid-layout.ts', import.meta.url), {}, { TextEncoder, TextDecoder, atob, btoa }, { relative: true },
);

function memStore(): Storage {
  const m = new Map<string, string>();
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) } as unknown as Storage;
}

test('the key names connection + db.table of a plain table view only', () => {
  assert.equal(tableLayoutKey('c1', 'SELECT * FROM shop.orders LIMIT 100', 'mysql', null), 'table:c1\u0001shop.orders');
  assert.equal(tableLayoutKey('c1', 'SELECT id, name FROM orders WHERE id > 3', 'mysql', 'db:shop/table:orders'), 'table:c1\u0001shop.orders');
  assert.equal(tableLayoutKey('c2', 'SELECT * FROM shop.orders', 'mysql', null), 'table:c2\u0001shop.orders', 'per connection');
  assert.equal(tableLayoutKey('c1', 'SELECT * FROM a JOIN b ON a.id = b.id', 'mysql', null), null);
  assert.equal(tableLayoutKey('c1', 'SELECT count(*) AS n FROM t', 'mysql', null), null);
  assert.equal(tableLayoutKey(null, 'SELECT * FROM t', 'mysql', null), null);
});

test('layouts merge per table and the least recent tables are evicted', () => {
  const s = memStore();
  writeLayout('table:a', { hidden: ['x'] }, s);
  writeLayout('table:a', { order: ['b', 'a'] }, s);
  assert.equal(JSON.stringify(readLayout('table:a', s)), JSON.stringify({ hidden: ['x'], order: ['b', 'a'] }));
  for (let i = 0; i < LAYOUT_CAP; i++) writeLayout(`table:t${i}`, { pinned: ['id'] }, s);
  assert.equal(readLayout('table:a', s), null, 'the oldest table is dropped past the cap');
  assert.equal(JSON.stringify(readLayout(`table:t${LAYOUT_CAP - 1}`, s)), JSON.stringify({ pinned: ['id'] }));
  writeLayout('table:t0', { hidden: [] }, s); // touching t0 makes it recent
  writeLayout('table:new', {}, s);
  assert.notEqual(readLayout('table:t0', s), null);
  assert.equal(readLayout('table:t1', s), null);
});

test('a saved layout resolves by name: known columns first, new ones appended, gone ones dropped', () => {
  const names = ['a', 'b', 'c', 'd'];
  const s = layoutState({ order: ['c', 'gone', 'a'], pinned: ['d', 'gone'], widths: { b: 20, gone: 9 } }, names);
  assert.equal(JSON.stringify(s), JSON.stringify({ order: [2, 0, 1, 3], pinned: [3], widths: { 1: 20 } }));
  assert.equal(JSON.stringify(layoutState(null, ['a', 'b'])), JSON.stringify({ order: [0, 1], pinned: [], widths: {} }));
  // Round trip: what the grid saves restores the same layout.
  assert.equal(JSON.stringify(layoutState(layoutOf(names, s.order, s.pinned, s.widths), names)), JSON.stringify(s));
});
