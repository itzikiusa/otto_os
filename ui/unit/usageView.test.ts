// The Usage page's shared view of a summary: calendar bars split by provider,
// one day of a loaded window, and colours that never disagree between the
// chart and the table (modules/usage/usageView.ts, providerColors.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { calendarDaily, dayOfWindow, dayParts, shareText, type Measured } from '../src/modules/usage/usageView.ts';
import { NEUTRAL, providerColors, stackOrder } from '../src/modules/usage/providerColors.ts';
import type { UsageSummary } from '../src/lib/api/types/usage.ts';

const tok = (total: number, cached = 0, cost = 0) => ({
  events: 1, input_tokens: total - cached, output_tokens: 0, cache_read_tokens: cached, cache_write_tokens: 0, total_tokens: total, cost_usd: cost,
});
const tokens = (m: Measured): number => m.total_tokens;

function window(): UsageSummary {
  return {
    days: 7, total_events: 3, total_input_tokens: 0, total_output_tokens: 0, total_cache_read_tokens: 0, total_cache_write_tokens: 0,
    total_tokens: 1000, total_cost_usd: 3,
    providers: [{ provider: 'claude', ...tok(700) }, { provider: 'codex', ...tok(300) }],
    daily: [{ day: '2026-12-10', ...tok(600, 100, 2) }, { day: '2026-12-13', ...tok(400) }],
    daily_models: [
      { day: '2026-12-10', provider: 'codex', model: 'b', ...tok(100, 0, 1) },
      { day: '2026-12-10', provider: 'claude', model: 'a', ...tok(400, 100, 1) },
      { day: '2026-12-10', provider: 'claude', model: 'c', ...tok(100) },
      { day: '2026-12-13', provider: 'codex', model: 'b', ...tok(400) },
    ],
    models: [], sessions: [{ session_id: 's' }], session_count: 9, by_kind: [{ feature: 'agent', sessions: 9, ...tok(1000) }], scope: 'all',
  } as unknown as UsageSummary;
}

test('the bars cover every date of the window, the quiet ones too', () => {
  const days = calendarDaily(window().daily, 7);
  assert.equal(days.length, 7);
  assert.equal(days.find((d) => d.day === '2026-12-12')?.total_tokens, 0);
  assert.equal(days.find((d) => d.day === '2026-12-13')?.total_tokens, 400);
});

test('a day splits by provider in one fixed order, and what no provider explains is "other"', () => {
  const s = window();
  const parts = dayParts(s.daily, s.daily_models!, tokens);
  assert.deepEqual(parts.get('2026-12-10'), [{ provider: 'claude', value: 500 }, { provider: 'codex', value: 100 }]);
  const gap = dayParts(s.daily, s.daily_models!.filter((m) => m.provider !== 'codex'), tokens);
  assert.deepEqual(gap.get('2026-12-10'), [{ provider: 'claude', value: 500 }, { provider: '', value: 100 }]);
  assert.deepEqual(gap.get('2026-12-13'), [{ provider: '', value: 400 }]);
});

test('without cache reads the parts and the whole both drop them', () => {
  const s = window();
  const fresh = (m: Measured): number => m.total_tokens - m.cache_read_tokens;
  assert.deepEqual(dayParts(s.daily, s.daily_models!, fresh).get('2026-12-10'), [{ provider: 'claude', value: 400 }, { provider: 'codex', value: 100 }]);
});

test('one day of the window is exact for totals, providers and models, and claims nothing else', () => {
  const day = dayOfWindow(window(), '2026-12-10');
  assert.equal(day.days, 1);
  assert.equal(day.total_tokens, 600);
  assert.equal(day.total_cache_read_tokens, 100);
  assert.deepEqual(day.providers.map((p) => [p.provider, p.total_tokens]).sort(), [['claude', 500], ['codex', 100]]);
  assert.deepEqual(day.models!.map((m) => m.model).sort(), ['a', 'b', 'c']);
  assert.deepEqual([day.by_kind, day.sessions, day.session_count], [[], [], 0]);
  assert.equal(dayOfWindow(window(), '2026-12-11').total_tokens, 0);
});

test('known providers keep one colour whatever else was used; the rest never share one', () => {
  const alone = providerColors(['codex']);
  const all = providerColors(['codex', 'claude', 'agy', 'grok', 'muse', 'zeta', 'alpha', 'claude']);
  assert.equal(alone.get('codex'), all.get('codex'));
  const used = ['codex', 'claude', 'agy', 'grok', 'muse', 'alpha'].map((id) => all.get(id));
  assert.equal(new Set(used).size, used.length);
  assert.equal(all.get('zeta'), NEUTRAL, 'more providers than colours: neutral, not a repeat');
  assert.deepEqual(stackOrder(['zeta', 'grok', 'alpha', 'claude']), ['claude', 'grok', 'alpha', 'zeta']);
});

test('a share is a whole percent and never a false zero', () => {
  assert.deepEqual([0, 0.3, 61.6, Number.NaN].map(shareText), ['0%', '<1%', '62%', '0%']);
});
