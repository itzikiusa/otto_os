import { test } from 'node:test';
import assert from 'node:assert/strict';
import { planFill, seriesAt, uuidV7 } from '../src/modules/database/grid-fill.ts';

test('series: zero padding, decimals, dates across a month end', () => {
  assert.equal(seriesAt('001', '002', 2), '003');
  assert.equal(seriesAt('9', null, 1), '10');
  assert.equal(seriesAt('1.50', '1.75', 2), '2.00');
  assert.equal(seriesAt('10', '7', 4), '-2');
  assert.equal(seriesAt('2026-01-31', null, 1), '2026-02-01');
  assert.equal(seriesAt('2026-01-30', '2026-01-31', 2), '2026-02-01');
  assert.equal(seriesAt('2026-02-27 10:00:00', null, 2), '2026-03-01 10:00:00');
  assert.equal(seriesAt('abc', null, 1), null);
  assert.equal(seriesAt('1', 'abc', 1), null);
});

const cells = (n: number, colIdx = 1) => Array.from({ length: n }, (_, rowIdx) => ({ rowIdx, colIdx }));
test('copy fills every cell below the first; NULL copies as NULL', () => {
  const v = ['x', 'a', 'b'];
  assert.deepEqual(planFill('copy', cells(3), (c) => v[c.rowIdx]).map((c) => c.value), ['x', 'x']);
  assert.deepEqual(planFill('copy', cells(2), () => null).map((c) => c.value), [null]);
});
test('series continues two seeds, else steps the first by one; text repeats', () => {
  const v = ['001', '002', 'q', 'q'];
  assert.deepEqual(planFill('series', cells(4), (c) => v[c.rowIdx]).map((c) => [c.rowIdx, c.value]), [[2, '003'], [3, '004']]);
  const w = ['5', 'zz', '', ''];
  assert.deepEqual(planFill('series', cells(4), (c) => w[c.rowIdx]).map((c) => c.value), ['6', '7', '8']);
  assert.deepEqual(planFill('series', cells(3), () => 'txt').map((c) => c.value), ['txt', 'txt']);
});
test('sequence over 5 cells numbers each column 1..N', () => {
  assert.deepEqual(planFill('seq', cells(5), () => null).map((c) => c.value), ['1', '2', '3', '4', '5']);
  const two = [...cells(2, 1), ...cells(2, 3)];
  assert.deepEqual(planFill('seq', two, () => null).map((c) => `${c.colIdx}:${c.value}`), ['1:1', '1:2', '3:1', '3:2']);
});
test('UUID v7: version / variant bits and monotonic within one millisecond', () => {
  const now = new Date(1_765_000_000_000);
  const ids = planFill('uuid7', cells(5000), () => null, now).map((c) => c.value as string);
  for (const id of ids.slice(0, 3)) assert.match(id, /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  assert.deepEqual([...ids].sort(), ids, 'sorted order = generation order');
  assert.equal(uuidV7(0x0123456789ab, 1, new Uint8Array(8)).slice(0, 18), '01234567-89ab-7001');
  const v4 = planFill('uuid4', cells(2), () => null).map((c) => c.value as string);
  assert.match(v4[0], /^[0-9a-f-]{36}$/);
  assert.notEqual(v4[0], v4[1]);
});
test('now: one local timestamp for every cell', () => {
  const now = new Date(2026, 11, 8, 9, 5, 7);
  assert.deepEqual(planFill('now', cells(2), () => null, now).map((c) => c.value), ['2026-12-08 09:05:07', '2026-12-08 09:05:07']);
});
