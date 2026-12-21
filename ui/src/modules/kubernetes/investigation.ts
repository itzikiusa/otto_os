// Fragments of the authorized manifest used by the investigation drawer.
// Never retain a full manifest, log body or credentials in browser storage.
import type { K8sEvent, K8sRow, K8sMonitorSeries, K8sNode } from '../../lib/api/types';

interface Probe {
  failureThreshold?: number;
  periodSeconds?: number;
  initialDelaySeconds?: number;
  timeoutSeconds?: number;
}
interface Container {
  name: string;
  image?: string;
  resources?: { requests?: Record<string, string> };
  readinessProbe?: Probe;
  livenessProbe?: Probe;
  startupProbe?: Probe;
}
interface ContainerState {
  name: string;
  restartCount: number;
  state?: { running?: { startedAt: string }; waiting?: { reason: string; message?: string } };
  lastState?: { terminated?: { reason: string; finishedAt: string; exitCode: number } };
}
interface Metric {
  type: string;
  resource?: { name: string; target?: Record<string, string | number>; current?: Record<string, string | number> };
}
export interface Manifest {
  metadata?: { uid?: string; name?: string; namespace?: string; labels?: Record<string,string>; creationTimestamp?: string };
  spec?: {
    nodeName?: string;
    containers?: Container[];
    initContainers?: Container[];
    template?: { spec?: Record<string, unknown> };
    metrics?: Metric[];
  };
  status?: {
    reason?: string;
    message?: string;
    conditions?: { type: string; status: string; lastTransitionTime?: string; reason?: string; message?: string }[];
    containerStatuses?: ContainerState[];
    initContainerStatuses?: ContainerState[];
    currentReplicas?: number;
    desiredReplicas?: number;
    currentMetrics?: Metric[];
    lastScaleTime?: string;
  };
}

export type Scope = { clusterId: string; ns: string; name: string; kind: string };
export function scopeKey(s: Scope): string {
  return JSON.stringify([s.clusterId, s.ns, s.kind, s.name]);
}
export type Entry = { at: string; source: string; uid: string; message: string; log?: boolean };

export function groupEvents(events: K8sEvent[]): K8sEvent[] {
  const groups = new Map<string, K8sEvent>();
  for (const e of events) {
    const key = JSON.stringify([e.type, e.reason, e.message]);
    const first = e.first_seen || (e.count === 1 ? e.last_seen : null);
    const old = groups.get(key);
    if (!old) groups.set(key, { ...e, first_seen: first });
    else {
      old.count += e.count;
      if (first && (!old.first_seen || Date.parse(first) < Date.parse(old.first_seen))) old.first_seen = first;
      if (!old.last_seen || Date.parse(e.last_seen) > Date.parse(old.last_seen)) old.last_seen = e.last_seen;
    }
  }
  return [...groups.values()];
}

export function skew(first: string | null | undefined, last: string, now: number): string {
  const latest = Date.parse(last);
  if (first && Date.parse(first) > latest) return 'Clock skew possible · first timestamp follows last';
  const ahead = Math.floor((latest - now) / 1000);
  return ahead > 30 ? `Clock skew possible · ${ahead}s ahead of this device` : '';
}

export function inBookmark(e: Entry, bookmark: number | null): boolean {
  return bookmark == null || Math.abs(Date.parse(e.at) - bookmark) <= 60000;
}

export function mergeEvidence(existing: Entry[], incoming: Entry[], canLogs: boolean) {
  const all = new Map<string, Entry>();
  for (const entry of [...existing, ...incoming]) {
    if (entry.log && !canLogs) continue;
    all.set(JSON.stringify([entry.uid, entry.at, entry.source, entry.message]), entry);
  }
  const sorted = [...all.values()].sort((a,b) => (Date.parse(a.at) || 0) - (Date.parse(b.at) || 0));
  return { entries: sorted.slice(-300), dropped: Math.max(0, sorted.length - 300) };
}

export function states(m: Manifest): ContainerState[] {
  return [...(m.status?.initContainerStatuses ?? []), ...(m.status?.containerStatuses ?? [])];
}

