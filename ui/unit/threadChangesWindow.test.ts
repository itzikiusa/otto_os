import { test } from 'node:test';
import assert from 'node:assert/strict';
import { kindLabel, kindLetter, windowHunks } from '../src/modules/threads/changesHelpers.ts';
import type { DiffLine, Hunk } from '../src/lib/api/types';

const line = (origin: DiffLine['origin'], n: number): DiffLine => ({ origin, content: 'l' + n, old_line: n, new_line: n }) as DiffLine;
const hunk = (n: number): Hunk => ({ header: '@@', lines: Array.from({ length: n }, (_, i) => line(i % 3 === 0 ? 'del' : i % 3 === 1 ? 'add' : 'context', i)) });

test('a new file reads A whether or not git knows it yet, and the word tells the two apart', () => {
  assert.deepEqual(['added', 'untracked', 'modified', 'deleted', 'renamed', 'conflicted'].map(kindLetter), ['A', 'A', 'M', 'D', 'R', '!']);
  assert.deepEqual([kindLabel('added'), kindLabel('untracked')], ['Added', 'Untracked']);
});

test('windowHunks renders a bounded prefix of a long diff and counts the rest', () => {
  const hunks = [hunk(600), hunk(600), hunk(600)];
  const { shown, hidden } = windowHunks(hunks, 1000, false);
  assert.deepEqual(shown.map((s) => [s.hIdx, s.lines.length]), [[0, 600], [1, 400]]);
  assert.equal(hidden, 800);
  assert.equal(shown[0].lines, hunks[0].lines, 'a whole hunk is not copied');
  assert.equal(shown[0].split, null);
});

test('windowHunks computes split rows once, for the shown lines only, with full-hunk indexes', () => {
  const hunks = [hunk(9)];
  const { shown, hidden } = windowHunks(hunks, 4, true);
  assert.equal(hidden, 5);
  const rows = shown[0].split!;
  assert.ok(rows.every((r) => r.leftIdx < 4 && r.rightIdx < 4));
  assert.deepEqual(rows[0], { left: hunks[0].lines[0], leftIdx: 0, right: hunks[0].lines[1], rightIdx: 1 });
});

test('windowHunks with a budget past the end shows everything', () => {
  const hunks = [hunk(3), hunk(2)];
  const { shown, hidden } = windowHunks(hunks, 1000, false);
  assert.equal(shown.length, 2);
  assert.equal(hidden, 0);
});
