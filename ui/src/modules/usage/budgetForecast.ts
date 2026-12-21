// Pure budget burn-rate forecast math for Usage Budgets.
// Projects cap-exhaustion cadence from the scope's recent 7-day daily pace
// (when matching daily telemetry is available) or the budget window pace.
import { formatUsd } from '../../lib/metric-format.ts';
import { formatUtcDay, parseUtcDay } from './calendarDays.ts';

const DAY_MS = 86_400_000;

export interface BudgetRowLike {
  scope: string;
  key: string;
  spent_usd: number;
  limit_usd: number;
  exceeded: boolean;
}

export interface DailySpendPoint {
  day: string;
  cost_usd: number;
}

export interface ModelDailySpendPoint {
  day: string;
  provider: string;
  cost_usd: number;
}

export interface BudgetForecast {
  label: string;
  tone: 'ok' | 'warn' | 'bad' | 'dim';
  dailyPaceUsd: number;
  daysUntilCap: number | null;
}

/** Average daily USD over the most recent up to `paceDays` distinct calendar
 *  days in `points` (divided by `paceDays` when `points` spans at least that
 *  window, else by the observed day count so sparse early days don't under-report). */
export function recentDailyPace(
  points: readonly DailySpendPoint[],
  paceDays = 7,
  windowDays = 30,
): { paceUsd: number; spanDays: number } | null {
  if (points.length === 0) return null;
  const byDay = new Map<string, number>();
  for (const p of points) {
    if (!p.day || !Number.isFinite(p.cost_usd)) continue;
    byDay.set(p.day, (byDay.get(p.day) ?? 0) + Math.max(0, p.cost_usd));
  }
  if (byDay.size === 0) return null;
  const sorted = [...byDay.entries()].sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
  const spanDays = Math.min(paceDays, Math.max(1, windowDays));
  const slice = sorted.slice(-spanDays);
  const sum = slice.reduce((acc, [, v]) => acc + v, 0);
  // Divide by the full pace window when we have a multi-week history, else by the observed days.
  const denom = sorted.length >= spanDays ? spanDays : slice.length;
  return { paceUsd: sum / Math.max(1, denom), spanDays: denom };
}

/** Simulate a rolling `windowDays` budget day-by-day, subtracting spend that
 *  ages out of the trailing window as each new day adds `dailyPaceUsd`.
 *  Returns fractional days until the rolling total reaches `limitUsd`, or
 *  `null` if the cap is not reached within the rolling horizon. */
function projectRollingDaysUntilCap(
  spentUsd: number,
  limitUsd: number,
  dailyPaceUsd: number,
  windowDays: number,
  scopedDaily: readonly DailySpendPoint[] | null,
  summaryDays?: number,
): number | null {
  const spent = Math.max(0, spentUsd);
  if (spent >= limitUsd) return 0;
  if (dailyPaceUsd <= 0) return null;

  // Without scoped daily history, `dailyPaceUsd` equals `spent / windowDays`,
  // so an equal amount ages out each day and rolling spend stays flat at `spent`.
  if (!scopedDaily || scopedDaily.length === 0) {
    return null;
  }

  const byDay = new Map<string, number>();
  let latestMs: number | null = null;
  for (const p of scopedDaily) {
    if (!p.day || !Number.isFinite(p.cost_usd)) continue;
    const ms = parseUtcDay(p.day);
    if (ms === null) continue;
    byDay.set(p.day, (byDay.get(p.day) ?? 0) + Math.max(0, p.cost_usd));
    if (latestMs === null || ms > latestMs) latestMs = ms;
  }
  if (latestMs === null) return null;

  const startMs = latestMs - (windowDays - 1) * DAY_MS;
  const expiring = new Array<number>(windowDays).fill(0);
  let knownSum = 0;
  for (let i = 0; i < windowDays; i++) {
    const cost = byDay.get(formatUtcDay(startMs + i * DAY_MS)) ?? 0;
    expiring[i] = cost;
    knownSum += cost;
  }

  // If the loaded summary covers fewer days than the budget window (e.g. a 7d
  // summary while the budget tracks 30d), spread any older spend in `spent`
  // evenly across the unobserved leading days that are about to age out.
  const observedWindow = summaryDays != null && summaryDays > 0 ? Math.min(windowDays, Math.round(summaryDays)) : windowDays;
  const olderDays = windowDays - observedWindow;
  const unattributed = Math.max(0, spent - knownSum);
  if (unattributed > 0 && olderDays > 0) {
    const perOlderDay = unattributed / olderDays;
    for (let i = 0; i < olderDays; i++) {
      expiring[i] += perOlderDay;
    }
  } else if (unattributed > 0 && byDay.size < windowDays) {
    // Even without an explicit `summaryDays`, if `spent` exceeds the observed
    // trailing slice, attribute the remainder across leading empty days.
    let leadingEmpty = 0;
    while (leadingEmpty < windowDays && expiring[leadingEmpty] === 0) leadingEmpty++;
    if (leadingEmpty > 0) {
      const perOlderDay = unattributed / leadingEmpty;
      for (let i = 0; i < leadingEmpty; i++) expiring[i] += perOlderDay;
    }
  }

  let projected = spent;
  for (let k = 0; k < windowDays; k++) {
    const netDelta = dailyPaceUsd - expiring[k];
    const next = projected + netDelta;
    if (next >= limitUsd - 1e-9 && netDelta > 0) {
      const frac = Math.max(0, Math.min(1, (limitUsd - projected) / netDelta));
      return k + frac;
    }
    projected = Math.max(0, next);
  }
  return null;
}

