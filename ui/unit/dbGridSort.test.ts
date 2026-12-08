import { test } from 'node:test';
import assert from 'node:assert/strict';
import { sortView, toggleThen } from '../src/modules/database/grid-sort.ts';

const rows = (data: unknown[][]) => data.map((row, idx) => ({ row, idx }));
const ids = (v: { idx: number }[]) => v.map((r) => r.idx);

test('two keys: status, then newest first; NULLs last per key', () => {
  const base = rows([['b', 1], ['a', 2], ['b', 3], ['a', null], [null, 9], ['a', 5]]);
  assert.deepEqual(ids(sortView(base, [{ col: 0, dir: 'asc' }, { col: 1, dir: 'desc' }])), [5, 1, 3, 2, 0, 4]);
  assert.deepEqual(ids(sortView(base, [{ col: 0, dir: 'desc' }])), [0, 2, 1, 3, 5, 4], 'one key: stable ties, NULL last');
});
test('three keys and exact 64-bit ties', () => {
  const base = rows([[1, 'x', '9007199254740993'], [1, 'x', '9007199254740992'], [0, 'y', '1']]);
  assert.deepEqual(ids(sortView(base, [{ col: 0, dir: 'asc' }, { col: 1, dir: 'asc' }, { col: 2, dir: 'asc' }])), [2, 1, 0]);
});
test('Shift+click adds, flips, then drops a secondary key', () => {
  let t = toggleThen([], 2);
  assert.deepEqual(t, [{ col: 2, dir: 'asc' }]);
  t = toggleThen(toggleThen(t, 4), 2);
  assert.deepEqual(t, [{ col: 2, dir: 'desc' }, { col: 4, dir: 'asc' }]);
  assert.deepEqual(toggleThen(t, 2), [{ col: 4, dir: 'asc' }]);
});