export function instance(m: Manifest, container: string): string {
  const state = states(m).find(x => x.name === container);
  const end = state?.lastState?.terminated?.finishedAt;
  return m.metadata?.uid && end ? JSON.stringify([m.metadata.uid, container, state?.restartCount, end]) : '';
}

export function registry(image: string): string {
  const [first] = image.split('/');
  return image.includes('/') && (/[.:]/.test(first) || first === 'localhost') ? first : 'docker.io (default)';
}

export function diagnostics(m: Manifest): string[] {
  const result: string[] = [];
  const template = m.spec?.template?.spec;
  for (const key of ['nodeSelector','affinity','tolerations','topologySpreadConstraints','schedulerName','priorityClassName','runtimeClassName','schedulingGates']) {
    if (template?.[key] != null) result.push(`Template · ${key} ${JSON.stringify(template[key])}`);
  }
  const ready = m.status?.conditions?.find(c => c.type === 'Ready' && c.status === 'True');
  for (const c of [...(m.spec?.initContainers ?? []), ...(m.spec?.containers ?? [])]) {
    const st = states(m).find(s => s.name === c.name);
    const w = st?.state?.waiting;
    if (w && /ImagePull|PullImage|InvalidImage/.test(w.reason)) {
      result.push(`${c.name} · ${w.reason} · ${c.image} from ${c.image ? registry(c.image) : 'unknown registry'} · ${w.message ?? ''}`);
    }
    const delay = (Date.parse(ready?.lastTransitionTime ?? '') - Date.parse(st?.state?.running?.startedAt ?? '')) / 1000;
    for (const [label, p] of [['Readiness',c.readinessProbe],['Liveness',c.livenessProbe],['Startup',c.startupProbe]] as const) {
      if (!p) continue;
      const start = p.initialDelaySeconds ?? 0;
      const threshold = start + ((p.failureThreshold ?? 3) - 1) * (p.periodSeconds ?? 10) + (p.timeoutSeconds ?? 1);
      const observed = delay >= 0 ? `last pod readiness transition +${delay.toFixed(1)}s${delay > threshold ? ' (later)' : ''}` : 'readiness time unknown';
      result.push(`${c.name} · ${label} · failure at about ${threshold}s if every check fails · ${observed}${c.startupProbe && label !== 'Startup' ? ' · gated by startup probe' : ''}`);
    }
  }
  if (m.status?.desiredReplicas != null) {
    result.push(`Autoscaler · ${m.status.currentReplicas ?? '?'} current → ${m.status.desiredReplicas} desired · last scale ${m.status.lastScaleTime ?? 'unknown'}`);
    for (const metric of m.status.currentMetrics ?? []) {
      const r = metric.resource;
      const target = m.spec?.metrics?.find(x => x.type === metric.type && x.resource?.name === r?.name);
      result.push(`${r?.name ?? metric.type} · reported ${JSON.stringify(r?.current ?? metric)} · target ${JSON.stringify(target?.resource?.target ?? target ?? 'unknown')}`);
    }
    if (!m.status.currentMetrics?.length) result.push('No current autoscaler metrics reported.');
    for (const c of m.status.conditions ?? []) result.push(`${c.reason ?? c.type} · ${c.message ?? c.status}`);
  }
  return result;
}

export function pressure(m: Manifest, nodes: K8sNode[]): string {
  const node = nodes.find(n => n.name === m.spec?.nodeName);
  const conditions = node?.pressure;
  return `Evicted · ${m.status?.message ?? ''} · ${m.spec?.nodeName ?? 'unknown node'} now · ${conditions ? conditions.join(', ') || 'no active pressure' : 'pressure unavailable'}`;
}

export function revision(labels: Record<string,string> = {}): string {
  return ['config-revision','pod-template-hash','rollouts-pod-template-hash','controller-revision-hash','app.kubernetes.io/version']
    .map(key => labels[key] && `${key}=${labels[key]}`).filter(Boolean).join(' · ');
}

