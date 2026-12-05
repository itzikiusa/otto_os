// Pure Kubernetes workload relation helpers shared by ResourceDrawer and
// ClusterWorkspace: manifest selector fallback, pod→workload ownership (both
// Deployments and Argo Rollouts), and Deployment ↔ Rollout / HPA cross-links.
import type { K8sResourceKind, K8sRow } from '../../lib/api/types';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import type { K8sDrawerTab } from '../../lib/stores/k8s.svelte';
import type { ActionDef } from './actions';
import { workloadKindFor } from './podHttp.ts';

interface ManifestLike {
  metadata?: {
    ownerReferences?: { kind: string; name: string }[];
    labels?: Record<string, string>;
  };
  spec?: {
    selector?: {
      matchLabels?: Record<string, string>;
      matchExpressions?: { key?: string; operator?: string; values?: string[] }[];
    };
  };
  status?: { selector?: string };
}

/** Resolve the pod-HTTP / Monitor workload for a drawer target: the workload
 *  itself, or — for a pod — the owning Argo Rollout, Deployment, StatefulSet,
 *  DaemonSet, Job, or ReplicaSet. */
export function resolveHttpWorkload(
  kind: K8sResourceKind,
  name: string,
  manifest: unknown,
  row?: K8sRow | null,
): { kind: string; name: string } | null {
  // A scaled-to-0 Deployment managed by a workloadRef Argo Rollout owns only
  // empty ReplicaSets; route Pod HTTP to its owning Rollout so HTTP requests
  // target the live pods shown in the same drawer's Pods tab.
  if (kind === 'deployments' && row?.extra?.managed_by_rollout) {
    return { kind: 'rollout', name: row.extra.managed_by_rollout };
  }
  const wk = workloadKindFor(kind);
  if (wk) return { kind: wk, name };
  if (kind !== 'pods') return null;
  const meta = (manifest as ManifestLike | null)?.metadata;
  const owner = meta?.ownerReferences?.[0];
  if (!owner) return null;
  if (owner.kind === 'ReplicaSet') {
    const roHash = meta?.labels?.['rollouts-pod-template-hash'];
    if (roHash && owner.name.endsWith(`-${roHash}`)) {
      return { kind: 'rollout', name: owner.name.slice(0, -roHash.length - 1) };
    }
    const hash = meta?.labels?.['pod-template-hash'];
    return hash && owner.name.endsWith(`-${hash}`)
      ? { kind: 'deployment', name: owner.name.slice(0, -hash.length - 1) }
      : { kind: 'replicaset', name: owner.name };
  }
  const k = owner.kind.toLowerCase();
  return ['statefulset', 'daemonset', 'job'].includes(k) ? { kind: k, name: owner.name } : null;
}

function stripRolloutHash(selector: string): string {
  return selector
    .split(',')
    .map((s) => s.trim())
    .filter((clause) => clause && !clause.startsWith('rollouts-pod-template-hash='))
    .join(',');
}

/** Resolve a workload's label selector string from row extras, falling back to
 *  `spec.selector` (`matchLabels` + `matchExpressions`) and `status.selector`
 *  (for `workloadRef`-only Argo Rollouts). Strips active-only Rollout hash so
 *  blue/green preview pods stay visible across Pods, Logs, and Show in Pods. */
export function resolveWorkloadSelector(kind: K8sResourceKind, row: K8sRow | null, manifest: unknown): string {
  if (kind === 'pods') return '';
  if (row?.extra?.selector) {
    return kind === 'rollouts' ? stripRolloutHash(row.extra.selector) : row.extra.selector;
  }
  const m = manifest as ManifestLike | null;
  const parts: string[] = [];
  const ml = m?.spec?.selector?.matchLabels;
  if (ml) {
    for (const [k, v] of Object.entries(ml)) {
      if (typeof v === 'string') parts.push(`${k}=${v}`);
    }
  }
  const me = m?.spec?.selector?.matchExpressions;
  if (Array.isArray(me)) {
    for (const expr of me) {
      const key = expr.key?.trim();
      if (!key) continue;
      const vals = (expr.values ?? []).filter((v) => typeof v === 'string');
      if (expr.operator === 'In' && vals.length) parts.push(`${key} in (${vals.join(',')})`);
      else if (expr.operator === 'NotIn' && vals.length) parts.push(`${key} notin (${vals.join(',')})`);
      else if (expr.operator === 'Exists') parts.push(key);
      else if (expr.operator === 'DoesNotExist') parts.push(`!${key}`);
    }
  }
  if (parts.length) return parts.join(',');
  const rawStatus = typeof m?.status?.selector === 'string' ? m.status.selector.trim() : '';
  if (!rawStatus) return '';
  return kind === 'rollouts' ? stripRolloutHash(rawStatus) : rawStatus;
}

