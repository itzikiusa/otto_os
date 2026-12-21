import type { DbPlanNode, DbQueryPlan } from '../../lib/api/types';

// ClickHouse's text fallback puts arbitrary SQL in op. Never copy a server
// string outside this vocabulary, even from ostensibly structured fields.
const operators = new Set([
  'Seq Scan', 'Index Scan', 'Index Only Scan', 'Bitmap Heap Scan', 'Hash Join',
  'Merge Join', 'Nested Loop', 'Aggregate', 'Limit', 'Sort', 'Hash', 'Gather',
  'Gather Merge', 'Unique', 'Append', 'Materialize', 'Result', 'query_block',
  'ALL', 'ref', 'eq_ref', 'const', 'index', 'range', 'table', 'IXSCAN', 'FETCH',
  'COLLSCAN', 'SORT', 'Expression', 'ReadFromMergeTree', 'Filter', 'Aggregating',
]);

export function sanitizedPlan(plan: DbQueryPlan) {
  const engine = ['mysql','postgres','clickhouse','mongodb'].includes(plan.engine) ? plan.engine : 'database';
  const lines = ['Query plan · ' + engine + ' · estimated rows'];
  const walk = (node: DbPlanNode, depth: number) => {
    if (lines.length > 120) return;
    const op = operators.has(node.op) ? node.op : 'Other operator';
    const rows = node.est_rows;
    const count = rows != null && Number.isFinite(rows) && rows >= 0 ? String(Math.round(rows)) : 'unknown';
    lines.push('  '.repeat(Math.min(depth, 20)) + op + ' · ' + count);
    for (const child of node.children ?? []) walk(child, depth + 1);
  };
  walk(plan.root, 0);
  if (lines.length > 120) lines.push('Plan limited to 120 operators.');
  return lines.join('\n');
}
