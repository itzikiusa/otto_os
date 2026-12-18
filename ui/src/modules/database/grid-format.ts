// Pure column-shape helpers for the results grid (GridView / RowDetail /
// ResultsGrid). No Svelte, no DOM — unit-tested in unit/dbGridFormat.test.ts.

// Self-contained on purpose (node:test imports it directly, without a bundler).
export { columnZone, type ColumnZone } from './temporal-zone.ts';
import { bsonScalar } from '../../lib/jsonTree/bson.ts';
import { isNumericType } from '../../lib/database/filter-chips.ts';

/** Structured (object/array) and not a one-key Extended-JSON scalar sentinel
 *  (`{"$oid": …}`, `{"$date": …}` …) — the classification `isComplex` makes in
 *  results-format, without its toast-store import. */
function isComplex(v: unknown): boolean {
  if (v === null || typeof v !== 'object') return false;
  if (Array.isArray(v)) return true;
  const keys = Object.keys(v as object);
  return !(keys.length === 1 && keys[0].startsWith('$'));
}

/** How a column's values are laid out: numbers right-aligned in tabular
 *  figures, JSON as a link-styled summary, everything else left-aligned. */
export type ColumnKind = 'num' | 'bool' | 'json' | 'time' | 'text';

const BOOL_RE = /^(?:nullable\()?\s*(?:bool(?:ean)?|bit\(1\)|tinyint\(1\))/i;
const TIME_RE = /^(?:nullable\()?\s*(?:date(?:time\d*)?|timestamp(?:tz)?|time(?:tz)?|interval|year)\b/i;
const JSON_RE = /^(?:nullable\()?\s*(?:jsonb?|object|array|map|tuple)\b/i;

/** A batch result set's switcher label (C-215): its leading comment, else the
 *  first table it reads (`FROM` / `JOIN` / `INTO` / `UPDATE` / `db.<coll>`),
 *  else "Result N"; long labels are cut in the middle at 24 chars. `preview`
 *  is the server's one-line statement preview (newlines collapsed). */
export function resultSetLabel(preview: string | null | undefined, i: number): string {
  const s = (preview ?? '').trim();
  const comment = /^--\s*(.+?)(?:\s+(?=(?:select|with|insert|update|delete|replace|set|show|explain|create|alter|drop|call|values|db\.)\b)|$)/i.exec(s)?.[1]
    ?? /^\/\*\s*(.+?)\s*\*\//.exec(s)?.[1];
  const table = /^db\.([\w$-]+)\./.exec(s)?.[1] ?? /\b(?:from|join|into|update)\s+([`"[]?[\w$.`"\]]+)/i.exec(s)?.[1]?.replace(/[`"[\]]/g, '');
  const label = comment || table || `Result ${i + 1}`;
  return label.length > 24 ? `${label.slice(0, 11)}…${label.slice(-12)}` : label;
}

/** The image type a binary cell's leading bytes announce (PNG, JPEG, GIF,
 *  WebP), else null — the cell viewer previews those. */
export function imageMime(b: Uint8Array): string | null {
  const at = (sig: number[], off = 0): boolean => sig.every((x, i) => b[off + i] === x);
  if (at([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) return 'image/png';
  if (at([0xff, 0xd8, 0xff])) return 'image/jpeg';
  if (at([0x47, 0x49, 0x46, 0x38]) && (b[4] === 0x37 || b[4] === 0x39) && b[5] === 0x61) return 'image/gif';
  if (at([0x52, 0x49, 0x46, 0x46]) && at([0x57, 0x45, 0x42, 0x50], 8)) return 'image/webp';
  return null;
}

/**
 * Classify a column from its engine type hint, falling back to a sample of
 * its values (Mongo / Redis / computed columns carry no type). A boolean
 * `tinyint(1)` is checked before the integer rule so MySQL flags read as
 * flags; UNSIGNED / ZEROFILL suffixes don't matter (prefix match).
 */
export function columnKind(typeHint: string | null | undefined, sample: unknown[] = []): ColumnKind {
  const t = (typeHint ?? '').trim();
  if (t) {
    if (BOOL_RE.test(t)) return 'bool';
    if (isNumericType(t)) return 'num';
    if (TIME_RE.test(t)) return 'time';
    if (JSON_RE.test(t)) return 'json';
    return 'text';
  }
  let seen = 0;
  let nums = 0;
  let bools = 0;
  let objs = 0;
  for (const v of sample) {
    if (v === null || v === undefined) continue;
    seen += 1;
    if (typeof v === 'number' || typeof v === 'bigint') nums += 1;
    else if (typeof v === 'boolean') bools += 1;
    else if (isComplex(v)) objs += 1;
    if (seen >= 50) break;
  }
  if (seen === 0) return 'text';
  if (nums === seen) return 'num';
  if (bools === seen) return 'bool';
  if (objs === seen) return 'json';
  return 'text';
}

/** Width (in `ch`) of the row-number column. It depends ONLY on how many rows
 *  there are — never on whether the result turned out editable — so the async
 *  editability probe can't widen it after first paint (the "table jumps"
 *  bug). The selection checkbox slot is always reserved. */
export function rowNumberWidthCh(totalRows: number): number {
  const digits = String(Math.max(1, totalRows)).length;
  return Math.max(3, digits) + 1;
}

/** A display order with the pinned columns (still shown) moved to the front, in pin order. */
export function pinFirst(base: number[], pinned: readonly number[]): number[] {
  if (pinned.length === 0) return base;
  const baseSet = new Set(base);
  const pinnedSet = new Set(pinned);
  return [...pinned.filter((ci) => baseSet.has(ci)), ...base.filter((ci) => !pinnedSet.has(ci))];
}

/** Move `from` to `to` in a column order (display positions). */
export function moveColumn(order: number[], from: number, to: number): number[] {
  if (from === to || from < 0 || to < 0 || from >= order.length || to >= order.length) return order;
  const next = order.slice();
  const [c] = next.splice(from, 1);
  next.splice(to, 0, c);
  return next;
}

// ── Hidden columns (header menu → Hide column; per query tab, not persisted) ──

/** `hidden` plus `name`, or null when that would hide the last visible column
 *  (a grid with no header left has nothing to right-click to show them again). */
export function hideColumn(hidden: readonly string[], name: string, all: readonly string[]): string[] | null {
  if (hidden.includes(name) || !all.includes(name)) return null;
  const next = [...hidden, name];
  const nextSet = new Set(next);
  return all.some((n) => !nextSet.has(n)) ? next : null;
}

/** A display order (original column indexes) without the hidden columns. */
export function visibleOrder(order: number[], columns: readonly { name: string }[], hidden: readonly string[]): number[] {
  if (!hidden.length) return order;
  const hiddenSet = new Set(hidden);
  return order.filter((i) => !hiddenSet.has(columns[i]?.name ?? ''));
}

/** A drag among the VISIBLE columns produced `moved`; keep the hidden ones
 *  (in their previous relative order) after it, so showing them again doesn't
 *  reset the order the user arranged. */
export function withHidden(moved: number[], full: number[]): number[] {
  const seen = new Set(moved);
  return [...moved, ...full.filter((i) => !seen.has(i))];
}

/** Case-insensitive "contains" match for the header filter row; `NULL` /
 *  `!NULL` / `=exact` / `>n` `<n` are the few operators worth typing. */
export function cellMatchesFilter(display: string, isNull: boolean, raw: string): boolean {
  const q = raw.trim();
  if (!q) return true;
  const lower = q.toLowerCase();
  if (lower === 'null') return isNull;
  if (lower === '!null' || lower === 'not null') return !isNull;
  if (isNull) return false;
  if (q.startsWith('=')) return display === q.slice(1).trim();
  const cmp = /^(>=|<=|>|<)\s*(-?\d+(?:\.\d+)?)$/.exec(q);
  if (cmp) {
    const n = Number(display);
    if (!Number.isFinite(n)) return false;
    const b = Number(cmp[2]);
    switch (cmp[1]) {
      case '>':
        return n > b;
      case '<':
        return n < b;
      case '>=':
        return n >= b;
      default:
        return n <= b;
    }
  }
  return display.toLowerCase().includes(lower);
}

/** Split a cell's display text around every (case-insensitive) occurrence of
 *  the toolbar search `needleLc` (already lower-cased) so the hits can render
 *  as <mark>. No needle → the whole text as one plain segment. */
export function highlightParts(text: string, needleLc: string | null): { t: string; hit: boolean }[] {
  if (!needleLc) return [{ t: text, hit: false }];
  const lc = text.toLowerCase();
  const out: { t: string; hit: boolean }[] = [];
  let i = 0;
  let found = lc.indexOf(needleLc);
  while (found !== -1) {
    if (found > i) out.push({ t: text.slice(i, found), hit: false });
    out.push({ t: text.slice(found, found + needleLc.length), hit: true });
    i = found + needleLc.length;
    found = lc.indexOf(needleLc, i);
  }
  if (i < text.length) out.push({ t: text.slice(i), hit: false });
  return out.length ? out : [{ t: text, hit: false }];
}

export const MIN_CH = 6;
const MAX_CH = 48;
const WIDTH_SAMPLE = 200;

/** Auto width (ch) of result column `ci`: header (name OR type — they sit on
 *  two lines; one line in a mini grid) + cell content over up to 200 rows,
 *  clamped to [MIN_CH, MAX_CH]. NULLs never widen a column. PK badge room is
 *  reserved for EVERY column so the badge landing after the editability probe
 *  can't reflow the header. */
export function autoWidthCh(col: { name: string; type_hint?: string | null }, rows: readonly unknown[][], ci: number, mini: boolean): number {
  let max = mini
    ? col.name.length + (col.type_hint ? col.type_hint.length + 2 : 0)
    : Math.max(col.name.length + 5, (col.type_hint ?? '').length + 1);
  const n = Math.min(rows.length, WIDTH_SAMPLE);
  for (let r = 0; r < n; r++) {
    const v = rows[r][ci];
    if (v === null || v === undefined) continue;
    // Never serialize a complex value just to MEASURE it (a Mongo document can
    // be ~90KB); sentinels measure by their rendered form, scalars exactly.
    const b = bsonScalar(v);
    const len = b !== null ? b.length : isComplex(v) ? MAX_CH : String(v).length;
    if (len > max) max = len;
    if (max >= MAX_CH) break; // already clamped
  }
  // +4 ch: the cell's 20px of horizontal padding plus a little air.
  return Math.max(MIN_CH, Math.min(MAX_CH, max + 4));
}

/** First display position whose right edge is past `x` (binary search). */
export function edgeAt(edges: readonly number[], x: number): number {
  let lo = 0;
  let hi = edges.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (edges[mid] < x) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}
