// Shared helpers for the Kubernetes console: the kinds rail, formatting of
// ages / bytes / millicores, and health → Badge tone (the environment pill is the
// shared <EnvBadge>).

import { now } from '../../lib/stores/now.svelte';
import type { BadgeTone } from '../../lib/status';
import type { K8sCapabilities, K8sContainer, K8sHealth } from '../../lib/api/types';
import { KINDS, type KindDef } from '../../lib/k8s/kinds';

export {
  KINDS, kindDef, isKind, formatBytes, formatMillicores, clusterLabel, type KindDef,
} from '../../lib/k8s/kinds';

/** Kinds visible for a cluster given its capability probe (unknown ⇒ hide
 *  the CRD-backed ones until the probe lands). */
export function visibleKinds(caps: K8sCapabilities | null): KindDef[] {
  return KINDS.filter((k) => !k.requires || (caps?.[k.requires] ?? false));
}

/** A row's age in seconds, ticking: `now - created_at` against the shared
 *  clock (reactive — a 304 keeps the same rows, so the frozen `age_seconds`
 *  would stop the column), else the server's `age_seconds`. */
export function rowAge(r: { age_seconds: number; created_at?: number | null }): number {
  if (r.created_at == null) return r.age_seconds;
  return Math.max(0, Math.floor(now() / 1000) - r.created_at);
}

/** `kubectl`-style compact age: 45s · 12m · 3h · 5d · 2y. */
export function formatAge(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds)) return '';
  const s = Math.max(0, Math.floor(seconds));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 48) return `${h}h`;
  const d = Math.floor(h / 24);
  if (d < 365) return `${d}d`;
  return `${Math.floor(d / 365)}y`;
}

export function healthClass(h: K8sHealth | null | undefined, status?: string): string {
  const s = (status ?? '').toLowerCase();
  if (h === 'progressing' && s === 'paused') return 'health-warn';
  if (h) return `health-${h}`;
  if (/crash|error|fail|backoff|evicted|degraded|notready|unknown/.test(s)) return 'health-bad';
  if (/paused|suspended|warning/.test(s)) return 'health-warn';
  if (/pending|creating|init|progress|terminating|waiting/.test(s)) return 'health-progressing';
  if (/running|succeeded|ready|active|bound|healthy|synced|complete/.test(s)) return 'health-ok';
  return '';
}

/** Health → the shared Badge tone (status cells and the drawer header);
 *  `info` is the in-progress state, which the Badge pulses (`live`). */
export function healthTone(h: K8sHealth | null | undefined, status?: string): BadgeTone {
  const c = healthClass(h, status);
  return c === 'health-ok' ? 'ok' : c === 'health-bad' ? 'bad' : c === 'health-warn' ? 'warn' : c === 'health-progressing' ? 'info' : 'neutral';
}

/** Filename-safe stem for log downloads. */
export function safeName(s: string): string {
  return s.replace(/[^A-Za-z0-9._-]+/g, '_');
}

/** kubectl stderr is a wall of repeated klog lines (`E0925 10:41:59 … memcache.go:265] …`)
 *  ending in one human sentence. Return that sentence for the headline; the
 *  caller keeps the raw text behind a disclosure. */
export function kubectlErrorSummary(raw: string | null | undefined): string {
  const text = (raw ?? '').replace(/^(invalid|forbidden|internal):\s*/i, '').replace(/^kubectl:\s*/i, '').trim();
  if (!text) return 'kubectl failed without a message.';
  const lines = text
    .split(/\n|(?=\b[EWI]\d{4} \d{2}:\d{2}:\d{2}\.\d+ )/)
    .map((l) => l.trim())
    .filter(Boolean);
  const human = lines.filter((l) => !/^[EWI]\d{4} \d{2}:\d{2}:\d{2}/.test(l));
  const pick = (human.length ? human[human.length - 1] : lines[lines.length - 1]) ?? text;
  return pick.length > 240 ? `${pick.slice(0, 237)}…` : pick;
}

/** A manifest can arrive before the kubelet reports a container's first status. */
export type PodContainer = Omit<K8sContainer, 'restarts'> & { restarts: number | null };

/** Derive containers (init first) from the existing manifest to avoid a
 *  second `kubectl get pod` per open. Missing counts stay distinct from zero. */
export function podContainers(pod: unknown): PodContainer[] {
  type Ctr = { name?: string; image?: string };
  type St = { name?: string; ready?: boolean; restartCount?: number; state?: Record<string, { reason?: string }> };
  const p = (pod ?? {}) as {
    spec?: { containers?: Ctr[]; initContainers?: Ctr[] };
    status?: { containerStatuses?: St[]; initContainerStatuses?: St[] };
  };
  const out: PodContainer[] = [];
  const add = (specs: Ctr[] | undefined, statuses: St[] | undefined, init: boolean): void => {
    for (const c of specs ?? []) {
      const name = c.name ?? '';
      const st = (statuses ?? []).find((x) => x.name === name);
      const first = st?.state ? Object.entries(st.state)[0] : undefined;
      out.push({
        name,
        image: c.image ?? '',
        ready: st?.ready ?? false,
        state: first ? (first[1]?.reason ? `${first[0]}:${first[1].reason}` : first[0]) : 'unknown',
        restarts: st?.restartCount ?? null,
        init,
      });
    }
  };
  add(p.spec?.initContainers, p.status?.initContainerStatuses, true);
  add(p.spec?.containers, p.status?.containerStatuses, false);
  return out;
}

/** Longest scalar the manifest view renders (SC-19). A ConfigMap can hold a
 *  0.5–1 MB single-line value (Grafana dashboards); CodeMirror would lay it
 *  out as one huge highlighted line. The Copy action still copies it whole. */
export const MANIFEST_SCALAR_MAX = 64 * 1024;

/** A copy of `value` with every string longer than `max` cut to `max` chars
 *  plus a marker, and how many were cut. Unchanged subtrees keep identity. */
export function clipLongScalars(value: unknown, max = MANIFEST_SCALAR_MAX): { value: unknown; clipped: number } {
  let clipped = 0;
  const walk = (v: unknown): unknown => {
    if (typeof v === 'string') {
      if (v.length <= max) return v;
      clipped++;
      return `${v.slice(0, max)}… [${Math.round((v.length - max) / 1024)} KiB more — use Copy for the full value]`;
    }
    if (Array.isArray(v)) {
      let out: unknown[] | null = null;
      for (let i = 0; i < v.length; i++) {
        const next = walk(v[i]);
        if (next !== v[i]) (out ??= v.slice())[i] = next;
      }
      return out ?? v;
    }
    if (v && typeof v === 'object') {
      let out: Record<string, unknown> | null = null;
      for (const [k, x] of Object.entries(v as Record<string, unknown>)) {
        const next = walk(x);
        if (next !== x) (out ??= { ...(v as Record<string, unknown>) })[k] = next;
      }
      return out ?? v;
    }
    return v;
  };
  const out = walk(value);
  return { value: out, clipped };
}
