// Extended typed Kubernetes API helpers that read optional v0.7.6+ fields
// (selective resource detail sections, events/describe errors, metrics status,
// Fleet selection-wide summary + server-side quick filter) without mutating
// the shared `src/lib/api/**` client files.

import { api } from '../api/client';
import type {
  K8sFleetTable,
  K8sMetricsResp,
  K8sResourceDetail,
  K8sResourceKind,
} from '../api/types';

const enc = encodeURIComponent;

function qs(params: Record<string, string | number | boolean | undefined | null>): string {
  const u = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v === undefined || v === null) continue;
    u.set(k, String(v));
  }
  const s = u.toString();
  return s ? `?${s}` : '';
}

export type K8sDetailSection = 'manifest' | 'describe' | 'events';

export interface K8sResourceDetailExt extends K8sResourceDetail {
  sections?: K8sDetailSection[];
  events_error?: string;
  describe_error?: string;
}

export interface K8sMetricsRespExt extends K8sMetricsResp {
  status?: 'ok' | 'unsupported' | 'unavailable';
  error?: string;
}

export interface K8sFleetSummary {
  restarts: number;
  oom: number;
  crash: number;
  probe: number;
  unknown: number;
  churn: number;
  mem_last: number;
  rps: number;
  err_pct: number;
  pods: number;
  workloads: number;
}

export interface K8sFleetTableExt extends K8sFleetTable {
  unfiltered_total?: number;
  summary?: K8sFleetSummary;
}

export function fetchResourceSections(
  clusterId: string,
  kind: K8sResourceKind,
  ns: string,
  name: string,
  sections: K8sDetailSection[],
  uid?: string,
  signal?: AbortSignal,
): Promise<K8sResourceDetailExt> {
  return api.get<K8sResourceDetailExt>(
    `/k8s/clusters/${enc(clusterId)}/resource${qs({
      kind,
      ns,
      name,
      sections: sections.join(','),
      uid: uid || undefined,
    })}`,
    signal,
  );
}

export function fetchFleetTableExt(
  p: {
    window: string;
    cluster?: string;
    ns?: string;
    workload?: string;
    pod?: string;
    group?: string;
    sort?: string;
    dir?: string;
    limit?: number;
    offset?: number;
    q?: string;
  },
  signal?: AbortSignal,
): Promise<K8sFleetTableExt> {
  return api.get<K8sFleetTableExt>(`/k8s/monitor/fleet/table${qs(p)}`, signal);
}
