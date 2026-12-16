// Usage limits by model group (modules/usage/limitsText.ts): one exhausted
// model group (Antigravity's "Claude and GPT models") must not read as a
// blanket "Limit reached" while another group (Gemini) still has quota —
// on the Remaining card's banner, the status meter and its breakdown.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { limitGroups, limitSummary, limitsBreakdown, providerMeter, windowGroup } from '../src/modules/usage/limitsText.ts';
import type { AccountLimits, WindowLimit } from '../src/lib/api/types/usage-limits.ts';

const MIN = 60_000;
const HOUR = 60 * MIN;
const NOW = Date.parse('2026-12-04T12:00:00Z');
const iso = (t: number) => new Date(t).toISOString();

function win(id: string, name: string, left: number, minutes: number, resetIn = 3 * HOUR): WindowLimit {
  return {
    id,
    name,
    window_minutes: minutes,
    used_percent: 100 - left,
    left_percent: left,
    resets_at: iso(NOW + resetIn),
    reset_since_snapshot: false,
    active: true,
  };
}

function acct(provider: string, windows: WindowLimit[], over: Partial<AccountLimits> = {}): AccountLimits {
  return {
    key: `${provider}:default`,
    provider,
    account_id: null,
    label: `Default ${provider} login`,
    source: 'default',
    status: 'ok',
    reason: null,
    plan: null,
    taken_at: iso(NOW - MIN),
    windows,
    credits: null,
    limit_reached: windows.some((w) => w.left_percent === 0) ? 'limit' : null,
    ...over,
  };
}

// The screenshot: Gemini still has quota, Claude and GPT's 5-hour window is spent.
const agyPartial = acct('agy', [
  win('gemini-weekly', 'Gemini Models · Weekly', 18, 10080, 3 * 24 * HOUR),
  win('gemini-5h', 'Gemini Models · 5-hour', 98, 300),
  win('3p-weekly', 'Claude and GPT models · Weekly', 50, 10080, 3 * 24 * HOUR),
  win('3p-5h', 'Claude and GPT models · 5-hour', 0, 300, 2 * HOUR + 34 * MIN),
]);

test('windows group by model family, whichever side of " · " it is on', () => {
  assert.equal(windowGroup({ name: 'Gemini Models · 5-hour' }), 'Gemini Models');
  assert.equal(windowGroup({ name: 'Codex Spark · Weekly' }), 'Codex Spark');
  assert.equal(windowGroup({ name: 'Weekly · Opus' }), 'Opus');
  assert.equal(windowGroup({ name: '5-hour' }), '');
  assert.deepEqual(
    limitGroups(agyPartial, NOW).map((g) => [g.name, g.exhausted, g.left]),
    [
      ['Gemini Models', false, '18% weekly, 98% 5h'],
      ['Claude and GPT models', true, '50% weekly, 0% 5h'],
    ],
  );
});

test('some groups spent, others with quota: a partial banner naming both', () => {
  const s = limitSummary(agyPartial, false, NOW);
  assert.equal(s.kind, 'partial');
  assert.equal(
    s.text,
    'Limit reached for Claude and GPT models (resets in 2 h 34 min) — Gemini Models (18% weekly, 98% 5h) still available.',
  );
  assert.doesNotMatch(s.text, /new turns wait/);
});

test('every group spent: the blanket "Limit reached" with the soonest reset', () => {
  const all = acct('agy', [win('g', 'Gemini Models · 5-hour', 0, 300, HOUR), win('c', 'Claude and GPT models · 5-hour', 0, 300, 2 * HOUR)]);
  const s = limitSummary(all, false, NOW);
  assert.equal(s.kind, 'full');
  assert.equal(s.text, 'Limit reached — new turns wait for the reset (resets in 1 h).');
  assert.equal(limitSummary(acct('agy', [...all.windows].reverse()), false, NOW).text, s.text);
});

test('a group has to wait for all exhausted windows, and a global limit applies to every group', () => {
  const weekly = win('secondary', 'Weekly', 0, 10080, 48 * HOUR);
  const primary = win('primary', '5-hour', 0, 300, HOUR);
  const spark = win('spark:primary', 'Codex Spark · 5-hour', 0, 300, HOUR);
  assert.match(limitSummary(acct('codex', [primary, weekly]), false, NOW).text, /resets in 2 d/);
  assert.match(limitSummary(acct('codex', [spark, weekly]), false, NOW).text, /resets in 2 d/);
  const unknown = { ...weekly, resets_at: null };
  assert.doesNotMatch(limitSummary(acct('codex', [primary, unknown]), false, NOW).text, /resets in/);
});

test('the main group spent blocks every model even when a model bucket has quota', () => {
  const codex = acct('codex', [win('primary', '5-hour', 0, 300, HOUR), win('spark:primary', 'Codex Spark · 5-hour', 70, 300)]);
  assert.equal(limitSummary(codex, false, NOW).kind, 'full');
  // Only the model bucket spent: partial; the main limits still run the rest.
  const spark = acct('codex', [win('primary', '5-hour', 40, 300), win('spark:primary', 'Codex Spark · 5-hour', 0, 300, HOUR)]);
  const s = limitSummary(spark, false, NOW);
  assert.equal(s.kind, 'partial');
  assert.match(s.text, /^Limit reached for Codex Spark \(resets in 1 h\) — All models \(40% 5h\) still available\.$/);
});

