// A usage limit as a state with a next step (runtime/usageLimit.ts + turnFailure.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { resetFromLimits, resetFromText } from '../src/modules/threads/runtime/usageLimit.ts';
import { failureCause } from '../src/modules/threads/runtime/turnFailure.ts';

const NOW = new Date(2026, 10, 23, 12, 0, 0).getTime(); // 12:00 local

test('each provider’s limit error is recognised', () => {
  for (const f of [
    { class: 'provider_error', code: 'usageLimitExceeded', message: 'You have reached your usage limit.' }, // Codex, structured
    { class: 'provider_error', message: 'Claude AI usage limit reached|1763906400' },
    { class: 'provider_error', message: '5-hour limit reached ∙ resets 3pm' },
    { class: 'provider_error', message: "You've hit your weekly limit · resets Dec 28, 10am (Asia/Jerusalem)" },
    { class: 'provider_error', message: "You've hit your usage limit. Upgrade to Pro or try again in 2 hours 5 minutes." },
    { class: 'provider_error', message: 'Quota exceeded for quota metric \'Gemini 2.5 Pro Requests\' (RESOURCE_EXHAUSTED). Please retry in 41.2s.' },
    { class: 'provider_error', message: '429 Too Many Requests: rate limit exceeded' },
  ]) assert.equal(failureCause(f), 'usage_limit', f.message);
  assert.equal(failureCause({ class: 'provider_error', message: 'Model overloaded' }), 'provider');
});

test('the reset time from the provider’s own words', () => {
  assert.equal(resetFromText('Claude AI usage limit reached|1763906400', NOW), 1763906400_000);
  assert.equal(resetFromText('5-hour limit reached ∙ resets 3pm', NOW), new Date(2026, 10, 23, 15, 0).getTime());
  assert.equal(resetFromText('limit reached, resets at 09:30', NOW), new Date(2026, 10, 24, 9, 30).getTime(), 'past today: tomorrow');
  assert.equal(resetFromText('try again in 2 hours 5 minutes', NOW), NOW + 2 * 3_600_000 + 5 * 60_000);
  assert.equal(resetFromText('Please retry in 41.2s.', NOW), NOW + 41_200);
  assert.equal(resetFromText('Individual quota reached. Resets in 110h49m43s.', NOW), NOW + ((110 * 60 + 49) * 60 + 43) * 1000);
  // 2026-11-23 is a Monday.
  for (const [text, day, hour] of [
    ["You've hit your weekly limit · resets Nov 28, 10am (Asia/Jerusalem)", 28, 10],
    ['weekly limit reached ∙ resets Nov 28 at 10:00', 28, 10],
    ["You've hit your weekly limit · resets Thu 9:00 AM", 26, 9],
    ['resets monday 3pm', 23, 15],
    ['resets Mon 9am', 30, 9],
  ] as const) assert.equal(resetFromText(text, NOW), new Date(2026, 10, day, hour).getTime(), text);
  assert.equal(resetFromText('limit resets at 2026-11-23T14:00:00Z', NOW), Date.parse('2026-11-23T14:00:00Z'));
  assert.equal(resetFromText('usage limit reached', NOW), null);
  assert.equal(resetFromText('resets 3', NOW), null);
});

test('the reset time from the usage meter: the soonest future reset of a spent window', () => {
  const at = (h: number) => new Date(NOW + h * 3_600_000).toISOString();
  const acct = (provider: string, windows: unknown[], limit_reached: string | null = null) => ({ provider, windows, limit_reached }) as never;
  const w = (used: number, h: number) => ({ used_percent: used, left_percent: 100 - used, resets_at: at(h) });
  assert.equal(resetFromLimits([acct('claude', [w(100, 2), w(40, 1)])], 'claude', NOW), NOW + 2 * 3_600_000);
  assert.equal(resetFromLimits([acct('claude', [w(40, 1)])], 'claude', NOW), null);
  assert.equal(resetFromLimits([acct('claude', [w(40, 3), w(10, 1)], 'five_hour')], 'claude', NOW), NOW + 3_600_000);
  assert.equal(resetFromLimits([acct('codex', [w(100, 2)])], 'claude', NOW), null);
  assert.equal(resetFromLimits(null, 'claude', NOW), null);
});

