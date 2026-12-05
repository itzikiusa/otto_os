// Multi-select rules shared by every list pane (lib/listSelection.ts):
// toggle, Shift-range over the visible order, select-all and pruning.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  EMPTY_SELECTION,
  allState,
  extendTo,
  prune,
  rangeIds,
  selectAll,
  selectionClick,
  toggleId,
} from '../src/lib/listSelection.ts';

const order = ['a', 'b', 'c', 'd', 'e'];
const ids = (s: { ids: ReadonlySet<string> }) => [...s.ids].sort();

test('rangeIds: inclusive in either direction; unknown ends fall back to the target', () => {
  assert.deepEqual(rangeIds(order, 'b', 'd'), ['b', 'c', 'd']);
  assert.deepEqual(rangeIds(order, 'd', 'b'), ['b', 'c', 'd']);
  assert.deepEqual(rangeIds(order, 'c', 'c'), ['c']);
  assert.deepEqual(rangeIds(order, null, 'c'), ['c']);
  assert.deepEqual(rangeIds(order, 'zz', 'c'), ['c']);
  assert.deepEqual(rangeIds(order, 'a', 'zz'), []);
});

test('a plain click toggles and moves the anchor', () => {
  let s = toggleId(EMPTY_SELECTION, 'b');
  assert.deepEqual(ids(s), ['b']);
  assert.equal(s.anchor, 'b');
  s = toggleId(s, 'b');
  assert.deepEqual(ids(s), []);
  assert.equal(s.anchor, 'b');
});

test('Shift extends from the anchor over the visible order and keeps the anchor', () => {
  let s = selectionClick(EMPTY_SELECTION, {}, 'b', order);
  s = selectionClick(s, { shiftKey: true }, 'd', order);
  assert.deepEqual(ids(s), ['b', 'c', 'd']);
  assert.equal(s.anchor, 'b');
  // A second Shift-click re-extends from the same anchor (reverse direction adds, never clears).
  s = selectionClick(s, { shiftKey: true }, 'a', order);
  assert.deepEqual(ids(s), ['a', 'b', 'c', 'd']);
  assert.equal(s.anchor, 'b');
});

test('⌘-click toggles one row without touching the rest', () => {
  let s = selectionClick(EMPTY_SELECTION, {}, 'a', order);
  s = selectionClick(s, { metaKey: true }, 'e', order);
  assert.deepEqual(ids(s), ['a', 'e']);
  s = selectionClick(s, { ctrlKey: true }, 'a', order);
  assert.deepEqual(ids(s), ['e']);
});

test('Shift with no anchor (or an anchor scrolled out of the order) selects just the row', () => {
  assert.deepEqual(ids(extendTo(EMPTY_SELECTION, 'c', order)), ['c']);
  const hidden = { ids: new Set(['x']), anchor: 'x' };
  const s = extendTo(hidden, 'c', order);
  assert.deepEqual(ids(s), ['c', 'x']);
  assert.equal(s.anchor, 'c');
});

test('select all, the header check state, and pruning deleted rows', () => {
  const all = selectAll(order);
  assert.equal(allState(all, order), 'all');
  assert.equal(allState(EMPTY_SELECTION, order), 'none');
  assert.equal(allState(toggleId(EMPTY_SELECTION, 'c'), order), 'some');
  assert.equal(allState(all, []), 'none');
  const pruned = prune({ ids: new Set(['a', 'b']), anchor: 'b' }, (id) => id !== 'b');
  assert.deepEqual(ids(pruned), ['a']);
  assert.equal(pruned.anchor, null);
  const same = { ids: new Set(['a']), anchor: 'a' };
  assert.equal(prune(same, () => true), same);
});
