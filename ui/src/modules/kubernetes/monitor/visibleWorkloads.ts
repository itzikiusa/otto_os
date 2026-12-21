import type { K8sMonitorWorkloadRow } from '../../../lib/api/types';
import { getCollator } from '../../../lib/intlCache';

const MON_COLLATOR = getCollator();
export function restartsTotal(r: K8sMonitorWorkloadRow): number {
  return r.restarts.oom + r.restarts.crash + r.restarts.probe + r.restarts.unknown;
}
export function visibleWorkloads(
  rows: K8sMonitorWorkloadRow[], filter: string,
  sortKey: keyof K8sMonitorWorkloadRow | 'restarts_total', sortDir: number,
): K8sMonitorWorkloadRow[] {
  const q = filter.trim().toLowerCase();
  const list = rows.filter((r) => !q || r.workload.toLowerCase().includes(q) || r.namespace.toLowerCase().includes(q));
  const key = sortKey;
  const dir = sortDir;
  return list.sort((a, b) => {
    const av = key === 'restarts_total' ? restartsTotal(a) : (a[key] as number | string);
    const bv = key === 'restarts_total' ? restartsTotal(b) : (b[key] as number | string);
    if (typeof av === 'string' && typeof bv === 'string') return dir * MON_COLLATOR.compare(av, bv);
    return dir * ((av as number) - (bv as number));
  });
}