test('resume respects the exact login and the latest exhausted, active window', () => {
  const at = (h: number) => NOW + h * 3_600_000;
  const window = (h: number, percent = 100, active = true) => ({
    id: String(h), used_percent: percent, left_percent: 100 - percent, resets_at: new Date(at(h)).toISOString(), active,
  });
  const accounts = [
    { provider: 'codex', source: 'default', windows: [window(1)] },
    { provider: 'codex', source: 'account', account_id: 'work', limit_reached: '2', windows: [window(2), window(3), window(4, 99), window(5, 100, false)] },
    { provider: 'codex', source: 'account', account_id: 'home', windows: [window(6, 99)] },
  ] as never;
  assert.equal(resetFromLimits(accounts, 'codex', NOW, 'work'), at(3));
  assert.equal(resetFromLimits(accounts, 'codex', NOW, 'home'), null);
  assert.equal(resetFromLimits(accounts, 'codex', NOW, 'removed'), null);
  assert.equal(resetFromLimits(accounts, 'codex', NOW), at(1));
});

test('reported zero and missing per-turn usage are distinct, cache and reasoning are included counts', async () => {
  const { turnUsageBreakdown, turnUsageText } = await import('../src/modules/threads/runtime/turnUsage.ts');
  const reported = { input_tokens: 100, output_tokens: 40, cached_input_tokens: 0 };
  assert.deepEqual(turnUsageBreakdown(reported).map((x) => x.value), ['100', '0', '40', 'Not reported']);
  assert.equal(turnUsageText({ status: 'completed', turn_token_usage: { ...reported, reasoning_tokens: 10 } }), '140 tokens');
  assert.equal(turnUsageText({ status: 'completed', turn_token_usage: { input_tokens: 0, output_tokens: 0 } }), '0 tokens');
  assert.equal(turnUsageText({ status: 'completed' }), '');
});

test('relative reset times belong to the failed turn even when the thread reopens later', () => {
  const completed = new Date(NOW).toISOString();
  assert.equal(resetFromText('Please retry in 25s.', NOW + 20_000, completed), NOW + 25_000);
  assert.equal(resetFromText('resets at 12:30', NOW + 3_600_000, completed), NOW + 1_800_000);
});

test('only separately reported reasoning increases the token total', async () => {
  const { turnUsageBreakdown, turnUsageText, threadTokenTotal } = await import('../src/modules/threads/runtime/turnUsage.ts');
  const usage = { input_tokens: 100, output_tokens: 40, cached_input_tokens: 25, reasoning_tokens: 10 };
  const turn = { status: 'completed' as const, turn_token_usage: usage };
  for (const provider of ['codex', 'claude', 'grok']) {
    assert.equal(turnUsageText(turn, provider), '140 tokens');
    assert.equal(turnUsageBreakdown(usage, provider)[2].value, '40');
  }
  for (const provider of ['opencode', 'agy']) {
    assert.equal(turnUsageText(turn, provider), '150 tokens');
    assert.equal(turnUsageBreakdown(usage, provider)[2].value, '50');
    assert.equal(threadTokenTotal([turn, turn], provider), 300);
  }
});

test('a price without counters and a packet with output only never show zero input', async () => {
  const { turnUsageText, turnUsageBreakdown } = await import('../src/modules/threads/runtime/turnUsage.ts');
  const priced = { input_tokens: 0, output_tokens: 0, cost_usd: 0.02, unreported: 'both' as const };
  const partial = { input_tokens: 0, output_tokens: 15, unreported: 'input' as const };
  assert.equal(turnUsageText({ status: 'completed', turn_token_usage: priced }), 'Tokens not reported');
  assert.equal(turnUsageText({ status: 'completed', turn_token_usage: partial }), 'At least 15 tokens');
  assert.deepEqual(turnUsageBreakdown(partial).map((x) => x.value), ['Not reported', 'Not reported', '15', 'Not reported']);
});
