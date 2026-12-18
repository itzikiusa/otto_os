import { getCollator } from '../../../lib/intlCache.ts';
// Pure model of the CI/CD page's Argo CD provider (DESIGN §8): status tones,
// the version an application runs, the applications list (filter chips,
// groups by project, folded groups) and the resource tree as foldable rows.
// No DOM, no requests: unit-tested in ui/unit/ciArgoModel.test.ts.
import type { ArgoCdApp, ArgoCdNode, ArgoCdResourceStatus, ArgoCdRollout } from '../../../lib/api/types';
import type { Tone } from '../../../lib/status';

export function syncTone(sync: string | undefined): Tone {
  return sync === 'Synced' ? 'success' : sync === 'OutOfSync' ? 'warning' : 'neutral';
}

export function healthTone(health: string | undefined): Tone {
  switch (health) {
    case 'Healthy':
      return 'success';
    case 'Progressing':
      return 'info';
    case 'Suspended':
      return 'warning';
    case 'Degraded':
    case 'Missing':
      return 'danger';
    default:
      return 'neutral';
  }
}

/** An application's id within its connection (`ns/name` outside Argo CD's own namespace). */
export const appKey = (a: { name: string; app_namespace?: string }): string =>
  a.app_namespace ? `${a.app_namespace}/${a.name}` : a.name;

/** `registry:5000/team/svc:1.2.3@sha256:…` → `1.2.3`; null without a tag. */
export function imageTag(image: string): string | null {
  const base = image.split('@')[0];
  const colon = base.lastIndexOf(':');
  return colon > base.lastIndexOf('/') ? base.slice(colon + 1) || null : null;
}

/** A 40-hex commit shortened to 7; anything else (a tag, a chart version) as is. */
export const shortRev = (rev: string | undefined): string => (rev && /^[0-9a-f]{40}$/i.test(rev) ? rev.slice(0, 7) : (rev ?? ''));

/** What the application runs: its first image's tag, else its synced revision. */
export function appVersion(a: { images: string[]; revision?: string }): string {
  for (const i of a.images) {
    const t = imageTag(i);
    if (t) return t;
  }
  return shortRev(a.revision);
}

export type AppChip = 'all' | 'outofsync' | 'unhealthy';
export const isUnhealthy = (a: ArgoCdApp): boolean => a.health === 'Degraded' || a.health === 'Missing';

export function chipCounts(apps: readonly ArgoCdApp[]): { outofsync: number; unhealthy: number } {
  let outofsync = 0;
  let unhealthy = 0;
  for (const a of apps) {
    if (a.sync === 'OutOfSync') outofsync++;
    if (isUnhealthy(a)) unhealthy++;
  }
  return { outofsync, unhealthy };
}

/** The filter text matches the name, the project or the destination namespace. */
export function matchApp(a: ArgoCdApp, q: string, chip: AppChip): boolean {
  if (chip === 'outofsync' && a.sync !== 'OutOfSync') return false;
  if (chip === 'unhealthy' && !isUnhealthy(a)) return false;
  const t = q.trim().toLowerCase();
  return !t || [a.name, a.project, a.destination.namespace ?? ''].some((s) => s.toLowerCase().includes(t));
}

export type AppRow =
  | { kind: 'group'; project: string; count: number; open: boolean }
  | { kind: 'app'; key: string; app: ArgoCdApp };

const ARGO_COLLATOR = getCollator();

/** The list's rows: one group per project (sorted), its matching apps by name
 *  unless the group is folded. Projects with no match are left out. */
export function appRows(apps: readonly ArgoCdApp[], q: string, chip: AppChip, folded: ReadonlySet<string>): AppRow[] {
  const byProject = new Map<string, ArgoCdApp[]>();
  for (const a of apps) {
    if (!matchApp(a, q, chip)) continue;
    const list = byProject.get(a.project);
    if (list) list.push(a);
    else byProject.set(a.project, [a]);
  }
  const rows: AppRow[] = [];
  for (const project of [...byProject.keys()].sort()) {
    const list = byProject.get(project)!.sort((x, y) => ARGO_COLLATOR.compare(x.name, y.name));
    const open = !folded.has(project);
    rows.push({ kind: 'group', project, count: list.length, open });
    if (open) for (const app of list) rows.push({ kind: 'app', key: appKey(app), app });
  }
  return rows;
}

/** Where the page opens: the kept application while it still exists, else the
 *  first one the list shows (never an empty "pick one" pane). */
