import type { QueryResult } from '../../lib/api/types';
import { isReleased } from '../../lib/stores/db-result-budget.ts';

export function displayField(value: unknown) {
  if (value === undefined) return 'Missing field';
  if (value === null) return 'NULL';
  return JSON.stringify(value);
}

function canonical(value: unknown): string {
  return JSON.stringify(value, (_, item) => item && typeof item === 'object' && !Array.isArray(item)
    ? Object.fromEntries(Object.keys(item).sort().map(k => [k, item[k]]))
    : item);
}

function keyed(result: QueryResult, keys: string[]) {
  if (result.masked || result.cells_truncated || isReleased(result)) throw new Error('Use complete, unmasked pages to compare keys.');
  const cols = new Map(result.columns.map((c, i) => [c.name, i]));
  if (cols.size !== result.columns.length) throw new Error('Give duplicate column names distinct aliases.');
  const indexes = keys.map(k => cols.get(k));
  if (indexes.some(i => i === undefined)) throw new Error('Choose keys available in both results.');
  const rows = new Map<string, unknown[]>();
  for (const row of result.rows) {
    const values = indexes.map(i => row[i!]);
    if (values.some(v => v == null)) throw new Error('Keys must be present and non-null in every row.');
    const key = canonical(values);
    if (rows.has(key)) throw new Error('Duplicate key on this page. Add another column.');
    rows.set(key, row);
  }
  return { cols, rows };
}

export function comparePages(a: QueryResult, b: QueryResult, keys: string[]) {
  if (!keys.length) throw new Error('Select one or more keys.');
  const left = keyed(a, keys);
  const right = keyed(b, keys);
  const columns = new Set([...left.cols.keys(), ...right.cols.keys()]);
  const differences: { key:string; field:string; before:string; after:string }[] = [];
  let count = 0;
  for (const key of new Set([...left.rows.keys(), ...right.rows.keys()])) {
    const l = left.rows.get(key), r = right.rows.get(key);
    if (!l || !r) {
      count++;
      if (differences.length < 200) differences.push({ key, field: 'Row', before:l ? 'Present' : 'Missing', after:r ? 'Present' : 'Missing' });
      continue;
    }
    for (const field of columns) {
      const before = l[left.cols.get(field) ?? -1], after = r[right.cols.get(field) ?? -1];
      if (before === after || canonical(before) === canonical(after)) continue;
      count++;
      if (differences.length < 200) differences.push({key,field,before:displayField(before),after:displayField(after)});
    }
  }
  return { count, differences };
}
