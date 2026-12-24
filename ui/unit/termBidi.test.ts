import test from 'node:test';
import assert from 'node:assert/strict';
import { columnAt, rtlBase, selectionBoxes, type CellBox } from '../src/lib/components/termBidi.ts';

// Columns 0-2 are Hebrew, drawn from x=60 leftwards; columns 3-5 are "abc"
// inside the right-to-left row, drawn left to right at x=0..30:
//   x:    0  10 20 30 40 50 60
//   col:   3  4  5  2  1  0
const MIXED: CellBox[] = [
  { col: 0, width: 1, left: 50, right: 60 },
  { col: 1, width: 1, left: 40, right: 50 },
  { col: 2, width: 1, left: 30, right: 40 },
  { col: 3, width: 1, left: 0, right: 10 },
  { col: 4, width: 1, left: 10, right: 20 },
  { col: 5, width: 1, left: 20, right: 30 },
];

test('the first letter decides the direction of a row', () => {
  assert.equal(rtlBase('  ▎ אין test'), true);
  assert.equal(rtlBase('  1. test אין'), false);
  assert.equal(rtlBase('مرحبا'), true);
  assert.equal(rtlBase('│ 12 │'), false);
});

test('a point maps to the character drawn there', () => {
  assert.equal(columnAt(MIXED, 55, true, false), 1);
  assert.equal(columnAt(MIXED, 32, true, false), 3);
  assert.equal(columnAt(MIXED, 5, true, false), 4);
  assert.equal(columnAt(MIXED, 25, true, false), 6);
});

test('a selection edge goes to the nearest side of the character, in its own direction', () => {
  // Right half of a Hebrew letter is its start, the left half its end.
  assert.equal(columnAt(MIXED, 58, true, true), 1);
  assert.equal(columnAt(MIXED, 52, true, true), 2);
  // For an English letter it is the other way round.
  assert.equal(columnAt(MIXED, 12, true, true), 5);
  assert.equal(columnAt(MIXED, 18, true, true), 6);
});

test('beside the text is the start of the row on one side and its end on the other', () => {
  assert.equal(columnAt(MIXED, 100, true, true), 1);
  assert.equal(columnAt(MIXED, -20, true, true), 7);
  assert.equal(columnAt(MIXED, 100, false, true), 7);
  assert.equal(columnAt(MIXED, -20, false, true), 1);
  assert.equal(columnAt([], 10, true, true), 1);
});

test('selected cells become boxes where they are drawn, joined where they touch', () => {
  assert.deepEqual(selectionBoxes(MIXED, 0, 2), [{ left: 40, right: 60 }]);
  assert.deepEqual(selectionBoxes(MIXED, 1, 4), [{ left: 0, right: 10 }, { left: 30, right: 50 }]);
  assert.deepEqual(selectionBoxes(MIXED, 0, 80), [{ left: 0, right: 60 }]);
  assert.deepEqual(selectionBoxes(MIXED, 6, 80), []);
});
