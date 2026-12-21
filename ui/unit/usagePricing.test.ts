import assert from 'node:assert/strict';
import { test } from 'node:test';
import { reportPrice } from '../src/modules/usage/reportHtml.ts';
import type { ModelUsage, PriceSlice } from '../src/lib/api/types/usage';
import { accountKey, basisText, displayPrice, compareCards, modelKey, priceRows, priceTotals, weeklyEffects } from '../src/modules/usage/pricing.ts';

const days = Array.from({ length: 14 }, (_, i) => '2026-12-' + String(i + 1).padStart(2, '0'));
const prior = '2026-09-25', current = '2026-10-11';
function part(change: Partial<PriceSlice>): PriceSlice {
  return {
    day: days[0], account_id: 'personal', billing_mode: 'subscription', price_basis: 'estimated',
    priced_as_of: current, events: 1, input_tokens: 1_000_000, output_tokens: 0, cache_read_tokens: 0,
    cache_write_tokens: 0, cache_write_1h_tokens: 0, long_prompt: false, cost_usd: 1, ...change,
  };
}
function model(name: string, pricing: PriceSlice[]): ModelUsage {
  return {
    provider: 'claude', model: name, events: pricing.length, input_tokens: 0, output_tokens: 0,
    cache_read_tokens: 0, cache_write_tokens: 0, total_tokens: 0, cost_usd: 0, pricing,
    rate_cards: [
      { date: prior, fallback: false, rates: [1, 5, .1, 1.25, 1.25], long_rates: null },
      { date: current, fallback: false, rates: [.1, .5, .01, .125, .2], long_rates: [.5, 2.5, .05, .625, 1] },
    ],
  };
}
const recordedZero = part({ price_basis: 'recorded', cost_usd: 0, day: days[1] });
const api = part({ price_basis: 'recorded', billing_mode: 'api', account_id: 'office', cost_usd: 17 });
const missing = part({ price_basis: 'unknown', cost_usd: 0, day: days[10], billing_mode: '' });
const cached = part({ input_tokens: 0, cache_read_tokens: 1e6, cache_write_tokens: 1e6, cache_write_1h_tokens: 1e6, long_prompt: true, cost_usd: 1.05 });

test('preserves actual zero, supplied cost, unknown and subscription values across two accounts', () => {
  const rows = priceRows([model('haiku', [recordedZero, api, missing, cached])]);
  const total = priceTotals(rows);
  assert.equal(total.bases.get('recorded')?.events, 2);
  assert.equal(total.bases.get('recorded')?.usd, 17);
  assert.equal(total.bases.get('unknown')?.events, 1);
  assert.equal(total.billing.get('api')?.recorded, 17);
  assert.equal(total.billing.get('subscription')?.tokens, 3e6);
  assert.equal(total.total, 18.05);
  const personal = rows.filter(r => accountKey(r) === accountKey(rows[0]));
  assert.equal(priceTotals(personal).total, 1.05);
  assert.match(basisText(personal, String), /Recorded 0.*Unknown price.*Estimated 1.05/);
  assert.equal(priceTotals(priceRows([model('legacy', [])])).bases.has('unknown'), true);
});

test('two dated cards use per-turn tiers and TTL, separate cache from prompt size, and keep unknown outside quotes', () => {
  const rows = priceRows([model('haiku', [cached, missing, api, recordedZero])]);
  const scoped = rows.filter(r => accountKey(r) === accountKey(rows[0]));
  const c = compareCards(scoped, prior, current);
  assert.equal(c.earlier, 2.35);
  assert.ok(Math.abs(c.later - 1.15) < 1e-10);
  assert.equal(c.readSavings, .45);
  assert.equal(c.writePremium, .5);
  assert.equal(c.excluded, 1);
  assert.equal(compareCards(scoped, current, prior).later, c.earlier);
});

test('alias preview leaves originals and recorded zero intact', () => {
  const alias = model('unlisted', [part({ price_basis: 'fallback', cost_usd: 5 }), recordedZero]);
  const known = model('haiku', [cached]);
  const rows = priceRows([alias, known]);
  const original = JSON.stringify(rows);
  const mapped = compareCards(rows, prior, current, modelKey(alias), known);
  assert.equal(mapped.impact, -4.9);
  assert.equal(JSON.stringify(rows), original);
  assert.equal(priceTotals(rows).total, 6.05);
});

test('weekly volume plus effective price plus unmatched reconciles with observed change, preserving missing versus zero', () => {
  const rows = priceRows([model('haiku', [
    part({}), recordedZero, part({ input_tokens: 3e6, day: days[7], cost_usd: 6 }), missing, api,
  ])]);
  const result = weeklyEffects(rows, days)!;
  assert.deepEqual(result.observed, [2, 2]);
  assert.equal(result.volume, .5);
  assert.equal(result.unit, 4.5);
  assert.equal(result.remainder, -17);
  assert.equal(result.totals[1] - result.totals[0], result.unit + result.volume + result.remainder);
  const personal = weeklyEffects(rows.filter(r => accountKey(r) === accountKey(rows[0])), days)!;
  assert.equal(personal.remainder, 0);
  assert.deepEqual(personal.promptPerEvent, [1e6, 2e6]);
  assert.equal(weeklyEffects(rows, days.slice(1)), null);
});

test('unpriced rows do not claim zero and a supplied zero remains visible', () => {
  assert.equal(displayPrice(0, ['unknown'], String), '—');
  assert.equal(displayPrice(0, ['recorded'], String), '0');
  assert.equal(displayPrice(9, ['recorded', 'unknown'], String), '9 partial');
  assert.equal(displayPrice(4, ['estimated', 'fallback'], String), '≈ 4');
});

test('report entries use the historical basis even when the current card has changed', () => {
  const mixed = model('haiku', [recordedZero, cached, missing]);
  mixed.cost_usd = 1.05;
  assert.equal(reportPrice(mixed), '$1.05 partial · recorded + estimated + unknown');
  assert.equal(reportPrice(model('haiku', [recordedZero])), '$0 · recorded');
  assert.equal(reportPrice(model('haiku', [missing])), '— · unknown');
});
