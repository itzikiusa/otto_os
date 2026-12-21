import type { DbQueryPlan } from '../../lib/api/types';

// Give matching statements a common phase on the wall clock. Distinct widget
// IDs must still go through the server independently for authorization.
export function refreshDelay(key: string, secs: number, now: number) {
  const period = Math.max(5000, secs * 1000);
  let phase = 0;
  for (let i = 0; i < key.length; i++) phase = (Math.imul(31, phase) + key.charCodeAt(i)) >>> 0;
  const wait = (period + phase % period - now % period) % period;
  return wait >= Math.max(5000, period * 0.5) ? wait : wait + period;
}

export function widgetDuration(ms: number, secs: number) {
  const over = secs > 0 && ms >= secs * 1000;
  const duration = ms >= 1000 ? (ms / 1000).toFixed(1) + ' s' : ms + ' ms';
  return {
    label: (over ? 'Over interval · ' : ms >= 1000 ? 'Slow · ' : '') + duration,
    slow: ms >= 1000 || over,
  };
}

export function widgetEstimate(plan: DbQueryPlan) {
  const root = plan.root;
  const rows = root.est_rows;
  if (rows != null && Number.isFinite(rows)) return { label: 'Estimated output rows', rows };
  // The MySQL adapter flattens table accesses. Do not call the sum of
  // access counts a cardinality, or confuse scan rows with output rows.
  const scan = root.children?.length === 1 ? root.children[0]?.est_rows : null;
  if (plan.engine === 'mysql' && scan != null && Number.isFinite(scan)) {
    return { label: 'Estimated table access rows (output unknown)', rows: scan };
  }
  return null;
}
