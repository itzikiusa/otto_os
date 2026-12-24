import { clockText, formatNumber } from '../../lib/intlCache.ts';
import { shortDay } from './shortDay.ts';
// Token buckets (input · cache write · cache read · output) and the labels the
// Usage page's pieces share, so the chart, the "Where it went" rows and the
// sessions list split tokens the same way and in the same colours.

export interface TokenParts {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
}

const TOKEN_CATS = [
  { id: 'input', label: 'Input', color: 'var(--cat-1)', pick: (o: TokenParts) => o.input_tokens },
  { id: 'cache_write', label: 'Cache write', color: 'var(--cat-2)', pick: (o: TokenParts) => o.cache_write_tokens },
  { id: 'cache_read', label: 'Cache read', color: 'var(--cat-3)', pick: (o: TokenParts) => o.cache_read_tokens },
  { id: 'output', label: 'Output', color: 'var(--cat-4)', pick: (o: TokenParts) => o.output_tokens },
] as const;

export interface Seg {
  id: (typeof TOKEN_CATS)[number]['id'];
  label: string;
  color: string;
  v: number;
  pct: number;
}

export function tokenSegs(o: TokenParts): Seg[] {
  const total = o.input_tokens + o.output_tokens + o.cache_read_tokens + o.cache_write_tokens;
  return TOKEN_CATS.map((c) => {
    const v = c.pick(o);
    return { id: c.id, label: c.label, color: c.color, v, pct: total > 0 ? (v / total) * 100 : 0 };
  });
}

/** "Input 1,200 · Cache write 300 · …" — a row's tooltip. */
export function breakdownTitle(o: TokenParts): string {
  return tokenSegs(o)
    .map((s) => `${s.label} ${Number.isFinite(s.v) ? formatNumber(s.v) : 'Not reported'}`)
    .join(' · ');
}

/** The summary carries the same four numbers under total_* names. */
export function summaryParts(s: {
  total_input_tokens: number;
  total_output_tokens: number;
  total_cache_read_tokens: number;
  total_cache_write_tokens: number;
}): TokenParts {
  return {
    input_tokens: s.total_input_tokens,
    output_tokens: s.total_output_tokens,
    cache_read_tokens: s.total_cache_read_tokens,
    cache_write_tokens: s.total_cache_write_tokens,
  };
}

export { shortDay };

/** An activity time as "2026-06-16 14:32:05.123" wall time, to show and to sort
 *  by. Measured sessions carry the daemon's own wall time and no zone, so that
 *  stays as stored. Sessions without token data carry an instant ("…Z"), which
 *  moves to the reader's time zone, date included. */
export function activityTime(at: string): string {
  const wall = at.replace('T', ' ');
  if (!/T\d{2}:\d{2}.*(?:Z|[+-]\d{2}:?\d{2})$/i.test(at)) return wall;
  const d = new Date(at);
  if (Number.isNaN(d.getTime())) return wall;
  const two = (n: number): string => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}.${String(d.getMilliseconds()).padStart(3, '0')}`;
}

/** "16 Jun, 14:32", or "Jun 16, 2:32 PM" where the reader's locale writes it so
 *  (the date matters in a window of up to 180 days). */
export function fmtLastActive(at: string, locale?: Intl.LocalesArgument): string {
  const m = activityTime(at).match(/^\d{4}-\d{2}-\d{2} (\d{2}:\d{2})/);
  return m ? `${shortDay(m[0], locale)}, ${clockText(m[1], locale)}` : at;
}
