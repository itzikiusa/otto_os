import type { ModelUsage, PriceBasis, PriceSlice, RateCard } from '../../lib/api/types/usage';

export type PriceRow = { model: ModelUsage; slice: PriceSlice };
export const modelKey = (m: ModelUsage) => JSON.stringify([m.provider, m.model]);
export const accountKey = (row: PriceRow) => JSON.stringify([row.model.provider, row.slice.account_id]);

/** Old daemons and historical rows cannot be classified by looking up today's model. */
export function priceRows(models: ModelUsage[]): PriceRow[] {
  return models.flatMap(model => {
    if (model.pricing?.length) return model.pricing.map(slice => ({ model, slice }));
    const slice: PriceSlice = {
      day: '', account_id: '', billing_mode: '', price_basis: 'unknown', priced_as_of: '',
      events: model.events, input_tokens: model.input_tokens, output_tokens: model.output_tokens,
      cache_read_tokens: model.cache_read_tokens, cache_write_tokens: model.cache_write_tokens,
      cache_write_1h_tokens: 0, long_prompt: false, cost_usd: model.cost_usd,
    };
    return [{ model, slice }];
  });
}

function promptTokens(s: PriceSlice) {
  return s.input_tokens + s.cache_read_tokens + s.cache_write_tokens;
}
function tokens(s: PriceSlice) {
  return promptTokens(s) + s.output_tokens;
}

export function priceTotals(rows: PriceRow[]) {
  const bases = new Map<PriceBasis, { usd: number; events: number; tokens: number }>();
  const billing = new Map<string, { usd: number; tokens: number; recorded: number; supplied: number }>();
  let total = 0;
  for (const { slice: s } of rows) {
    const basis = s.price_basis || 'unknown';
    const b = bases.get(basis) ?? { usd: 0, events: 0, tokens: 0 };
    b.usd += s.cost_usd;
    b.events += s.events;
    b.tokens += tokens(s);
    bases.set(basis, b);
    const mode = s.billing_mode === 'api' || s.billing_mode === 'subscription' ? s.billing_mode : 'unknown';
    const m = billing.get(mode) ?? { usd: 0, tokens: 0, recorded: 0, supplied: 0 };
    m.tokens += tokens(s);
    m.usd += s.cost_usd;
    if (basis === 'recorded') {
      m.recorded += s.cost_usd;
      m.supplied += s.events;
    }
    billing.set(mode, m);
    total += s.cost_usd;
  }
  return { total, bases, billing };
}

export function displayPrice(amount: number, bases: string[] | undefined, format: (n: number) => string): string {
  if (!bases?.length || bases.every(b => b === 'unknown')) return amount ? format(amount) : '—';
  if (bases.includes('unknown')) return format(amount) + ' partial';
  return (bases.every(b => b === 'recorded') ? '' : '≈ ') + format(amount);
}

export function basisText(rows: PriceRow[], format: (n: number) => string): string {
  return [...priceTotals(rows).bases].map(([basis, b]) =>
    basis === 'unknown' && b.usd === 0
      ? `Unknown price (${b.events} ${b.events === 1 ? 'event' : 'events'})`
      : `${basis === 'unknown' ? 'Unknown basis' : basis[0].toUpperCase() + basis.slice(1)} ${format(b.usd)}`
  ).join(' · ') || 'Unknown price';
}

function rates(card: RateCard, slice: PriceSlice) {
  return slice.long_prompt && card.long_rates ? card.long_rates : card.rates;
}

function price(card: RateCard, s: PriceSlice) {
  const [input, output, read, write, hour] = rates(card, s);
  const long = Math.min(s.cache_write_tokens, s.cache_write_1h_tokens);
  return (s.input_tokens * input + s.output_tokens * output + s.cache_read_tokens * read
    + (s.cache_write_tokens - long) * write + long * hour) / 1e6;
}

/** Quotes never mutate source rows. Compare the same token basket at both dates.
 * A mapping only changes rows originally priced on the fallback card. */
export function compareCards(rows: PriceRow[], from: string, to: string, alias = '', target?: ModelUsage) {
  let earlier = 0, later = 0, impact = 0, readSavings = 0, writePremium = 0;
  let excluded = 0, included = 0, fallback = 0;
  for (const { model, slice: s } of rows) {
    if (!tokens(s) || s.price_basis === 'unknown') {
      excluded += s.events;
      continue;
    }
    const map = target && s.price_basis === 'fallback' && alias === modelKey(model);
    const cards = (map ? target : model).rate_cards;
    const first = cards?.find(c => c.date === from);
    const last = cards?.find(c => c.date === to);
    if (!first || !last) {
      excluded += s.events;
      continue;
    }
    if (last.fallback) fallback += s.events;
    included += s.events;
    earlier += price(first, s);
    const cost = price(last, s);
    later += cost;
    if (map) impact += cost - s.cost_usd;
    const [input, , read, write, hour] = rates(last, s);
    const long = Math.min(s.cache_write_tokens, s.cache_write_1h_tokens);
    readSavings += s.cache_read_tokens * (input - read) / 1e6;
    writePremium += ((s.cache_write_tokens - long) * (write - input) + long * (hour - input)) / 1e6;
  }
  return { earlier, later, impact, readSavings, writePremium, included, excluded, fallback };
}

/** Prior effective price per token holds the model/account mix constant.
 * Unpaired models, unpriced or tokenless charges stay separate. */
export function weeklyEffects(rows: PriceRow[], calendar: string[]) {
  if (calendar.length < 14) return null;
  const days = calendar.slice(-14);
  const dates = new Map(days.map((day, i) => [day, i < 7 ? 0 : 1]));
  const totals = [0, 0], prompts = [0, 0], events = [0, 0];
  const observed = [new Set<string>(), new Set<string>()];
  const groups = new Map<string, { qty: number[]; cost: number[] }>();
  for (const row of rows) {
    const { slice: s, model } = row;
    const index = dates.get(s.day);
    if (index === undefined) continue;
    if (!tokens(s) && s.price_basis === 'unknown' && !s.cost_usd) continue;
    observed[index].add(s.day);
    totals[index] += s.cost_usd;
    prompts[index] += promptTokens(s);
    events[index] += s.events;
    if (!tokens(s) || s.price_basis === 'unknown') continue;
    const key = JSON.stringify([modelKey(model), s.account_id, s.billing_mode]);
    const g = groups.get(key) ?? { qty: [0, 0], cost: [0, 0] };
    g.qty[index] += tokens(s);
    g.cost[index] += s.cost_usd;
    groups.set(key, g);
  }
  let volume = 0, unit = 0, matched = 0;
  for (const { qty, cost } of groups.values()) {
    if (!qty[0] || !qty[1]) continue;
    const fixed = cost[0] / qty[0] * qty[1];
    volume += fixed - cost[0];
    unit += cost[1] - fixed;
    matched++;
  }
  return {
    days, observed: observed.map(d => d.size), totals, matched, volume, unit,
    remainder: totals[1] - totals[0] - volume - unit,
    promptPerEvent: prompts.map((p, i) => events[i] ? p / events[i] : null),
  };
}
