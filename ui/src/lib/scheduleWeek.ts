// A week of the schedule: agent routines and scheduled tasks laid out by the
// day and time they run, in the viewer's timezone. The daemon stores only the
// NEXT run, so the rest of the week is worked out here from the saved cadence,
// by the same rules the daemon fires on (otto-core cadence.rs):
//
//   daily / weekly   step local dates in the schedule's own zone; a time that
//                    happens twice (clocks go back) runs once, the first time;
//                    one that doesn't exist (clocks go forward) runs at the jump
//   cron             a fixed list of hours follows the same two rules; an
//                    every-hour job runs in real time through both
//   interval         counted from the next run, also when that is overdue
//   once             the next run only
//
// The saved next run always wins: it is the first one shown, and nothing is
// shown before it. A schedule the daemon can't read runs never, so shows
// nothing. Both sides are tested against the same cases,
// docs/contracts/schedule-cases.json (Rust: crates/otto-core/tests/schedule_cases.rs):
// a rule that changes here changes there.
import { compareStrings } from './intlCache.ts';
import { tzOffset, wallToInstant } from './zonedTime.ts';

const MIN = 60_000;
const DAY = 86_400_000;
/** More runs than this in one day fold into one "Every 15 min" row. */
export const FOLD_ABOVE = 3;

export interface WeekSource {
  id: string;
  kind: 'routine' | 'task';
  title: string;
  /** Who does it: the agent's name, or what kind of task it is. */
  owner: string;
  schedule: Record<string, unknown>;
  timezone: string;
  nextRunAt: string | null | undefined;
  route: string;
}

export interface WeekEntry {
  key: string;
  source: WeekSource;
  /** First run of the row, epoch ms. */
  at: number;
  /** Runs in this row: 1, or every run of the day when folded. */
  count: number;
  /** Last run of a folded row. */
  until: number;
  /** The saved next run is past: the daemon runs it as soon as it can. */
  due: boolean;
}

export interface WeekDay {
  /** Local date, `YYYY-MM-DD`: a stable key. */
  key: string;
  start: number;
  end: number;
  entries: WeekEntry[];
  /** 23 or 25 on a day the clocks change, else null. */
  hours: number | null;
}

// --- cron (five fields, the daemon's subset) --------------------------------

interface Cron { minutes: number[]; hours: number[]; dom: Set<number>; months: Set<number>; dow: Set<number>; domAny: boolean; dowAny: boolean }

function cronField(text: string, lo: number, hi: number): number[] | null {
  const out = new Set<number>();
  for (const part of text.split(',')) {
    const m = /^(?:(\*)|(\+?\d+)(?:-(\+?\d+))?)(?:\/(\+?\d+))?$/.exec(part);
    if (!m) return null;
    const step = m[4] === undefined ? 1 : Number(m[4]);
    const from = m[1] ? lo : Number(m[2]);
    const to = m[1] ? hi : m[3] !== undefined ? Number(m[3]) : from;
    if (step < 1 || from < lo || to > hi || to < from) return null;
    for (let v = from; v <= to; v += step) out.add(v);
  }
  return [...out].sort((a, b) => a - b);
}

export function parseCron(expr: string): Cron | null {
  const f = expr.trim().split(/\s+/);
  if (f.length !== 5) return null;
  const minutes = cronField(f[0], 0, 59);
  const hours = cronField(f[1], 0, 23);
  const dom = cronField(f[2], 1, 31);
  const months = cronField(f[3], 1, 12);
  const dow = cronField(f[4], 0, 7);
  if (!minutes || !hours || !dom || !months || !dow) return null;
  return {
    minutes, hours,
    dom: new Set(dom), months: new Set(months), dow: new Set(dow.map((d) => d % 7)),
    domAny: f[2] === '*', dowAny: f[4] === '*',
  };
}