export function landingApp(rows: readonly AppRow[], apps: readonly ArgoCdApp[], kept: string | null): string | null {
  if (kept && apps.some((a) => appKey(a) === kept)) return kept;
  const first = rows.find((r) => r.kind === 'app');
  return first?.kind === 'app' ? first.key : apps[0] ? appKey(apps[0]) : null;
}

// ---- resource tree ----

const KIND_ORDER = ['Rollout', 'Deployment', 'StatefulSet', 'DaemonSet', 'CronJob', 'Job', 'ReplicaSet', 'Pod', 'AnalysisRun', 'Experiment', 'Service', 'Ingress', 'ConfigMap', 'Secret'];
const KIND_RANK = new Map(KIND_ORDER.map((k, i) => [k, i]));
const kindRank = (k: string): number => KIND_RANK.get(k) ?? KIND_ORDER.length;
const byKindName = (a: ArgoCdNode, b: ArgoCdNode): number => {
  const col = getCollator();
  return kindRank(a.kind) - kindRank(b.kind) || col.compare(a.kind, b.kind) || col.compare(a.name, b.name);
};

export interface TreeRow {
  node: ArgoCdNode;
  depth: number;
  /** Children count (0 = a leaf, no fold control). */
  kids: number;
  open: boolean;
}

/** The tree as rows in display order. A node sits under its first parent that
 *  is in the tree; one with none is a root. `closed` holds the uids folded
 *  (everything else is open). Cycles and repeats are cut, so every node shows once. */
export function treeRows(nodes: readonly ArgoCdNode[], closed: ReadonlySet<string>): TreeRow[] {
  const byUid = new Map(nodes.map((n) => [n.uid, n]));
  const children = new Map<string, ArgoCdNode[]>();
  const roots: ArgoCdNode[] = [];
  for (const n of nodes) {
    const parent = n.parents.find((p) => p !== n.uid && byUid.has(p));
    if (parent) {
      const list = children.get(parent);
      if (list) list.push(n);
      else children.set(parent, [n]);
    } else roots.push(n);
  }
  // A cycle with no way in (never from Argo CD, but keep every node reachable):
  // its first node becomes a root too.
  const reached = new Set<string>();
  const mark = (n: ArgoCdNode): void => {
    const stack = [n];
    for (let x = stack.pop(); x; x = stack.pop()) {
      if (reached.has(x.uid)) continue;
      reached.add(x.uid);
      stack.push(...(children.get(x.uid) ?? []));
    }
  };
  roots.forEach(mark);
  for (const n of [...nodes].sort(byKindName)) {
    if (!reached.has(n.uid)) {
      roots.push(n);
      mark(n);
    }
  }
  const rows: TreeRow[] = [];
  const seen = new Set<string>();
  const walk = (list: ArgoCdNode[], depth: number): void => {
    for (const node of list.sort(byKindName)) {
      if (seen.has(node.uid)) continue;
      seen.add(node.uid);
      const kids = (children.get(node.uid) ?? []).filter((c) => !seen.has(c.uid));
      const open = !closed.has(node.uid);
      rows.push({ node, depth, kids: kids.length, open });
      if (open && kids.length) walk(kids, depth + 1);
    }
  };
  walk(roots, 0);
  return rows;
}

const resKey = (r: { group?: string; kind: string; namespace?: string; name: string }): string =>
  `${r.group ?? ''}/${r.kind}/${r.namespace ?? ''}/${r.name}`;

/** The sync status of each managed resource, looked up by a tree node. */
export function syncOf(resources: readonly ArgoCdResourceStatus[]): (n: ArgoCdNode) => string | undefined {
  const m = new Map(resources.map((r) => [resKey(r), r.status]));
  return (n) => m.get(resKey(n));
}

/** A node's facts as one short line (`Rev:42 · 1/1 · 0 restarts`). */
export function nodeFacts(n: ArgoCdNode): string {
  return n.info
    .filter((i) => i.value && i.name !== 'Node')
    .map((i) => (/restart/i.test(i.name) ? `${i.value} restarts` : i.value))
    .join(' · ');
}

/** Kinds that take Argo CD's `restart` resource action. */
export const RESTARTABLE = new Set(['Rollout', 'Deployment', 'StatefulSet', 'DaemonSet']);

/** `Step 3 of 5 · Paused` for a canary; the phase otherwise. */
export function rolloutProgress(r: ArgoCdRollout): string {
  const parts: string[] = [];
  if (r.steps) parts.push(`Step ${Math.min((r.step ?? 0) + 1, r.steps)} of ${r.steps}`);
  if (r.aborted) parts.push('Aborted');
  else if (r.paused) parts.push('Paused');
  else if (r.phase) parts.push(r.phase);
  return parts.join(' · ');
}
