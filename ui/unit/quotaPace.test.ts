import { test } from 'node:test';
import assert from 'node:assert/strict';
import { initialBudget, reserveOutlook } from '../src/modules/usage/unattendedBudget.ts';
import { providerMeter, windowText } from '../src/modules/usage/limitsText.ts';
import type { AccountLimits } from '../src/lib/api/types/usage-limits';

const now = Date.parse('2030-02-01T13:30:00Z');
const iso = (m: number) => new Date(now + m * 60_000).toISOString();
const pace = { since: iso(-10), points_per_hour: 12, slow: 6, fast: 18, samples: 3 };
const w = { id: 'primary', name: '5-hour', active: true, observed_at: iso(0), resets_at: iso(120),
  reset_since_snapshot: false, used_percent: 68, left_percent: 32, window_minutes: 300, pace };
const account: AccountLimits = { key: 'codex:account:work', account_id: 'work', provider: 'codex', label: 'Work',
  source: 'account', status: 'ok', windows: [w], taken_at: iso(0), plan: 'pro', reason: null,
  limit_reached: null, credits: null };

test('Threads opened first and Usage show the same recent pace, range and reset risk', () => {
  const thread = providerMeter([account], 'codex', 1800, now, 'work');
  const usage = windowText(w, false, iso(0), now);
  assert.equal(thread?.lines[1], '5-hour: ' + usage);
  assert.match(usage, /12 points\/h over 10 min · Est. 0–20% left at reset · May run out/);
  assert.doesNotMatch(windowText(w, true, iso(0), now), /points\/h/);
  assert.doesNotMatch(windowText({ ...w, active: false }, false, iso(0), now), /points\/h/);
  assert.equal(providerMeter([account], 'codex', 1800, now, 'personal'), null);
  assert.equal(providerMeter([account], 'codex', 1800, now + 1_801_000, 'work'), null);
});

test('an old model bucket never supplies a rate or outranks a fresh primary window', () => {
  const old = { ...w, id: 'spark:primary', observed_at: iso(-31), name: 'Spark · 5-hour', used_percent: 98, left_percent: 2 };
  const thread = providerMeter([{ ...account, windows: [w, old] }], 'codex', 1800, now, 'work');
  assert.equal(thread?.used, 68);
  assert.match(thread!.lines.at(-1)!, /was 2% left 31 min ago/);
  assert.doesNotMatch(thread!.lines.at(-1)!, /points\/h/);
});

test('past resets on the client or daemon hide every percentage until an observed replacement', () => {
  for (const reset of [{ ...w, resets_at: iso(0) }, { ...w, reset_since_snapshot: true, left_percent: null }]) {
    const text = windowText(reset, false, iso(-1), now);
    assert.match(text, /awaiting refresh · Reported reset .+ · Last observed .+/);
    assert.doesNotMatch(text, /%|points\/h/);
  }
  assert.match(windowText({ ...w, pace: undefined }, false, iso(0), now), /^32% left · resets in 2 h$/);
});

test('unattended work compares matching observations only, clipping the estimate at reset', () => {
  const c = { ...initialBudget(), login: account.key, window: 'primary', reserve_percent: 25 };
  const row = { ...w, login: account.key, current: true, window: w.id, label: account.label };
  const other = { ...row, login: 'another', resets_at: iso(5), left_percent: 99 };
  assert.match(reserveOutlook(c, [other, row], iso(0)), /23% left in 30 min · reserve at risk/);
  assert.match(reserveOutlook(c, [{ ...row, resets_at: iso(5) }], iso(0)), /30.5% left by reset · 5.5 points above/);
  assert.match(reserveOutlook(c, [other], iso(0)), /Hold new starts/);
  assert.match(reserveOutlook(c, [row], iso(30)), /Hold new starts/);
  assert.match(reserveOutlook(c, [{ ...row, pace: undefined }], iso(0)), /Pace unavailable/);
});