function cronDay(c: Cron, day: Date): boolean {
  if (!c.months.has(day.getUTCMonth() + 1)) return false;
  const dom = c.dom.has(day.getUTCDate());
  const dow = c.dow.has(day.getUTCDay());
  // Both restricted: either one is enough.
  if (!c.domAny && !c.dowAny) return dom || dow;
  return dom && dow;
}

// --- occurrences ------------------------------------------------------------

/** The zone to read times in ('' is UTC), or null when this browser has no
 *  such zone. */
function readableZone(tz: string): string | null {
  const zone = tz.trim() || 'UTC';
  try {
    tzOffset(0, zone);
    return zone;
  } catch {
    return null;
  }
}

/** Every local date in `tz` that touches [from, to), as UTC midnights. */
function localDates(from: number, to: number, tz: string): Date[] {
  const first = new Date(from + tzOffset(from, tz));
  const last = to + tzOffset(to, tz);
  const out: Date[] = [];
  for (let t = Date.UTC(first.getUTCFullYear(), first.getUTCMonth(), first.getUTCDate()); t <= last; t += DAY) out.push(new Date(t));
  return out;
}

function timesOn(day: Date, hours: number[], minutes: number[], tz: string): number[] {
  const y = day.getUTCFullYear(), mo = day.getUTCMonth(), d = day.getUTCDate();
  const start = wallToInstant(y, mo, d, 0, 0, tz);
  const end = wallToInstant(y, mo, d + 1, 0, 0, tz);
  const off = tzOffset(start, tz);
  const plain = end - start === DAY && tzOffset(end - MIN, tz) === off;
  const out: number[] = [];
  if (plain) {
    for (const h of hours) for (const m of minutes) out.push(Date.UTC(y, mo, d, h, m) - off);
    return out;
  }
  if (hours.length === 24) {
    // Real time through the change: every quarter hour has one offset.
    const wanted = new Set(minutes);
    for (let block = start; block < end; block += 15 * MIN) {
      const local = Math.round((block + tzOffset(block, tz)) / MIN);
      for (let i = 0; i < 15; i++) if (wanted.has((local + i) % 60)) out.push(block + i * MIN);
    }
    return out;
  }
  for (const h of hours) for (const m of minutes) out.push(wallToInstant(y, mo, d, h, m, tz));
  return out;
}

type Rule =
  | { kind: 'once' }
  | { kind: 'interval'; every: number }
  | { kind: 'clock'; hours: number[]; minutes: number[]; runsOn: (day: Date) => boolean };

/** A whole number, or the default: the daemon reads "30" and 7.5 as unset. */
const whole = (v: unknown, unset: number): number => (typeof v === 'number' && Number.isInteger(v) ? v : unset);

/** `at` as the daemon reads it: 09:00 when unset, out-of-range values capped. */
function clockTime(at: unknown): [number, number] {
  const m = typeof at === 'string' ? /^\s*\+?(\d+)\s*(?::\s*\+?(\d+)\s*(?::.*)?)?$/.exec(at) : null;
  return m ? [Math.min(23, Number(m[1])), Math.min(59, Number(m[2] ?? 0))] : [9, 0];
}

/** What the saved cadence means, or null when the daemon never runs it. */
function readRule(schedule: Record<string, unknown>): Rule | null {
  const cadence = typeof schedule.cadence === 'string' ? schedule.cadence : 'interval';
  if (cadence === 'once') return { kind: 'once' };
  if (cadence === 'interval') return { kind: 'interval', every: Math.max(5, whole(schedule.every_min, 60)) * MIN };
  if (cadence === 'cron') {
    const cron = parseCron(typeof schedule.expr === 'string' ? schedule.expr : '');
    return cron && { kind: 'clock', hours: cron.hours, minutes: cron.minutes, runsOn: (day) => cronDay(cron, day) };
  }
  if (cadence !== 'daily' && cadence !== 'weekly') return null;
  const [h, m] = clockTime(schedule.at);
  // The saved weekday counts from Monday.
  const dow = (Math.min(6, Math.max(0, whole(schedule.weekday, 0))) + 1) % 7;
  return { kind: 'clock', hours: [h], minutes: [m], runsOn: cadence === 'weekly' ? (day) => day.getUTCDay() === dow : () => true };
}

