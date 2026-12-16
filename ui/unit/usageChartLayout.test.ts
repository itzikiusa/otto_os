import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chartTicks } from '../src/modules/usage/chartTicks.ts';
import { componentFunctions } from './componentFunctions.ts';

for (const [file, name, width] of [
  ['DailyChart', 'showX', 'SVG_W'],
  ['ModelBreakdown', 'showX', 'W'],
] as const) {
  test(`${file} date labels stay at least 52 rendered pixels apart`, () => {
    for (const chartWidth of [260, 390, 700]) {
      const state = componentFunctions(new URL(`../src/modules/usage/${file}.svelte`, import.meta.url), [name], { [width]: chartWidth, AXIS_L: 52 });
      for (const days of [7, 30, 90]) {
        const visible = Array.from({ length: days }, (_, i) => i).filter(i => state[name](i, days));
        assert.ok(visible.length > 0);
        for (let i = 1; i < visible.length; i++) {
          const gap = (visible[i] - visible[i - 1]) * (chartWidth - 52) / days;
          assert.ok(gap >= 52, `${chartWidth}px / ${days} days: gap ${gap}`);
        }
      }
    }
  });
}

test('chart scales keep the peak in range with distinct labels for sparse windows', () => {
  assert.deepEqual(chartTicks(30.69, true), [0, 8, 16, 24, 32]);
  assert.deepEqual(chartTicks(0.004, true), [0, 0.01]);
  assert.deepEqual(chartTicks(1, false), [0, 1]);
  for (const peak of [0, 0.11, 3, 25, 98, 50_000_000]) {
    const ticks = chartTicks(peak, true);
    assert.ok(ticks.at(-1)! >= peak && ticks.length <= 5);
    assert.equal(new Set(ticks.map(t => t.toFixed(2))).size, ticks.length);
  }
});
