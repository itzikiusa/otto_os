import { getDateTimeFormat } from './intlCache.ts';
// Wall-clock time in an IANA zone, by the daemon's daylight-saving rules
// (otto-core cadence.rs resolve_local): the one place the UI turns "09:00 in
// Europe/London" into an instant. Used by the routine form's next-run preview
// and by the week view of the schedule.

const tzFmtCache = new Map<string, Intl.DateTimeFormat>();
const TZ_FMT_CACHE_MAX = 64;

function tzFormatter(tz: string): Intl.DateTimeFormat {
  let fmt = tzFmtCache.get(tz);
  if (!fmt) {
    fmt = getDateTimeFormat('en-US', {
      timeZone: tz,
      hourCycle: 'h23',
      year: 'numeric',
      month: 'numeric',
      day: 'numeric',
      hour: 'numeric',
      minute: 'numeric',
      second: 'numeric',
    });
    if (tzFmtCache.size >= TZ_FMT_CACHE_MAX) tzFmtCache.clear();
    tzFmtCache.set(tz, fmt);
  }
  return fmt;
}

/** `tz`'s offset from UTC at `at`, in ms. */
export function tzOffset(at: number, tz: string): number {
  const parts = tzFormatter(tz).formatToParts(new Date(at));
  let year = 0, month = 0, day = 0, hour = 0, minute = 0, second = 0;
  for (let i = 0; i < parts.length; i++) {
    const p = parts[i];
    switch (p.type) {
      case 'year': year = Number(p.value); break;
      case 'month': month = Number(p.value); break;
      case 'day': day = Number(p.value); break;
      case 'hour': hour = Number(p.value); break;
      case 'minute': minute = Number(p.value); break;
      case 'second': second = Number(p.value); break;
    }
  }
  return Date.UTC(year, month - 1, day, hour % 24, minute, second) - at;
}

/** The instant of a wall-clock time in `tz` (`mo` counts from 0): an
 *  ambiguous fall-back time takes the earlier instant; one in a
 *  spring-forward gap, the moment the clock jumps. */
export function wallToInstant(y: number, mo: number, d: number, h: number, mi: number, tz: string): number {
  const guess = Date.UTC(y, mo, d, h, mi);
  // The offsets either side of any transition that day.
  const offs = [tzOffset(guess - 86_400_000, tz), tzOffset(guess + 86_400_000, tz)];
  const valid = offs.map((o) => guess - o).filter((t) => tzOffset(t, tz) === guess - t);
  if (valid.length > 0) return Math.min(...valid);
  // In the gap: binary-search the jump (transitions fall on whole minutes).
  let lo = Math.min(guess - offs[0], guess - offs[1]);
  let hi = Math.max(guess - offs[0], guess - offs[1]);
  const after = tzOffset(hi, tz);
  while (hi - lo > 60_000) {
    const mid = lo + Math.floor((hi - lo) / 120_000) * 60_000;
    if (tzOffset(mid, tz) === after) hi = mid;
    else lo = mid;
  }
  return hi;
}
