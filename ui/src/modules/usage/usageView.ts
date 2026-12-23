// What the Usage page shows of a summary (pure; unit/usageView.test.ts): one
// day of the window, and the daily bars by provider.
import type { DailyModelUsage, DailyUsage, UsageSummary } from '../../lib/api/types/usage';
import { calendarDayRange } from './calendarDays.ts';
import { stackOrder } from './providerColors.ts';

/** What every summary row carries; `usageUi.amount` picks the number shown. */
export interface Measured {
  total_tokens: number;
  cache_read_tokens: number;
  cost_usd: number;
}

const EMPTY = {
  events: 0,
  input_tokens: 0,
  output_tokens: 0,
  cache_read_tokens: 0,
  cache_write_tokens: 0,
  total_tokens: 0,
  cost_usd: 0,
};
type Totals = typeof EMPTY;

function addTo(into: Totals, from: Partial<Totals>): void {
  for (const key of Object.keys(EMPTY) as (keyof Totals)[]) into[key] += from[key] ?? 0;
}

/** Every date of the window, with the zero-use ones between, so the bars stay
 *  on a true calendar scale. */
export function calendarDaily(daily: readonly DailyUsage[], days: number): DailyUsage[] {
  const byDay = new Map(daily.map((d) => [d.day, d]));
  return calendarDayRange(days, daily.map((d) => d.day)).map((day) => byDay.get(day) ?? { day, ...EMPTY });
}

export interface DayPart {
  /** '' for tokens the daily rows have and no provider row accounts for. */
  provider: string;
  value: number;
}

/** Each day's amount by provider, in stack order (bottom first). */
export function dayParts(
  daily: readonly DailyUsage[],
  models: readonly DailyModelUsage[],
  valueOf: (item: Measured) => number,
): Map<string, DayPart[]> {
  const sums = new Map<string, Map<string, number>>();
  for (const m of models) {
    let day = sums.get(m.day);
    if (!day) sums.set(m.day, (day = new Map()));
    day.set(m.provider, (day.get(m.provider) ?? 0) + valueOf(m));
  }
  const order = stackOrder(models.map((m) => m.provider));
  const out = new Map<string, DayPart[]>();
  for (const d of daily) {
    const day = sums.get(d.day);
    const parts = order.flatMap((provider) => {
      const value = day?.get(provider) ?? 0;
      return value > 0 ? [{ provider, value }] : [];
    });
    const rest = valueOf(d) - parts.reduce((sum, p) => sum + p.value, 0);
    // Below a thousandth it is the rounding of the sums, not a provider.
    if (rest > Math.max(1e-6, valueOf(d) / 1000)) parts.push({ provider: '', value: rest });
    out.set(d.day, parts);
  }
  return out;
}

/** One day of a loaded window: providers, models and totals are exact, so the
 *  table changes with the click. Features and sessions are only known per
 *  window and stay empty until the daemon answers for the day. */
export function dayOfWindow(summary: UsageSummary, day: string): UsageSummary {
  const rows = (summary.daily_models ?? []).filter((m) => m.day === day);
  const total: Totals = { ...EMPTY, ...summary.daily.find((d) => d.day === day) };
  const byProvider = new Map<string, Totals & { provider: string }>();
  for (const row of rows) {
    let p = byProvider.get(row.provider);
    if (!p) byProvider.set(row.provider, (p = { provider: row.provider, ...EMPTY }));
    addTo(p, row);
  }
  return {
    ...summary,
    days: 1,
    total_events: total.events,
    total_input_tokens: total.input_tokens,
    total_output_tokens: total.output_tokens,
    total_cache_read_tokens: total.cache_read_tokens,
    total_cache_write_tokens: total.cache_write_tokens,
    total_tokens: total.total_tokens,
    total_cost_usd: total.cost_usd,
    providers: [...byProvider.values()],
    models: rows.map(({ day: _day, ...row }) => ({ ...row, events: 0 })),
    daily: summary.daily.filter((d) => d.day === day),
    daily_models: rows,
    by_kind: [],
    sessions: [],
    session_count: 0,
    unmetered_session_count: 0,
  };
}

/** A row's share: whole percent, never a false 0. */
export function shareText(percent: number): string {
  if (!(percent > 0)) return '0%';
  return percent < 1 ? '<1%' : `${Math.round(percent)}%`;
}
