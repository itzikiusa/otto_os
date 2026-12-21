import { scanTopLevel, stripSqlComments } from '../../lib/stores/database/statement.ts';
import type { QueryResult, SchemaNode } from '../../lib/api/types';

export function orderRisk(statement: string, keys: readonly string[]) {
  const sql = stripSqlComments(statement).trim().replace(/;$/, '');
  const hits = scanTopLevel(sql);
  const index = hits.findIndex(h => h.kw === 'order by');
  if (index < 0) return { label: 'unordered', note: 'Without an ORDER BY, row order can shift between pages' };
  const terms = sql.slice(hits[index].end, hits[index + 1]?.idx).split(',').map(term =>
    term.trim().replace(/\s+nulls\s+(first|last)$/i,'').replace(/\s+(asc|desc)$/i,'').replace(/^([\w"`]+\.)?["`]?([\w$]+)["`]?$/, '$2'));
  const missing = keys.filter(k => !terms.includes(k));
  if (!keys.length) return { label: 'check ties', note: 'Unique order unknown. Add a unique key to ORDER BY so tied rows stay on the same page.' };
  if (missing.length) return { label: 'ties possible', note: 'Include the remaining primary key columns in ORDER BY to break ties — ' + missing.join(', ') };
  return null;
}

export function precisionRisk(value: unknown) {
  const text = String(value).trim();
  if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[Ee][+-]?\d+)?$/.test(text)) return false;
  return text.split(/[Ee]/)[0].replace(/[+.\-]/g,'').replace(/^0+/,'').length > 15;
}

export function redisCoverage(totalHint: string | undefined, nodes: readonly SchemaNode[], filtered: boolean) {
  const total = Number(totalHint?.match(/^(\d+) keys$/)?.[1]);
  let seen = 0;
  for (const n of nodes) {
    if (n.kind === 'key') seen++;
    else if (n.kind === 'key_namespace') seen += Number.parseInt(n.detail ?? '0', 10) || 0;
  }
  if (!seen) return '';
  if (filtered) return seen + ' matching keys shown';
  const estimate = total > 0 && seen <= total ? ' · ≈' + Math.floor(100 * seen / total) + '% of last count' : '';
  return seen + ' keys sampled' + estimate + (seen > total ? ' · count changed' : '');
}

export function fieldTypes(result: QueryResult) {
  return result.columns.map((col, ci) => {
    const types = new Map<string, number>();
    for (const row of result.rows) {
      const value = row[ci];
      const type = value == null ? 'null or absent' : Array.isArray(value) ? 'array' : typeof value;
      types.set(type, (types.get(type) ?? 0) + 1);
    }
    return { name: col.name, summary: [...types].map(([name,n]) => name + ' ' + n + ' (' + Math.round(n*100/result.rows.length) + '%)').join(' · ') };
  });
}
