import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ago, roughSpan, spanWords } from '../src/modules/workflows/runs/runTime.ts';

test('a measured time names its units and keeps the seconds of its minutes', () => {
  assert.deepEqual([0, 400, 8_000, 59_400].map(spanWords), ['0 s', '0.4 s', '8 s', '59 s']);
  assert.deepEqual([60_000, 112_000, 3_599_000].map(spanWords), ['1 min', '1 min 52 s', '59 min 59 s']);
  assert.deepEqual([3_600_000, 10_080_000].map(spanWords), ['1 h', '2 h 48 min']);
});

test('a time that goes on has no seconds after its first minute', () => {
  assert.deepEqual([-5, 18_000, 112_000, 10_080_000].map(roughSpan), ['0 s', '18 s', '1 min', '2 h 48 min']);
});

test('how long ago', () => {
  assert.deepEqual([5_000, 21 * 60_000, 25 * 3_600_000, 50 * 3_600_000].map(ago), ['just now', '21 min ago', '1 day ago', '2 days ago']);
});
