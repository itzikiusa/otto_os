import { test } from 'node:test';
import assert from 'node:assert/strict';
import { budgetHeadsUp, budgetMeter, budgetMode, monthOutlook } from '../src/modules/usage/usageOutlook.ts';
import { computeBudgetForecast, spendCoverage } from '../src/modules/usage/budgetForecast.ts';
import { componentFunctions } from './componentFunctions.ts';

const asOf = '2026-11-30';
const day = (n: number) => `2026-11-${String(n).padStart(2, '0')}`;
const row = { scope: 'workspace', key: 'Harbor', limit_usd: 100, spent_usd: 90.03, exceeded: false };
const workspace = { windowDays: 30, summaryWorkspaceId: row.key, asOf };

test('six missing dates pause a forecast, six confirmed zeroes restore it on backfill', () => {
  const payment = { day: asOf, cost_usd: 70 };
  const missing = [payment, { day: day(22), cost_usd: 200 }, { day: '2026-12-01', cost_usd: 500 }];
  const now = new Date('2026-11-30T12:00:00');
  const incomplete = monthOutlook(missing, 30, now)!;
  assert.equal(incomplete.completeDays, 1);
  assert.equal(incomplete.monthToDate, 270);
  const zeros = Array.from({ length: 6 }, (_, i) => ({ day: day(24 + i), cost_usd: 0 }));
  const complete = monthOutlook([...missing, ...zeros], 30, now)!;
  assert.equal(complete.completeDays, 7);
  assert.equal(complete.paceUsd, 10);
  const cap = { ...row, spent_usd: 70 };
  const partial = computeBudgetForecast(cap, { ...workspace, daily: [payment] })!;
  assert.equal(partial.daysUntilCap, null);
  assert.match(partial.label, /window average.*1 of 7 complete/);
  const filled = computeBudgetForecast(cap, { ...workspace, daily: [...zeros, payment] })!;
  assert.equal(filled.daysUntilCap, 3);
  assert.match(filled.label, /~3 days.*7 of 7 complete/);
});

test('coverage counts distinct valid observations in the anchored seven dates', () => {
  const coverage = spendCoverage([
    { day: day(24), cost_usd: 0 }, { day: day(26), cost_usd: NaN },
    { day: day(24), cost_usd: 0 }, { day: day(22), cost_usd: 60 },
    { day: day(31), cost_usd: 40 }, { day: day(30), cost_usd: 10 },
  ], asOf, 7);
  assert.deepEqual(coverage, { sum: 10, completeDays: 2, days: 7 });
});

test('the matching workspace reaches its rolling cap in three days, other spend never changes it', () => {
  const daily = Array.from({ length: 30 }, (_, i) => ({
    day: day(i + 1), workspace_id: row.key, cost_usd: i < 23 ? 2 : 6.29,
  }));
  const foreign = daily.map(d => ({ ...d, workspace_id: 'Other', cost_usd: 999 }));
  const measured = computeBudgetForecast(row, { ...workspace, daily: [...daily, ...foreign] })!;
  assert.equal(measured.tone, 'warn');
  assert.match(measured.label, /~3 days/);
  for (const opts of [{ ...workspace, daily: foreign }, { ...workspace, daily, summaryWorkspaceId: 'Other' }]) {
    const fallback = computeBudgetForecast(row, opts)!;
    assert.equal(fallback.daysUntilCap, null);
    assert.equal(fallback.tone, 'dim');
    assert.match(fallback.label, /30d window average.*0 of 7 complete/);
    assert.equal(fallback.dailyPaceUsd, row.spent_usd / workspace.windowDays);
  }
});

test('the provider forecast ignores unrelated accounts and does not promise an idle week on missing data', () => {
  const cap = { ...row, scope: 'provider', key: 'account-a' };
  const other = Array.from({ length: 7 }, (_, i) => ({ day: day(i + 24), cost_usd: 100, provider: 'account-b' }));
  const fc = computeBudgetForecast(cap, { ...workspace, dailyModels: [...other, { day: asOf, provider: cap.key, cost_usd: 0 }] })!;
  assert.match(fc.label, /unavailable.*1 of 7 complete/);
  assert.equal(fc.daysUntilCap, null);
  assert.equal(fc.tone, 'dim');
});

test('budget copy and meter agree at the exact threshold, including sub-tenth differences', () => {
  const status = (used_fraction: number, exceeded: boolean) => ({ ...row, used_fraction, exceeded, label: row.key });
  assert.equal(budgetMeter(status(0.996, false)).used, '99.6');
  assert.equal(budgetMeter(status(0.99999, false)).used, '<100');
  assert.equal(budgetMeter(status(1, true)).over, 'cap reached');
  assert.equal(budgetMeter(status(1.00001, true)).over, '<0.1% over');
  assert.equal(budgetMeter(status(1.2, true)).over, '20% over');
  for (const [enforce, block_on_exceed, mode] of [[false, true, 'Tracking only'], [true, false, 'Warn only'], [true, true, 'Blocks new work at the cap']] as const) {
    const label = budgetMode({ enforce, block_on_exceed });
    assert.equal(label, mode);
    const [line] = budgetHeadsUp([status(0.996, false)], r => r.key, label);
    assert.equal(line.text, `Harbor budget 99.6 % used · ${mode}`);
    assert.equal(line.over, false);
  }
});

test('dismissing the displayed crossing survives a remount without hiding a new crossing', () => {
  const bus = { tick: 5, dismissed: 0 };
  const page = componentFunctions(new URL('../src/modules/usage/UsagePage.svelte', import.meta.url), ['dismissBudgetAlert'],
    { budgetBus: bus, focusAppContent() {} });
  page.dismissBudgetAlert();
  assert.equal(bus.dismissed, 5);
  bus.tick++;
  assert.ok(bus.tick > bus.dismissed);
});

test('aging estimates preserve explicit zeroes among dates preceding the complete week', () => {
  const daily = Array.from({ length: 7 }, (_, i) => ({ day: day(i + 24), cost_usd: 10 }));
  const fc = computeBudgetForecast({ ...row, spent_usd: 90 }, {
    ...workspace, daily: [{ day: day(1), cost_usd: 0 }, ...daily],
  })!;
  assert.equal(fc.daysUntilCap, 1);
});

test('partial prices and activity alone never count as confirmed zero days', () => {
  const daily = Array.from({ length: 7 }, (_, i) => ({ day: day(i + 24), cost_usd: i ? 0 : 70, price_bases: ['recorded'] }));
  assert.equal(spendCoverage(daily, asOf, 7).completeDays, 7);
  for (const price_bases of [[], ['unknown'], ['recorded', 'unknown']]) {
    const mixed = [...daily, { day: asOf, cost_usd: 0, price_bases }];
    const coverage = spendCoverage(mixed, asOf, 7);
    assert.equal(coverage.completeDays, 6);
    assert.equal(coverage.sum, 70);
    assert.equal(computeBudgetForecast(row, { ...workspace, daily: mixed })!.daysUntilCap, null);
  }
});
