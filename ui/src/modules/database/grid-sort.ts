import { getCollator } from '../../lib/intlCache.ts';
// The results grid's in-memory sort over the filtered view (C-218: several
// keys — Shift+click a header adds one). Type-aware per key: numeric compare
// within a numeric group (exact for plain decimal strings), then one
// case-insensitive collator; NULL / undefined / complex values sort last in
// either direction. Each value's key is computed ONCE per sort, not per
// comparison (~1.7M comparisons at 100k rows). Pure, so node tests import it.
import { bsonScalar } from '../../lib/jsonTree/bson.ts';
import { exactNumericTie } from './sort-keys.ts';

export type SortKey = { col: number; dir: 'asc' | 'desc' };

function numericVal(v: unknown): number | null {
  if (typeof v === 'number') return Number.isFinite(v) ? v : null;
  if (typeof v === 'bigint') return Number(v);
  if (typeof v === 'string' && v.trim() !== '' && /^-?\d+(\.\d+)?$/.test(v.trim())) return Number(v);
  return null;
}
// BSON scalars travel as objects. Use their scalar keys, since String(v)
// would tie every date, ObjectId and large integer as "[object Object]".
function sortScalar(v: unknown): unknown {
  if (!v || typeof v !== 'object') return v;
  const display = bsonScalar(v);
  if (display === null) return null;
  return '$numberLong' in v ? v.$numberLong : display;
}

// ONE collator for every comparison: `localeCompare(…, { sensitivity })`
// built a fresh collator per call in JSC — ~1.5 s to sort 100k strings.
const SORT_COLLATOR = getCollator(undefined, { sensitivity: 'base' });

/** `base` ordered by `keys` (first key first; a tie falls to the next, then to the original order). */
export function sortView<T extends { row: unknown[] }>(base: readonly T[], keys: readonly SortKey[]): T[] {
  const n = base.length;
  const ks = keys.map(({ col, dir }) => {
    const empty = new Uint8Array(n);
    const nums = new Float64Array(n);
    const isNum = new Uint8Array(n);
    const strs: string[] = new Array(n);
    for (let i = 0; i < n; i++) {
      const v = sortScalar(base[i].row[col]);
      if (v == null) {
        empty[i] = 1;
        strs[i] = '';
        continue;
      }
      const num = numericVal(v);
      if (num !== null) {
        isNum[i] = 1;
        nums[i] = num;
      }
      strs[i] = num === null ? String(v) : String(v).trim();
    }
    return { factor: dir === 'asc' ? 1 : -1, empty, nums, isNum, strs };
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
      // Mixing lexical and numeric comparisons pairwise is non-transitive
      // (2 < 10 < "11a" < 2). Keep numbers together in either direction.
      if (k.isNum[a] !== k.isNum[b]) return k.isNum[a] ? -k.factor : k.factor;
      const cmp = k.isNum[a]
        ? k.nums[a] - k.nums[b] || exactNumericTie(k.strs[a], k.strs[b])
        : SORT_COLLATOR.compare(k.strs[a], k.strs[b]);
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
