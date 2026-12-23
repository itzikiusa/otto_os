// The Usage page in words (pure, no Svelte; unit/usageOutlook.test.ts):
//   "Claude budget 92 % used"                  (budgetHeadsUp, only at ≥ 80 %)
// and the rows of the "Where it went" table (costRows), biggest cost first.
// The month's line is in ./monthOutlook, which the first view needs on its own.

export interface BudgetRowLike {
  scope: string;
  key: string;
  label: string | null;
  used_fraction: number;
  exceeded: boolean;
}

/** One line per budget at 80 % or more ("Claude budget 92 % used", "Harbor
 *  budget: over"), the fullest first — what earns a place on the first screen. */
export function budgetHeadsUp(rows: readonly BudgetRowLike[], nameOf: (r: BudgetRowLike) => string): { id: string; text: string; over: boolean }[] {
  return rows
    .filter((r) => r.exceeded || r.used_fraction >= 0.8)
    .sort((a, b) => b.used_fraction - a.used_fraction)
    .map((r, i) => ({
      // Stable, unique key: two budgets can share a display name.
      id: `${i}:${r.scope}:${r.key}`,
      text: r.exceeded ? `${nameOf(r)} budget is used up` : `${nameOf(r)} budget ${Math.round(r.used_fraction * 100)} % used`,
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

/** The rows of one "Where it went" view: biggest `value` first (ties by tokens). */
export function costRows<T extends CostRowSource>(items: readonly T[], keyOf: (t: T) => string, labelOf: (t: T) => string, value: (t: T) => number = (t) => t.cost_usd): CostRow<T>[] {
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
