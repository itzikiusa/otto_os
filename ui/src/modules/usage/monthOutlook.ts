// "This month ≈ $854 · on track for $1,120" (pure, no Svelte; unit/usageOutlook.test.ts).
import type { DailySpendPoint } from './budgetForecast.ts';

export interface MonthOutlook {
  /** Spend from the 1st of this month through today. */
  monthToDate: number;
  /** monthToDate + the last 7 days' daily average × the days left in the month. */
  projected: number;
  /** Average spend per day the projection uses. */
  paceUsd: number;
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
  const monthKey = today.slice(0, 7);
  const weekStart = localDay(new Date(now.getFullYear(), now.getMonth(), now.getDate() - 6));
  let monthToDate = 0;
  let lastWeek = 0;
  for (const d of daily) {
    if (d.day > today || !Number.isFinite(d.cost_usd)) continue;
    const cost = Math.max(0, d.cost_usd);
    if (d.day.startsWith(monthKey)) monthToDate += cost;
    if (d.day >= weekStart) lastWeek += cost;
  }
  // Days without a row spent nothing: the average is over the 7 calendar days.
  const pace = lastWeek / 7;
  if (monthToDate <= 0 && pace <= 0) return null;
  const daysInMonth = new Date(now.getFullYear(), now.getMonth() + 1, 0).getDate();
  return { monthToDate, projected: monthToDate + pace * (daysInMonth - dayOfMonth), paceUsd: pace };
}
