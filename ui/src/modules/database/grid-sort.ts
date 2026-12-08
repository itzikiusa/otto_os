// The results grid's in-memory sort over the filtered view (C-218: several
// keys — Shift+click a header adds one). Type-aware per key: numeric compare
// when both sides are numbers (exact for 64-bit digit strings), else one
// case-insensitive collator; NULL / undefined / complex values sort last in
// either direction. Each value's key is computed ONCE per sort, not per
// comparison (~1.7M comparisons at 100k rows). Pure, so node tests import it.
import { bsonScalar } from '../../lib/jsonTree/bson.ts';
import { exactIntTie } from './sort-keys.ts';

export type SortKey = { col: number; dir: 'asc' | 'desc' };

function numericVal(v: unknown): number | null {
  if (typeof v === 'number') return Number.isFinite(v) ? v : null;
  if (typeof v === 'bigint') return Number(v);
  if (typeof v === 'string' && v.trim() !== '' && /^-?\d+(\.\d+)?$/.test(v.trim())) return Number(v);
  return null;
}
/** NULL / undefined / objects (not a BSON scalar) are "empty" → always last regardless of direction. */
function isEmptyVal(v: unknown): boolean {
  return v === null || v === undefined || (typeof v === 'object' && bsonScalar(v) === null);
}

// ONE collator for every comparison: `localeCompare(…, { sensitivity })`
// built a fresh collator per call in JSC — ~1.5 s to sort 100k strings.
const SORT_COLLATOR = new Intl.Collator(undefined, { sensitivity: 'base' });

/** `base` ordered by `keys` (first key first; a tie falls to the next, then to the original order). */
export function sortView<T extends { row: unknown[] }>(base: readonly T[], keys: readonly SortKey[]): T[] {
  const n = base.length;
  const ks = keys.map(({ col, dir }) => {
    const empty = new Uint8Array(n);
    const nums = new Float64Array(n);
    const isNum = new Uint8Array(n);
    const strs: string[] = new Array(n);
    for (let i = 0; i < n; i++) {
      const v = base[i].row[col];
      if (isEmptyVal(v)) {
        empty[i] = 1;
        strs[i] = '';
        continue;
      }
      const num = numericVal(v);
      if (num !== null) {
        isNum[i] = 1;
        nums[i] = num;
      }
      strs[i] = String(v);
    }
    return { col, factor: dir === 'asc' ? 1 : -1, empty, nums, isNum, strs };
  });
  const order = new Array<number>(n);
  for (let i = 0; i < n; i++) order[i] = i;
  order.sort((a, b) => {
    for (const k of ks) {
      // Empty values pinned to the bottom in BOTH directions.
      if (k.empty[a] || k.empty[b]) {
        if (k.empty[a] && k.empty[b]) continue;
        return k.empty[a] ? 1 : -1;
      }
      // Equal doubles may be distinct 64-bit ids (exact digit strings): order those exactly.
      const cmp = k.isNum[a] && k.isNum[b] ? k.nums[a] - k.nums[b] || exactIntTie(base[a].row[k.col], base[b].row[k.col]) : SORT_COLLATOR.compare(k.strs[a], k.strs[b]);
      if (cmp !== 0) return cmp * k.factor;
    }
    return a - b; // stable tiebreak
  });
  return order.map((i) => base[i]);
}

/** Shift+click on header `col` while `primary` sorts: add it as the next key
 *  (ascending), flip it to descending, then drop it. */
export function toggleThen(then: readonly SortKey[], col: number): SortKey[] {
  const k = then.find((x) => x.col === col);
  if (!k) return [...then, { col, dir: 'asc' }];
  return k.dir === 'asc' ? then.map((x) => (x === k ? { col, dir: 'desc' } : x)) : then.filter((x) => x !== k);
}