export function computeBudgetForecast(
  row: BudgetRowLike,
  opts: {
    windowDays: number;
    summaryDays?: number;
    /** Local day at the end of the measured budget window. */
    asOf?: string;
    summaryWorkspaceId?: string | null;
    daily?: readonly DailySpendPoint[];
    dailyModels?: readonly ModelDailySpendPoint[];
  },
): BudgetForecast | null {
  if (!Number.isFinite(row.limit_usd) || row.limit_usd <= 0) return null;
  const windowDays = Math.max(1, Math.round(opts.windowDays || 30));

  let dailyPaceUsd = 0;
  let paceLabel = `${windowDays}d`;
  let scopedDaily: readonly DailySpendPoint[] | null = null;

  if (row.scope === 'provider' && opts.dailyModels?.length) {
    let filtered = opts.dailyModels
      .filter((m) => m.provider === row.key)
      .map((m) => ({ day: m.day, cost_usd: m.cost_usd }));
    // No events on a covered date means zero spend. Include those dates so a
    // quiet week and rolling expiry both end today, even for an idle provider.
    const end = opts.asOf ? parseUtcDay(opts.asOf) : null;
    if (end !== null) {
      const start = end - (windowDays - 1) * DAY_MS;
      filtered = filtered.filter(point => {
        const day = parseUtcDay(point.day);
        return day !== null && day >= start && day <= end;
      });
      // The expiry projection already fills missing dates. Only the pace
      // calculation needs explicit zeros, at most one week.
      for (let day = Math.max(start, end - 6 * DAY_MS); day <= end; day += DAY_MS) {
        filtered.push({ day: formatUtcDay(day), cost_usd: 0 });
      }
    }
    const recent = recentDailyPace(filtered, 7, windowDays);
    if (recent) {
      dailyPaceUsd = recent.paceUsd;
      paceLabel = `${recent.spanDays}d`;
      scopedDaily = filtered;
    } else {
      dailyPaceUsd = Math.max(0, row.spent_usd) / windowDays;
    }
  } else if (row.scope === 'workspace' && opts.summaryWorkspaceId && opts.summaryWorkspaceId === row.key && opts.daily?.length) {
    const recent = recentDailyPace(opts.daily, 7, windowDays);
    if (recent) {
      dailyPaceUsd = recent.paceUsd;
      paceLabel = `${recent.spanDays}d`;
      scopedDaily = opts.daily;
    } else {
      dailyPaceUsd = Math.max(0, row.spent_usd) / windowDays;
    }
  } else {
    dailyPaceUsd = Math.max(0, row.spent_usd) / windowDays;
  }

  if (row.exceeded || row.spent_usd >= row.limit_usd) {
    return {
      label: dailyPaceUsd > 0.0001 ? `Cap reached · ${formatUsd(dailyPaceUsd)}/day (${paceLabel} pace)` : 'Cap reached',
      tone: 'bad',
      dailyPaceUsd,
      daysUntilCap: 0,
    };
  }

  if (dailyPaceUsd <= 0.0001) {
    return {
      label: 'On track · no recent spend',
      tone: 'dim',
      dailyPaceUsd: 0,
      daysUntilCap: null,
    };
  }

  const daysUntilCap = projectRollingDaysUntilCap(
    row.spent_usd,
    row.limit_usd,
    dailyPaceUsd,
    windowDays,
    scopedDaily,
    opts.summaryDays,
  );
  const paceStr = `${formatUsd(dailyPaceUsd)}/day`;

  if (daysUntilCap === null) {
    return {
      label: `On track at ${paceLabel} pace (${paceStr})`,
      tone: 'ok',
      dailyPaceUsd,
      daysUntilCap: null,
    };
  }
  if (daysUntilCap < 1) {
    return {
      label: `At ${paceLabel} pace (${paceStr}), reaches cap in <1 day`,
      tone: 'bad',
      dailyPaceUsd,
      daysUntilCap,
    };
  }
  if (daysUntilCap <= 7) {
    const whole = Math.ceil(daysUntilCap);
    return {
      label: `At ${paceLabel} pace (${paceStr}), reaches cap in ~${whole} ${whole === 1 ? 'day' : 'days'}`,
      tone: 'warn',
      dailyPaceUsd,
      daysUntilCap,
    };
  }
  if (daysUntilCap <= windowDays) {
    const whole = Math.round(daysUntilCap);
    return {
      label: `At ${paceLabel} pace (${paceStr}), reaches cap in ~${whole} days`,
      tone: 'ok',
      dailyPaceUsd,
      daysUntilCap,
    };
  }
  return {
    label: `On track at ${paceLabel} pace (${paceStr})`,
    tone: 'ok',
    dailyPaceUsd,
    daysUntilCap,
  };
}
