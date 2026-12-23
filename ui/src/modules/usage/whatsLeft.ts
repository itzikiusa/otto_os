// The order and the words of the "What’s left" rows (pure; unit/whatsLeft.test.ts):
// provider logins and budgets in one list, the one closest to running out first.
import type { AccountLimits, WindowLimit } from '../../lib/api/types/usage-limits';
import { formatUsd } from '../../lib/metric-format.ts';
import type { BudgetForecast } from './budgetForecast.ts';
import { ageText, leftText, limitSummary, planLabel, providerName, resetText, windowReset } from './limitsText.ts';

/** What is left of an allowance in percent; null when nobody knows. */
export function windowLeft(w: WindowLimit, now: number): number | null {
  return windowReset(w, now) ? null : w.left_percent;
}

/** A login's windows, the tightest first; ones that are not in effect, were
 *  reset or carry no number come after, in the provider's own order. */
export function windowsWorstFirst(a: Pick<AccountLimits, 'windows'>, now: number): WindowLimit[] {
  const rank = (w: WindowLimit): number => {
    const left = windowLeft(w, now);
    return left === null ? 200 : w.active === false ? 101 : left;
  };
  return a.windows.map((w, i) => ({ w, i })).sort((x, y) => rank(x.w) - rank(y.w) || x.i - y.i).map(({ w }) => w);
}

/** Sort key of a login: -1 when new turns wait, else the percent its tightest
 *  enforced window has left, Infinity when there is no number to rank. */
export function loginRank(a: AccountLimits, stale: boolean, now: number): number {
  if (a.status === 'unknown') return Infinity;
  if (limitSummary(a, stale, now).kind === 'full') return -1;
  const left: number[] = [];
  for (const w of a.windows) {
    const n = w.active === false ? null : windowLeft(w, now);
    if (n !== null) left.push(n);
  }
  return left.length ? Math.min(...left) : 1000;
}

/** Sort key of a budget, on the same scale. */
export function budgetRank(row: { used_fraction: number; exceeded: boolean }, unavailable: boolean): number {
  if (unavailable) return 1000;
  return row.exceeded ? -1 : Math.max(0, (1 - row.used_fraction) * 100);
}

/** Worst first. At the same whole percent, as the page shows it, a login goes
 *  before a budget: its plan stops the work, a cap may only warn. */
export function worstFirst(a: { rank: number; login: unknown }, b: { rank: number; login: unknown }): number {
  return Math.round(a.rank) - Math.round(b.rank) || Number(!a.login) - Number(!b.login) || a.rank - b.rank || 0;
}

/** "Codex, Work"; a label that already names the provider stands alone. */
export function loginName(a: Pick<AccountLimits, 'provider' | 'label'>): string {
  const provider = providerName(a.provider);
  return a.label.toLowerCase().includes(provider.toLowerCase()) ? a.label : `${provider}, ${a.label}`;
}

/** The plan, when the login's own name does not say it. */
export function loginPlan(a: Pick<AccountLimits, 'label' | 'plan'>): string {
  const plan = planLabel(a.plan);
  return plan && plan.toLowerCase() !== a.label.toLowerCase() ? plan : '';
}

/** "8% left", or why there is no percent. */
export function windowMain(w: WindowLimit, now: number): string {
  if (windowReset(w, now)) return 'Reset since the last reading';
  return w.left_percent === null ? 'Allowance not reported' : `${leftText(w.left_percent)} left`;
}

const upperFirst = (s: string): string => s.charAt(0).toUpperCase() + s.slice(1);

/** "Resets in 1 d 5 h" — the part of the note before the reading's age. */
export function windowNote(w: WindowLimit, now: number): string {
  const reset = windowReset(w, now) ? '' : upperFirst(resetText(w, now));
  return [w.active === false ? 'Not in effect now' : '', reset].filter(Boolean).join('. ');
}

/** "Read 5 h ago": a percent never stands without its age. */
export function readNote(takenAt: string | null | undefined, now: number): string {
  const age = ageText(takenAt, now);
  return age ? `Read ${age}` : '';
}

/** "$460", "$32.50". */
export function usdShort(n: number): string {
  return formatUsd(n).replace(/\.00$/, '');
}

/** A budget's pace in one sentence. The forecast's own label (its tooltip)
 *  also says how many days the pace covers. */
export function budgetPace(fc: BudgetForecast): string {
  const pace = `${usdShort(fc.dailyPaceUsd)} a day`;
  if (fc.daysUntilCap === 0) return fc.dailyPaceUsd > 0.0001 ? `Cap reached. Spending ${pace}` : 'Cap reached';
  if (fc.dailyPaceUsd <= 0.0001) return 'On track, no recent spend';
  if (fc.daysUntilCap === null || fc.label.startsWith('On track')) return `On track at ${pace}`;
  const days = Math.ceil(fc.daysUntilCap);
  return `At ${pace}, reaches the cap in ${fc.daysUntilCap < 1 ? 'less than a day' : `about ${days} ${days === 1 ? 'day' : 'days'}`}`;
}
