import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import type { K8sFleetEventSort, K8sFleetGroup, K8sFleetSeriesBy, K8sFleetSortKey } from '../../../lib/api/types';
import { WINDOWS, isWindow } from './monitor-util.ts';

// One JSON blob: filters + table/event ordering. Anything malformed falls
// back field-by-field so an older blob never breaks the page.
const LS = 'otto_k8s_fleet';
export interface FleetPrefs {
  window: (typeof WINDOWS)[number];
  clusters: string[];
  ns: string;
  workload: string;
  pod: string;
  group: K8sFleetGroup;
  sort: K8sFleetSortKey;
  dir: 'asc' | 'desc';
  by: K8sFleetSeriesBy;
  evSort: K8sFleetEventSort;
  evDir: 'asc' | 'desc';
  evClass: string;
}
const SORT_KEYS: K8sFleetSortKey[] = ['cluster', 'namespace', 'workload', 'pod', 'pods', 'restarts', 'oom', 'crash', 'probe', 'churn', 'mem_last', 'mem_avg', 'mem_max', 'rps', 'err_pct', 'latency_ms'];
const EV_SORT_KEYS: K8sFleetEventSort[] = ['ts', 'cluster', 'namespace', 'workload', 'pod', 'kind', 'class', 'reason'];
export const BYS: K8sFleetSeriesBy[] = ['cluster', 'namespace', 'workload', 'pod'];
export function loadFleetPrefs(): FleetPrefs {
  const d: FleetPrefs = { window: '24h', clusters: [], ns: '', workload: '', pod: '', group: 'workload', sort: 'restarts', dir: 'desc', by: 'cluster', evSort: 'ts', evDir: 'desc', evClass: '' };
  try {
    const raw = localStorage.getItem(LS);
    if (!raw) return d;
    const o = safeJsonParseObject<Partial<FleetPrefs>>(raw, {});
    const str = (v: unknown): string => (typeof v === 'string' ? v : '');
    return {
      window: isWindow(str(o.window)) ? (o.window as FleetPrefs['window']) : d.window,
      clusters: Array.isArray(o.clusters) ? o.clusters.filter((c): c is string => typeof c === 'string') : [],
      ns: str(o.ns),
      workload: str(o.workload),
      pod: str(o.pod),
      group: o.group === 'pod' ? 'pod' : 'workload',
      sort: SORT_KEYS.includes(o.sort as K8sFleetSortKey) ? (o.sort as K8sFleetSortKey) : d.sort,
      dir: o.dir === 'asc' ? 'asc' : 'desc',
      by: BYS.includes(o.by as K8sFleetSeriesBy) ? (o.by as K8sFleetSeriesBy) : d.by,
      evSort: EV_SORT_KEYS.includes(o.evSort as K8sFleetEventSort) ? (o.evSort as K8sFleetEventSort) : d.evSort,
      evDir: o.evDir === 'asc' ? 'asc' : 'desc',
      evClass: str(o.evClass),
    };
  } catch {
    return d;
  }
}

export function saveFleetPrefs(prefs: FleetPrefs): void {
  try {
    localStorage.setItem(LS, JSON.stringify(prefs));
  } catch {
    /* ignore */
  }
}
