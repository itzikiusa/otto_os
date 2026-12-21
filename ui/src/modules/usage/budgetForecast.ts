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
  price_bases?: readonly string[];
  workspace_id?: string;
  day: string;
  cost_usd: number;
}

export interface ModelDailySpendPoint extends DailySpendPoint {
  provider: string;
}

/** Legacy series did not carry a basis. In newer readings an empty array
 *  means activity without prices, while an explicit recorded zero is valid. */
export function hasPrice(p: DailySpendPoint): boolean {
  return p.price_bases === undefined || (p.price_bases.length > 0 && !p.price_bases.includes('unknown'));
}

export interface BudgetForecast {
  label: string;
  tone: 'ok' | 'warn' | 'bad' | 'dim';
  dailyPaceUsd: number;
  daysUntilCap: number | null;
}

/** Count only dates with a finite observed cost. In particular, a calendar
 *  axis filled for display cannot be used as input to this function. */
export function spendCoverage(points: readonly DailySpendPoint[], endDay: string, days: number) {
  const end = parseUtcDay(endDay);
  const byDay = new Map<string, number>();
  const incomplete = new Set<string>();
  if (end !== null) {
    const start = end - (days - 1) * DAY_MS;
    for (const point of points) {
      const ms = parseUtcDay(point.day);
      if (ms === null || ms < start || ms > end || !Number.isFinite(point.cost_usd) || point.cost_usd < 0) continue;
      if (!hasPrice(point)) incomplete.add(point.day);
      byDay.set(point.day, (byDay.get(point.day) ?? 0) + point.cost_usd);
    }
  }
  const sum = [...byDay.values()].reduce((acc, n) => acc + n, 0);
  return { sum, completeDays: byDay.size - incomplete.size, days };
}

/** When coverage is incomplete, paceUsd is a lower bound only. */
export function recentDailyPace(
  points: readonly DailySpendPoint[],
  paceDays = 7,
  windowDays = 30,
  asOf?: string,
) {
  const endDay = asOf ?? points.reduce((latest, p) => p.day > latest && parseUtcDay(p.day) !== null ? p.day : latest, '');
  if (!endDay) return null;
  const spanDays = Math.min(paceDays, Math.max(1, windowDays));
  const { sum, completeDays } = spendCoverage(points, endDay, spanDays);
  return { paceUsd: sum / spanDays, spanDays, completeDays };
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
  scopedDaily: readonly DailySpendPoint[],
): number | null {
  const spent = Math.max(0, spentUsd);
  if (spent >= limitUsd) return 0;
  if (dailyPaceUsd <= 0) return null;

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
  const missing: number[] = [];
  let knownSum = 0;
  for (let i = 0; i < windowDays; i++) {
    const cost = byDay.get(formatUtcDay(startMs + i * DAY_MS));
    if (cost === undefined) {
      missing.push(i);
    } else {
      expiring[i] = cost;
      knownSum += cost;
    }
  }

  // A shorter history can omit older spend. Allocate its measured balance
  // only to unobserved dates, never to a confirmed zero.
  if (missing.length && spent > knownSum) {
    const perDay = (spent - knownSum) / missing.length;
    for (const i of missing) expiring[i] = perDay;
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
  if (!Number.isFinite(row.limit_usd) || row.limit_usd <= 0 || !Number.isFinite(row.spent_usd)) return null;
  const windowDays = Math.min(3650, Math.max(1, Math.round(opts.windowDays || 30)));

  const matched = row.scope === 'provider'
    ? opts.dailyModels?.filter(m => m.provider === row.key)
    : row.scope === 'workspace' && opts.summaryWorkspaceId === row.key ? opts.daily?.filter(p => p.workspace_id == null || p.workspace_id === row.key) : undefined;
  const scopedDaily = matched?.filter(p => !opts.asOf || p.day <= opts.asOf) ?? [];
  const recent = recentDailyPace(scopedDaily, 7, windowDays, opts.asOf);
  const completeDays = recent?.completeDays ?? 0;
  const paceDays = Math.min(7, windowDays);
  const coverage = `${completeDays} of ${paceDays} complete days`;
  if (!matched?.length || !recent || completeDays < paceDays) {
    // A balance is still authoritative without a usable series. A flat window
    // average cannot tell us when spend expires, so never infer a cap date.
    const average = Math.max(0, row.spent_usd) / windowDays;
    const basis = row.scope === 'provider' && matched?.length && recent
      ? `Recent pace unavailable · ${coverage}`
      : `${windowDays}d window average ${formatUsd(average)}/day · ${coverage}`;
    return {
      label: row.exceeded ? `Cap reached · ${basis}` : basis,
      tone: row.exceeded ? 'bad' : 'dim',
      dailyPaceUsd: row.scope === 'provider' && matched?.length && recent ? recent.paceUsd : average,
      daysUntilCap: row.exceeded ? 0 : null,
    };
  }
  const dailyPaceUsd = recent.paceUsd;
  const paceLabel = `${paceDays}d`;

  if (row.exceeded) {
    return {
      label: `Cap reached · ${formatUsd(dailyPaceUsd)}/day · ${coverage}`,
      tone: 'bad',
      dailyPaceUsd,
      daysUntilCap: 0,
    };
  }
  if (dailyPaceUsd === 0) {
    return {
      label: `No recent spend · ${coverage}`,
      tone: 'dim',
      dailyPaceUsd,
      daysUntilCap: null,
    };
  }

  const daysUntilCap = projectRollingDaysUntilCap(
    row.spent_usd, row.limit_usd, dailyPaceUsd, windowDays, scopedDaily,
  );
  const pace = `${paceLabel} pace (${formatUsd(dailyPaceUsd)}/day)`;
  if (daysUntilCap === null) {
    return { label: `On track at ${pace} · ${coverage}`, tone: 'ok', dailyPaceUsd, daysUntilCap };
  }
  const whole = Math.ceil(daysUntilCap);
  const eta = daysUntilCap < 1 ? '<1 day' : `~${whole} ${whole === 1 ? 'day' : 'days'}`;
  return {
    label: `At ${pace}, reaches cap in ${eta} · ${coverage}`,
    tone: daysUntilCap < 1 ? 'bad' : daysUntilCap <= 7 ? 'warn' : 'ok',
    dailyPaceUsd,
    daysUntilCap,
  };
}
