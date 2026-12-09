// G-568: the geometry check behind e2e/layout-sound.ts `expectLayoutSound`.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { layoutProblems, type ControlBox } from '../e2e/layout-sound.ts';

const box = (key: string, x: number, y: number, w = 30, h = 28, scrolls = false): ControlBox => ({ key, x, y, w, h, scrolls });

test('two overlapping controls are named; touching edges are not an overlap', () => {
  const p = layoutProblems([box('a', 0, 0), box('b', 20, 10), box('c', 30, 0)], 800, 600);
  assert.deepEqual(p, ['a overlaps b by 10×18 px', 'b overlaps c by 20×18 px']);
  assert.deepEqual(layoutProblems([box('a', 0, 0), box('b', 30.5, 0)], 800, 600), []);
});

test('a control past the viewport is fine only inside a scroll container', () => {
  assert.deepEqual(layoutProblems([box('off', 790, 0)], 800, 600), ['off lies outside the viewport and no container scrolls to it']);
  assert.deepEqual(layoutProblems([box('row', 0, 900, 30, 28, true)], 800, 600), []);
});

test('a control half clipped by its strip is sized by itself, placed by what shows', () => {
  const half: ControlBox = { ...box('tab', 0, 0, 10, 28), own: { w: 60, h: 28 } };
  assert.deepEqual(layoutProblems([half, box('next', 11, 0)], 800, 600), []);
  assert.deepEqual(layoutProblems([{ ...half, own: { w: 4, h: 19 } }], 800, 600), ['tab is 4×19 px (min 24)']);
});

test('small targets are reported against the minimum size', () => {
  assert.deepEqual(layoutProblems([box('tiny', 0, 0, 16, 16)], 800, 600), ['tiny is 16×16 px (min 24)']);
  assert.deepEqual(layoutProblems([box('ok', 0, 0, 30, 28)], 800, 600, 44), ['ok is 30×28 px (min 44)']);
});
