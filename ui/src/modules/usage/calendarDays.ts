// Pure UTC YYYY-MM-DD calendar-axis helper for Usage daily charts.
// Fills intervening zero-use dates across the requested window so bars stay on
// an honest calendar scale and the Day picker can inspect zero-spend days too.

const DAY_MS = 86_400_000;

/** Parse a `YYYY-MM-DD` string into UTC midnight epoch ms, or null if invalid. */
export function parseUtcDay(day: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
  if (!m) return null;
  const y = Number(m[1]);
  const mo = Number(m[2]) - 1;
  const d = Number(m[3]);
  const t = Date.UTC(y, mo, d);
  const dt = new Date(t);
  if (dt.getUTCFullYear() !== y || dt.getUTCMonth() !== mo || dt.getUTCDate() !== d) return null;
  return t;
}

/** Format a UTC midnight timestamp as `YYYY-MM-DD`. */
export function formatUtcDay(ms: number): string {
  const dt = new Date(ms);
  return Number.isNaN(dt.getTime()) ? '' : dt.toISOString().slice(0, 10);
}

/** Build a contiguous ascending list of `YYYY-MM-DD` calendar dates spanning
 *  the requested `days` window and covering every date in `observedDays`.
 *  Returns `[]` when `observedDays` has no valid dates so empty windows keep
 *  their empty state. */
export function calendarDayRange(
  days: number,
  observedDays: readonly string[],
  todayUtc?: string,
): string[] {
  const validMs: number[] = [];
  for (const d of observedDays) {
    const t = parseUtcDay(d);
    if (t !== null) validMs.push(t);
  }
  if (validMs.length === 0) return [];

  let minObs = validMs[0];
  let maxObs = validMs[0];
  for (let i = 1; i < validMs.length; i++) {
    if (validMs[i] < minObs) minObs = validMs[i];
    if (validMs[i] > maxObs) maxObs = validMs[i];
  }

  const windowDays = Math.max(1, Math.min(366, Math.round(days || 1)));
  const todayMs =
    (todayUtc ? parseUtcDay(todayUtc) : null) ??
    parseUtcDay(new Date().toISOString().slice(0, 10)) ??
    maxObs;

  // Anchor to today UTC when all observed data falls within the live window
  // (up to 1 day ahead for local-timezone offsets); otherwise anchor to the
  // latest observed date (e.g. historical snapshots or deterministic tests).
  let endMs = maxObs;
  if (todayMs >= maxObs && todayMs - minObs < windowDays * DAY_MS) {
    endMs = todayMs;
  }
  const windowStartMs = endMs - (windowDays - 1) * DAY_MS;
  const startMs = Math.min(minObs, windowStartMs);

  const out: string[] = [];
  for (let t = startMs; t <= endMs; t += DAY_MS) {
    out.push(formatUtcDay(t));
  }
  return out;
}
