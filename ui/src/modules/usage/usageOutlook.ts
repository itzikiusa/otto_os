// The Usage page's first screen in words (pure, no Svelte; unit/usageOutlook.test.ts):
//   "This month ≈ $854 · on track for $1,120"  (monthOutlook)
//   "Claude budget 92 % used"                  (budgetHeadsUp, only at ≥ 80 %)
// and the rows of the "Where it went" table (costRows), biggest cost first.
import { spendCoverage, type DailySpendPoint } from './budgetForecast.ts';

export interface MonthOutlook {
  /** Spend from the 1st of this month through today. */
  monthToDate: number;
  /** monthToDate + the last 7 days' daily average × the days left in the month. */
  projected: number;
  /** Average spend per day the projection uses. */
  paceUsd: number;
  completeDays: number;
  monthDays: number;
  elapsedDays: number;
}

/** "YYYY-MM-DD" of `now` in local time (the day keys the daemon groups by). */
export function localDay(now: Date): string {
  const p = (n: number) => String(n).padStart(2, '0');
  return `${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())}`;
}

/** This month's spend so far and where it is heading — null when the window
 *  does not reach back to the 1st (a 7-day window on the 20th cannot say what
 *  the month cost) or there is no spend at all. */
export function monthOutlook(daily: readonly DailySpendPoint[], windowDays: number, now: Date): MonthOutlook | null {
  const today = localDay(now);
  const dayOfMonth = now.getDate();
  if (windowDays < dayOfMonth || daily.length === 0) return null;
  const month = spendCoverage(daily, today, dayOfMonth);
  const week = spendCoverage(daily, today, 7);
  // The observed sum gives a lower bound only when dates are missing.
  // Withhold the point estimate in the UI until coverage recovers.
  const pace = week.sum / 7;
  if (month.sum <= 0 && pace <= 0) return null;
  const daysInMonth = new Date(now.getFullYear(), now.getMonth() + 1, 0).getDate();
  return {
    monthToDate: month.sum, projected: month.sum + pace * (daysInMonth - dayOfMonth), paceUsd: pace,
    completeDays: week.completeDays, monthDays: month.completeDays, elapsedDays: dayOfMonth,
  };
}

export interface BudgetRowLike {
  scope: string;
  key: string;
  label: string | null;
  used_fraction: number;
  exceeded: boolean;
}

/** Keep the daemon verdict authoritative even at a rounding boundary. */
export function budgetMeter(row: Pick<BudgetRowLike, 'used_fraction' | 'exceeded'>) {
  const raw = Number.isFinite(row.used_fraction) ? Math.max(0, 100 * row.used_fraction) : 0;
  const rounded = Number(raw.toFixed(1));
  if (!row.exceeded) {
    const used = rounded >= 100 ? '<100' : String(rounded);
    return { used, over: rounded >= 100 ? '<1% left' : `${used}%`, value: raw < 100 ? raw : 99.9 };
  }
  if (raw <= 100) return { used: '100', over: 'cap reached', value: 100 };
  if (rounded === 100) return { used: '>100', over: '<0.1% over', value: 100 };
  return { used: String(rounded), over: `${Number((rounded - 100).toFixed(1))}% over`, value: 100 };
}

export function budgetMode(config: { enforce: boolean; block_on_exceed: boolean }): string {
  return !config.enforce ? 'Tracking only' : config.block_on_exceed ? 'Blocks new work at the cap' : 'Warn only';
}

/** One line per budget at 80 % or more ("Claude budget 92 % used", "Harbor
 *  budget: over"), the fullest first — what earns a place on the first screen. */
export function budgetHeadsUp(rows: readonly BudgetRowLike[], nameOf: (r: BudgetRowLike) => string, mode = ''): { text: string; over: boolean }[] {
  return rows
    .filter((r) => r.exceeded || r.used_fraction >= 0.8)
    .sort((a, b) => b.used_fraction - a.used_fraction)
    .map((r) => ({
      text: (r.exceeded ? `${nameOf(r)} budget is used up` : `${nameOf(r)} budget ${budgetMeter(r).used} % used`) + (mode ? ` · ${mode}` : ''),
      over: r.exceeded,
    }));
}

export interface CostRowSource {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

export interface CostRow<T> {
  key: string;
  label: string;
  item: T;
  /** Share of the largest cost in the list (0–100), for the row's bar. */
  share: number;
  /** Actual portion of the window's measurement. */
  percent: number;
}

/** The rows of one "Where it went" view: biggest cost first (ties by tokens). */
export function costRows<T extends CostRowSource>(items: readonly T[], keyOf: (t: T) => string, labelOf: (t: T) => string, metric: 'tokens' | 'cost' = 'cost'): CostRow<T>[] {
  const value = (item: T) => metric === 'tokens' ? item.total_tokens : item.cost_usd;
  const total = items.reduce((sum, item) => sum + value(item), 0);
  const sorted = [...items].sort((a, b) => value(b) - value(a) || b.total_tokens - a.total_tokens);
  // Sorted: the first is the largest (a spread of 65k+ costs throws in WebKit).
  const max = sorted.length ? value(sorted[0]) : 0;
  return sorted.map((item) => ({
    key: keyOf(item), label: labelOf(item), item,
    share: max > 0 ? (value(item) / max) * 100 : 0,
    percent: total > 0 ? (value(item) / total) * 100 : 0,
  }));
}
