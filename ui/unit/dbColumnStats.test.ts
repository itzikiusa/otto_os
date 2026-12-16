import { test } from 'node:test';
import assert from 'node:assert/strict';
import { columnStats } from '../src/modules/database/column-stats.ts';

function summary(values: unknown[]): Promise<string> {
  return new Promise((resolve) => {
    columnStats(values.map((v) => ({ row: [null, v] })), 1, resolve);
  });
}

test('column totals include the tail past 25,000 without publishing a partial sum', async () => {
  const values = Array(25_000).fill(0);
  values.push('25001');
  assert.equal(await summary(values), `sum ${(25_001).toLocaleString()} · avg 1 · 2 distinct`);
});

test('late text changes the statistic and nulls stay out of the count', async () => {
  const values = Array(25_000).fill(null);
  values[0] = 1;
  values.push('n/a');
  assert.equal(await summary(values), '2 non-null · 2 distinct');
  assert.equal(await summary([]), '0 non-null · 0 distinct');
});

test('switching columns cancels a pending summary', async () => {
  let published = false;
  const cancel = columnStats(Array(25_001).fill({ row: [1] }), 0, () => { published = true; });
  cancel();
  await summary(Array(25_001).fill(1));
  assert.equal(published, false);
});