test('no limit flag, or the spent window already reset: no banner', () => {
  assert.equal(limitSummary(acct('agy', [win('g', 'Gemini Models · 5-hour', 40, 300)]), false, NOW).kind, 'none');
  const reset = acct('agy', [win('g', 'Gemini Models · 5-hour', 0, 300, -MIN), win('c', 'Claude and GPT models · 5-hour', 50, 300)]);
  assert.equal(limitSummary(reset, false, NOW).kind, 'none');
});

test('a limit flag with no spent window (older CLIs) still reads as full', () => {
  const s = limitSummary(acct('codex', [win('primary', '5-hour', 30, 300)], { limit_reached: 'usage_limit' }), false, NOW);
  assert.equal(s.kind, 'full');
});

test('the meter on a partial limit shows a window that can still run, tagged partial', () => {
  const m = providerMeter([agyPartial], 'agy', 1800, NOW)!;
  assert.equal(m.partial, true);
  assert.deepEqual(m.atLimit, ['Claude and GPT models']);
  // Tightest Gemini window: weekly at 82% used — never the blanket 100%.
  assert.equal(m.used, 82);
  assert.equal(m.short, '7d');
  assert.equal(m.tone, 'warning');
  assert.ok(m.lines.some((l) => l.startsWith('Limit reached for Claude and GPT models')));
});

test('the meter on a full limit still reads 100% in danger', () => {
  const all = acct('agy', [win('g', 'Gemini Models · 5-hour', 0, 300), win('c', 'Claude and GPT models · 5-hour', 0, 300)]);
  const m = providerMeter([all], 'agy', 1800, NOW)!;
  assert.deepEqual([m.partial, m.used, m.tone], [false, 100, 'danger']);
});

test('the breakdown splits every provider and model group into at limit / available', () => {
  const codex = acct('codex', [win('primary', '5-hour', 60, 300), win('secondary', 'Weekly', 75, 10080)]);
  const claudeFull = acct('claude', [win('five_hour', '5-hour', 0, 300, 40 * MIN), win('seven_day', 'Weekly', 30, 10080)]);
  const old = acct('grok', [win('subscription', 'Monthly', 10, 43200)], { taken_at: iso(NOW - 5 * HOUR) });
  const b = limitsBreakdown([agyPartial, codex, claudeFull, old], 1800, NOW);
  assert.deepEqual(b.atLimit, [
    { who: 'Antigravity · Claude and GPT models', detail: '5h at limit (resets in 2 h 34 min) · 50% weekly' },
    { who: 'Claude', detail: '5h at limit (resets in 40 min) · 30% weekly' },
  ]);
  assert.deepEqual(b.available, [
    { who: 'Antigravity · Gemini Models', detail: '18% weekly, 98% 5h' },
    { who: 'Codex', detail: '60% 5h, 75% weekly' },
  ]);
  assert.deepEqual(b.stale, [
    { who: 'Grok', detail: '10% 30d · 5 h ago' },
  ]);
});

test('two logins of one provider are told apart by their label', () => {
  const a = acct('codex', [win('primary', '5-hour', 60, 300)]);
  const b = acct('codex', [win('primary', '5-hour', 20, 300)], { key: 'codex:work', label: 'Work', source: 'account' });
  assert.deepEqual(
    limitsBreakdown([a, b], 1800, NOW).available.map((e) => e.who),
    ['Codex Default codex login', 'Codex Work'],
  );
});

test('a stale partial limit reports the known block without presenting old percentages as available', () => {
  const summary = limitSummary(agyPartial, true, NOW);
  assert.equal(summary.kind, 'partial');
  assert.match(summary.text, /Claude and GPT models/);
  assert.doesNotMatch(summary.text, /%|still available/);
});

test('an exhausted plan using credits still explains why turns continue when the CLI omits the balance', () => {
  const row = acct('codex', [win('primary', 'Weekly', 0, 10080)], {
    credits: { has_credits: true, unlimited: false, balance: null },
  });
  const meter = providerMeter([row], 'codex', 1800, NOW)!;
  assert.ok(meter.lines.some(line => line.includes('now using credits')));
  assert.ok(meter.lines.every(Boolean));
});

test('a reset model group is not proof that the model still has quota', () => {
  const row = acct('agy', [
    win('spent', 'Claude and GPT models · 5-hour', 0, 300),
    { ...win('other', 'Gemini Models · Weekly', 85, 10080), reset_since_snapshot: true, used_percent: null, left_percent: null },
  ]);
  const summary = limitSummary(row, false, NOW);
  assert.match(summary.text, /Claude and GPT/);
  assert.doesNotMatch(summary.text, /still available|new turns wait/);
  assert.equal(summary.available.length, 0);
});

test('available credit-backed logins explain why a zero plan allowance is still usable', () => {
  const row = acct('codex', [win('secondary', 'Weekly', 0, 10080)], {
    credits: { has_credits: true, unlimited: false, balance: '50' },
  });
  const b = limitsBreakdown([row], 1800, NOW);
  assert.equal(b.atLimit.length, 0);
  assert.match(b.available[0].detail, /credits/i);
});

test('a fraction of one percent remaining never reads as 0% left or a 100% used meter', () => {
  const row = acct('agy', [win('left', 'Gemini Models · Weekly', 0.4, 10080), win('spent', 'Claude and GPT models · Weekly', 0, 10080)]);
  const meter = providerMeter([row], 'agy', 1800, NOW)!;
  assert.ok(meter.used < 100);
  assert.match(meter.lines.join(' '), /<1% left/);
  assert.match(limitsBreakdown([row], 1800, NOW).available[0].detail, /<1% weekly/);
});