/** When a saved schedule runs in [from, to), oldest first. A next run before
 *  `from` is left out; what follows it is not. */
export function occurrences(
  schedule: Record<string, unknown>,
  timezone: string,
  nextRunAt: string | null | undefined,
  from: number,
  to: number,
): number[] {
  const next = nextRunAt ? Date.parse(nextRunAt) : NaN;
  const rule = readRule(schedule);
  // No next run: it isn't armed (a spent one-off).
  if (!Number.isFinite(next) || !rule) return [];
  const out = new Set<number>();
  if (next >= from && next < to) out.add(next);
  if (rule.kind === 'interval') {
    // A late run keeps its place: the ones after it stay on the same steps.
    const missed = Math.max(0, Math.ceil((from - next) / rule.every));
    for (let t = next + missed * rule.every; t < to; t += rule.every) out.add(t);
  } else if (rule.kind === 'clock') {
    const tz = readableZone(timezone);
    const after = Math.max(from, next);
    // A zone this browser doesn't know: only the saved run is certain.
    if (tz && after < to) {
      for (const day of localDates(after, to, tz)) {
        if (!rule.runsOn(day)) continue;
        for (const t of timesOn(day, rule.hours, rule.minutes, tz)) if (t >= after && t < to) out.add(t);
      }
    }
  }
  return [...out].sort((a, b) => a - b);
}

/** The saved next run when it is already past, else null. */
function overdueRun(source: WeekSource, now: number): number | null {
  const next = source.nextRunAt ? Date.parse(source.nextRunAt) : NaN;
  return next < now && readRule(source.schedule) ? next : null;
}

// --- the week ---------------------------------------------------------------

const two = (n: number): string => String(n).padStart(2, '0');

/** Seven local days from `offsetDays` after today, each with what runs on it.
 *  Runs already past are not guessed at: the run history has the real ones.
 *  A saved next run that is overdue comes first today, marked `due`. */
export function buildWeek(sources: readonly WeekSource[], tz: string, now: number, offsetDays = 0): WeekDay[] {
  const zone = readableZone(tz) ?? 'UTC';
  const today = new Date(now + tzOffset(now, zone));
  const y = today.getUTCFullYear(), mo = today.getUTCMonth(), d = today.getUTCDate() + offsetDays;
  const starts = Array.from({ length: 8 }, (_, i) => wallToInstant(y, mo, d + i, 0, 0, zone));
  const days: WeekDay[] = starts.slice(0, 7).map((start, i) => {
    const date = new Date(Date.UTC(y, mo, d + i));
    const hours = (starts[i + 1] - start) / 3_600_000;
    return {
      key: `${date.getUTCFullYear()}-${two(date.getUTCMonth() + 1)}-${two(date.getUTCDate())}`,
      start, end: starts[i + 1], entries: [], hours: hours === 24 ? null : hours,
    };
  });
  const from = Math.max(now, starts[0]);
  for (const source of sources) {
    const late = offsetDays === 0 ? overdueRun(source, now) : null;
    if (late !== null) days[0].entries.push({ key: `${source.id}:${late}`, source, at: late, count: 1, until: late, due: true });
    const runs = occurrences(source.schedule, source.timezone, source.nextRunAt, from, starts[7]);
    let i = 0;
    for (const day of days) {
      const mine: number[] = [];
      while (i < runs.length && runs[i] < day.end) mine.push(runs[i++]);
      if (mine.length > FOLD_ABOVE) {
        day.entries.push({ key: `${source.id}:${day.key}`, source, at: mine[0], count: mine.length, until: mine[mine.length - 1], due: false });
      } else {
        for (const at of mine) day.entries.push({ key: `${source.id}:${at}`, source, at, count: 1, until: at, due: false });
      }
    }
  }
  for (const day of days) day.entries.sort((a, b) => a.at - b.at || compareStrings(a.source.title, b.source.title));
  return days;
}
