// "Fill selection" over the results grid (C-283, C-289): copy the top value
// down, continue a series, or generate values (UUID v4 / v7, the current time,
// 1…N). Pure planning — the edit flow parks the planned values as drafts in one
// undo step, review-gated like any edit — so node tests import it.
import { newId } from '../../lib/id.ts';

export type FillKind = 'copy' | 'series' | 'uuid4' | 'uuid7' | 'now' | 'seq';
export type CellRef = { rowIdx: number; colIdx: number };

/** A UUID v7 for `ms` with `seq` in its 12-bit counter, so values made in one
 *  millisecond still sort in order. */
export function uuidV7(ms: number, seq: number, rand = crypto.getRandomValues(new Uint8Array(8))): string {
  const h = ms.toString(16).padStart(12, '0').slice(-12) + '7' + (seq & 0xfff).toString(16).padStart(3, '0');
  const r = Array.from(rand, (x, i) => (i === 0 ? (x & 0x3f) | 0x80 : x).toString(16).padStart(2, '0')).join('');
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${r.slice(0, 4)}-${r.slice(4)}`;
}

const pad2 = (n: number) => String(n).padStart(2, '0');
const DATE = /^(\d{4})-(\d{2})-(\d{2})(.*)$/;

/** The value `k` steps after `a` in the series `a`, `b` (`b` absent: a step
 *  of 1). Integers keep their zero padding (001, 002 → 003), decimals their
 *  scale, dates step by whole days (2026-01-31 → 2026-02-01, a time part is
 *  kept). Anything else is not a series: null. */
export function seriesAt(a: string, b: string | null | undefined, k: number): string | null {
  const num = /^-?\d+(\.\d+)?$/;
  if (num.test(a) && (b == null || num.test(b))) {
    const scale = Math.max((a.split('.')[1] ?? '').length, (b?.split('.')[1] ?? '').length);
    const big = (s: string) => BigInt(s.replace('.', '') + '0'.repeat(scale - (s.split('.')[1] ?? '').length));
    const v = big(a) + (b == null ? 10n ** BigInt(scale) : big(b) - big(a)) * BigInt(k);
    const neg = v < 0n;
    let s = (neg ? -v : v).toString().padStart(scale + 1, '0');
    if (scale) s = `${s.slice(0, -scale)}.${s.slice(-scale)}`;
    const width = /^-?0\d/.test(a) ? a.replace('-', '').split('.')[0].length : 0;
    return (neg ? '-' : '') + s.padStart(width + (scale ? scale + 1 : 0), '0');
  }
  const da = DATE.exec(a);
  const db = b == null ? null : DATE.exec(b);
  if (!da || (b != null && !db)) return null;
  const day = (m: RegExpExecArray) => Date.UTC(+m[1], +m[2] - 1, +m[3]) / 864e5;
  const d = new Date((day(da) + (db ? day(db) - day(da) : 1) * k) * 864e5);
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())}${da[4]}`;
}

/** The values to park, per column of `cells` (rows in the given order).
 *  `copy` / `series` keep the seed cells (the first one, or two for a series
 *  whose second cell continues the first) and fill the rest; the generators
 *  fill every cell. `valueAt` is what a cell shows now (null = NULL). */
export function planFill(kind: FillKind, cells: readonly CellRef[], valueAt: (c: CellRef) => string | null, now = new Date()): (CellRef & { value: string | null })[] {
  const byCol = new Map<number, CellRef[]>();
  for (let i = 0; i < cells.length; i++) {
    const c = cells[i];
    let bucket = byCol.get(c.colIdx);
    if (!bucket) {
      bucket = [];
      byCol.set(c.colIdx, bucket);
    }
    bucket.push(c);
  }
  const stamp = `${now.getFullYear()}-${pad2(now.getMonth() + 1)}-${pad2(now.getDate())} ${pad2(now.getHours())}:${pad2(now.getMinutes())}:${pad2(now.getSeconds())}`;
  const out: (CellRef & { value: string | null })[] = [];
  for (const col of byCol.values()) {
    const [a, b] = [valueAt(col[0]), col.length > 2 ? valueAt(col[1]) : null];
    const two = kind === 'series' && a !== null && b !== null && seriesAt(a, b, 1) !== null;
    col.forEach((c, i) => {
      if ((kind === 'copy' || kind === 'series') && i < (two ? 2 : 1)) return;
      const value =
        kind === 'copy' ? a
        : kind === 'series' ? (a === null ? null : (seriesAt(a, two ? b : null, i) ?? a))
        : kind === 'uuid4' ? newId()
        : kind === 'uuid7' ? uuidV7(now.getTime() + Math.floor(i / 4096), i % 4096)
        : kind === 'now' ? stamp
        : String(i + 1);
      out.push({ ...c, value });
    });
  }
  return out;
}

/** The "Fill selection" submenu rows; `run` parks a kind's plan. */
export function fillMenu(run: (kind: FillKind) => void): { label: string; action: () => void }[] {
  const rows: [FillKind, string][] = [['copy', 'Copy the top value down'], ['series', 'Continue the series (1, 2 → 3 · dates by day)'], ['seq', 'Number 1…N'], ['uuid4', 'UUID v4'], ['uuid7', 'UUID v7 (time-ordered)'], ['now', 'Current date and time']];
  return rows.map(([kind, label]) => ({ label, action: () => run(kind) }));
}