export function replicaSummary(rows: K8sRow[], ns: string): string[] {
  const pods = rows.filter(p => p.namespace === ns);
  const ready = pods.filter(r => r.extra.pod_ready === 'True').length;
  const unknown = pods.filter(r => !r.extra.pod_ready || r.extra.pod_ready === 'Unknown').length;
  const groups = new Map<string, number>();
  for (const p of pods) {
    const rev = revision(p.labels);
    if (rev) groups.set(rev, (groups.get(rev) ?? 0) + 1);
  }
  return [
    `${ready}/${pods.length} matching pods ready${unknown ? ` · ${unknown} unknown` : ready ? '' : ' · No ready endpoints from this selector'}`,
    ...(groups.size > 1 ? ['Mixed revisions'] : []),
    ...[...groups].map(([key, count]) => `${count} × ${key}`),
  ];
}

// Max of the lowest bucket in each uninterrupted three-bucket interval.
// A single spike or a hole between readings cannot establish a sustained peak.
export function sustained(s: K8sMonitorSeries, since: string | undefined): number | null {
  const cutoff = Date.parse(since ?? '');
  let best: number | null = null;
  const t = (i: number) => Date.parse(s.points[i].t);
  for (let i = 2; i < s.points.length; i++) {
    if (t(i - 2) < cutoff || t(i) - t(i - 1) !== s.step_secs * 1000 || t(i - 1) - t(i - 2) !== s.step_secs * 1000) continue;
    best = Math.max(best ?? 0, Math.min(s.points[i].v, s.points[i-1].v, s.points[i-2].v));
  }
  return best;
}

export function requests(m: Manifest, key: 'cpu'|'memory'): number | null {
  const containers = m.spec?.containers;
  if (!containers?.length) return null;
  let sum = 0;
  for (const c of containers) {
    const q = c.resources?.requests?.[key] ?? '0';
    const parts = /^(\d+(?:\.\d+)?)(n|u|m|[kMGTPE]i?|Ki)?$/.exec(q);
    if (!parts) return null;
    const unit = parts[2] ?? '';
    const power = 'KMGTPE'.indexOf(unit[0]?.toUpperCase()) + 1;
    const factor = ({ n:1e-9, u:1e-6, m:1e-3 } as Record<string,number>)[unit] ?? (unit.endsWith('i') ? 1024 : 1000) ** power;
    sum += Number(parts[1]) * factor;
  }
  return key === 'cpu' ? sum * 1000 : sum;
}

export function previousRestartSummary(before: Map<string, number>, after: Map<string, number>): string[] {
  const rows: string[] = [];
  const keys = new Set([...before.keys(), ...after.keys()]);
  if (!before.size || keys.size < 2) return rows;
  for (const key of keys) rows.push(`${key} · lifetime restarts ${before.get(key) ?? '—'} → ${after.get(key) ?? '—'}`);
  return rows;
}

/** Compare only the same replica/container across reads. Missing overlap
 * can also mean high traffic or tail truncation, so never assert a cause. */
export function logTimestamp(text: string): number | null {
  const match = /^(\d{4}-\d\d-\d\dT\S+)/.exec(text);
  const timestamp = match ? Date.parse(match[1]) : NaN;
  return Number.isFinite(timestamp) ? timestamp : null;
}
export function gapNotice(last: number | undefined, first: number, source: string): string {
  if (last == null || first <= last) return '';
  return `${source} · No overlap from ${new Date(last).toISOString()} to ${new Date(first).toISOString()}. Possible rotation or tail cutoff.`;
}

/** The local cache refresh interval must never be presented as provider expiry. */
export function accessWarning(detail: {credential_expires_at?:number;renew_at?:number} | null | undefined, now: number): string {
  const expiry = Number(detail?.credential_expires_at) * 1000;
  const renewal = Number(detail?.renew_at) * 1000;
  if (Number.isFinite(expiry) && expiry > 0) {
    if (expiry <= now) return 'The last observed credential expired. Refresh details before starting a long watch.';
    if (expiry <= now + 900000) return `Cluster credential expires at ${new Date(expiry).toLocaleTimeString()}. Long watches may need to reconnect.`;
    return '';
  }
  if (Number.isFinite(renewal) && renewal > 0 && renewal <= now + 900000) {
    return 'Credential renewal is due soon. The provider did not report expiry. Long watches may need to reconnect.';
  }
  return '';
}