/** Show the observed pod readiness while the Deployment list reports zero replicas. */
export function scaledDownPodStatus(kind: K8sResourceKind, row: K8sRow | null, runningReady: number | null): string | null {
  if (kind !== 'deployments' || row?.status !== 'ScaledDown' || row.ready !== '0/0' || runningReady === null) return null;
  return `${runningReady} ready (pods)`;
}

const REF_KIND_MAP: Record<string, { kind: K8sResourceKind; label: string }> = {
  deployment: { kind: 'deployments', label: 'Open Deployment' },
  rollout: { kind: 'rollouts', label: 'Open Rollout' },
  statefulset: { kind: 'statefulsets', label: 'Open StatefulSet' },
  daemonset: { kind: 'daemonsets', label: 'Open DaemonSet' },
  replicaset: { kind: 'replicasets', label: 'Open ReplicaSet' },
};

/** Related resource cross-link for Overview and row menus (Deployment ↔ Argo Rollout, HPA target). */
export function resolveRelatedResource(
  kind: K8sResourceKind,
  row: K8sRow | null,
): { kind: K8sResourceKind; name: string; label: string } | null {
  if (!row) return null;
  if (kind === 'deployments' && row.extra?.managed_by_rollout) {
    return { kind: 'rollouts', name: row.extra.managed_by_rollout, label: 'Open Rollout' };
  }
  const refStr = kind === 'rollouts' ? row.extra?.workload_ref : kind === 'hpas' ? row.extra?.reference : undefined;
  if (!refStr) return null;
  const slash = refStr.indexOf('/');
  if (slash <= 0) return null;
  const hit = REF_KIND_MAP[refStr.slice(0, slash).toLowerCase()];
  const refName = refStr.slice(slash + 1).trim();
  return hit && refName ? { kind: hit.kind, name: refName, label: hit.label } : null;
}

export { matchesLabelSelector } from '../../lib/k8s/labelSelector.ts';

export interface RowMenuHost {
  kind: K8sResourceKind;
  row: K8sRow;
  can: (op: string, ns: string) => boolean;
  actions: ActionDef[];
  isBusy: (actionId: string) => boolean;
  onOpenRow: (tab: K8sDrawerTab, exec?: boolean) => void;
  onOpenResource: (kind: K8sResourceKind, ns: string, name: string) => void;
  onAction: (action: ActionDef) => void;
}

/** Build the Kubernetes resource table row context menu items. */
export function buildRowMenuItems(h: RowMenuHost): MenuItem[] {
  const { kind, row: r, can, actions, isBusy } = h;
  const items: MenuItem[] = [
    { label: 'Details', icon: 'info', action: () => h.onOpenRow('overview') },
    { label: 'Manifest (YAML)', icon: 'file', action: () => h.onOpenRow('manifest') },
    { label: 'Describe', icon: 'note', action: () => h.onOpenRow('describe') },
  ];
  if (kind === 'pods') {
    if (can('logs', r.namespace)) items.push({ label: 'Logs', icon: 'file', action: () => h.onOpenRow('logs') });
    if (can('exec', r.namespace)) items.push({ label: 'Shell (exec)', icon: 'terminal', action: () => h.onOpenRow('terminal', true) });
  } else if (r.extra?.selector) {
    items.push({ label: 'Pods', icon: 'box', action: () => h.onOpenRow('pods') });
    if (can('logs', r.namespace)) items.push({ label: 'Logs (all pods)', icon: 'file', action: () => h.onOpenRow('logs') });
  }
  const rel = resolveRelatedResource(kind, r);
  if (rel) items.push({ label: `${rel.label} (${rel.name})`, icon: 'link', action: () => h.onOpenResource(rel.kind, r.namespace, rel.name) });
  if (actions.length) {
    items.push({ separator: true });
    for (const a of actions) {
      const busy = isBusy(a.id);
      items.push({ label: busy ? `${a.label.replace(/…$/, '')}…` : a.label, icon: a.icon, danger: a.danger, disabled: busy, action: () => h.onAction(a) });
    }
  }
  return items;
}
