// New builder cards never land on a placed card (#167, C-484):
// builder/canvas-geometry.ts freeSlot.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const { CARD_W, cardH, freeSlot } = loadSource(new URL('../src/modules/database/builder/canvas-geometry.ts', import.meta.url), { './sql-builder': { OPS: {} } });

type Box = { x: number; y: number; h: number };
const overlaps = (a: Box, b: Box) => a.x < b.x + CARD_W && b.x < a.x + CARD_W && a.y < b.y + b.h && b.y < a.y + a.h;

for (const [name, cols] of [['tall cards (40 columns)', 40], ['short cards (3 columns)', 3], ['mixed heights', -1]] as const) {
  test(`8 cards in a row never overlap — ${name}`, () => {
    const placed: Box[] = [];
    for (let i = 0; i < 8; i++) {
      const n = cols === -1 ? [2, 30, 5, 14, 1, 40, 8, 3][i] : cols;
      const at = freeSlot(placed, { x: 0, y: 0 });
      placed.push({ ...at, h: cardH({ columns: Array.from({ length: n }, (_, k) => ({ name: `c${k}`, type: 'int' })) }) });
    }
    for (let i = 0; i < placed.length; i++)
      for (let j = i + 1; j < placed.length; j++) assert.ok(!overlaps(placed[i], placed[j]), `card ${i} overlaps card ${j}: ${JSON.stringify([placed[i], placed[j]])}`);
  });
}

test('slots start in the scrolled view and fill the first row first', () => {
  assert.deepEqual({ ...freeSlot([], { x: 500, y: 300 }) }, { x: 524, y: 320 });
  const a = freeSlot([], { x: 0, y: 0 });
  const b = freeSlot([{ ...a, h: cardH({ columns: null }) }]);
  assert.equal(b.y, a.y);
  assert.ok(b.x > a.x + CARD_W);
});
