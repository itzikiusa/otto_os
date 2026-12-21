import { safeJsonParseObject, safeJsonParseArray } from '../../../lib/safeJson.ts';
import type { ArgoCdAppDetail, ArgoCdHistoryEntry, ArgoCdNode, ArgoCdRollout, ArgoCdTree } from '../../../lib/api/types/argocd.ts';

type Identity = { group?: string; kind: string; namespace?: string; name: string };
export const resourceId = (r: Identity) => [r.group, r.kind, r.namespace, r.name].join('/');
export const resourceName = (r: Identity) => [r.kind, r.namespace, r.name].filter(Boolean).join('/');

function ownerPath(n: ArgoCdNode, byUid: Map<string, ArgoCdNode>) {
  const seen = new Set<string>();
  const path: string[] = [];
  let cur: ArgoCdNode | undefined = n;
  while (cur && !seen.has(cur.uid) && path.length < 20) {
    seen.add(cur.uid);
    path.unshift(resourceName(cur));
    cur = byUid.get(cur.parents[0]);
  }
  return path.join(' → ');
}

export function failures(d: ArgoCdAppDetail, nodes: ArgoCdNode[]) {
  const byUid = new Map(nodes.map(n => [n.uid, n]));
  const byId = new Map(nodes.map(n => [resourceId(n), n]));
  const waves = new Map(d.resources.map(r => [resourceId(r), r.wave ?? 0]));
  const problems = new Map<string, { path: string; wave?: number; why: string }>();
  function add(r: Identity, why: string) {
    const key = resourceId(r);
    const n = byId.get(key);
    problems.set(key, { path: n ? ownerPath(n, byUid) : resourceName(r), wave: waves.get(key), why });
  }
  for (const n of nodes) if (n.health && ['Degraded', 'Missing'].includes(n.health.status)) add(n, n.health.message || n.health.status);
  for (const r of d.resources) if (r.health && ['Degraded', 'Missing'].includes(r.health)) add(r, r.health_message || r.health);
  for (const r of d.last_operation?.results ?? []) {
    if (r.status === 'SyncFailed' || ['Failed', 'Error'].includes(r.hook_phase ?? '')) add(r, r.message || r.status || 'Hook failed');
  }
  return [...problems.values()].sort((a, b) => (a.wave ?? Infinity) - (b.wave ?? Infinity));
}

export interface Watch { previous?: string; revision?: string; started?: string; accepted: number }
export function verify(w: Watch, d: ArgoCdAppDetail, tree: ArgoCdTree, now = Date.now()) {
  const op = d.last_operation;
  const pending = (message: string) => ({ state: 'waiting', message: now - w.accepted > 600000 ? 'Unverified after 10 min · ' + message : message });
  if (!op?.started_at || op.started_at === w.previous || op.dry_run) return pending('Waiting for a new sync operation');
  if (w.started && w.started !== op.started_at) return pending('A later operation replaced this sync');
  if (/^(Error|Failed)$/.test(op.phase)) return { state: 'blocked', message: op.message || 'Sync failed' };
  if (op.phase !== 'Succeeded') return pending('Applying resources');
  const failed = failures(d, tree.nodes)[0];
  if (failed) return { state: 'blocked', message: failed.path + ' · ' + failed.why };
  if (!op.revision || op.revision !== d.revision || (w.revision && /^[a-f0-9]{40}$/i.test(w.revision) && op.revision !== w.revision)) return pending('Waiting for the requested revision');
  if (!op.finished_at || !(Date.parse(d.reconciled_at ?? '') >= Date.parse(op.finished_at))) return pending('Waiting for post-sync reconciliation');
  if (d.health !== 'Healthy' || d.sync !== 'Synced') return pending(d.sync + ' · ' + d.health);
  const condition = d.conditions.find(c => c.type.endsWith('Error'));
  if (condition) return pending(condition.type + ' · ' + condition.message);
  const waiting = d.resources.find(r => !r.hook && r.health && r.health !== 'Healthy');
  if (waiting) return pending('Resource pending · ' + resourceName(waiting) + ' · ' + waiting.health);
  const unready = tree.nodes.find(n => n.kind === 'Pod' && n.health?.status !== 'Healthy');
  if (unready) return pending('Readiness unknown or pending · ' + resourceName(unready));
  return { state: 'healthy', message: 'Verified after sync · ' + op.revision.slice(0, 12) };
}

type Manifest = {
  kind?: string;
  metadata?: { name?: string; annotations?: Record<string,string> };
  spec?: { template?: { spec?: { containers?: { image: string }[] } } };
};
export type Artifact = { provider: 'jenkins' | 'github-actions'; run: string; commit: string; digest: string };
const manifest = (raw: string) => safeJsonParseObject<Manifest>(raw, {});
const digestPattern = /^sha256:[a-f0-9]{64}$/;
export function replicas(tree: ArgoCdTree, desired: string[]) {
  const artifacts: Artifact[] = [];
  const git = new Set<string>();
  for (const raw of desired) {
    const obj = manifest(raw);
    const containers = obj.spec?.template?.spec?.containers;
    if (Array.isArray(containers)) for (const c of containers) {
      if (typeof c?.image === 'string') {
        const hash = c.image.split('@')[1];
        if (digestPattern.test(hash)) git.add(hash);
      }
    }
    const rows = safeJsonParseArray<Artifact>(obj.metadata?.annotations?.['otto.dev/artifacts'], []);
    for (const a of rows) {
      if (a && ['jenkins','github-actions'].includes(a.provider) && typeof a.run === 'string' && /^[\w./-]{1,100}$/.test(a.run)
          && typeof a.commit === 'string' && /^[a-f0-9]{40}$/i.test(a.commit) && typeof a.digest === 'string' && digestPattern.test(a.digest)) artifacts.push(a);
    }
  }
  const groups = new Map<string, { image: string; digest: string | null; pods: Set<string>; ready: Set<string>; builds: Artifact[]; pinned: boolean }>();
  for (const o of tree.observations ?? []) for (const c of o.containers) {
    const key = c.digest ?? o.uid + '/' + c.name;
    const group = groups.get(key) ?? { image: c.image, digest: c.digest, pods: new Set<string>(), ready: new Set<string>(), builds: artifacts.filter(a => a.digest === c.digest), pinned: git.has(key) };
    group.pods.add(o.uid);
    if (c.ready) group.ready.add(o.uid);
    groups.set(key,group);
  }
  return [...groups.values()];
}

export function traffic(r: ArgoCdRollout, full = false) {
  const pct = (w?: number) => w !== undefined && w >= 0 && w <= 100 ? w + '%' : 'unknown';
  return 'Canary ' + pct(r.weight) + ' → ' + (full ? '100%' : pct(r.next_weight)) + (full ? ' on full promotion' : ' at next weight step');
}

export function compareHealth(r: ArgoCdRollout, nodes: ArgoCdNode[]) {
  const root = nodes.find(n => n.kind === 'Rollout' && n.namespace === r.namespace && n.name === r.name);
  const rs = (id?: string) => (id && root && nodes.find(n => n.kind === 'ReplicaSet' && n.parents.includes(root.uid) && n.name.endsWith('-'+id))?.health?.status) || 'unknown';
  return 'Stable ' + (r.stable_rs ?? '—') + ' · ' + rs(r.stable_rs) + ' / current ' + (r.current_rs ?? '—') + ' · ' + rs(r.current_rs);
}

export function chronology(history: ArgoCdHistoryEntry[]) {
  return history.slice().reverse().map(h => {
    const at = Date.parse(h.deployed_at ?? '');
    const id = Number.isSafeInteger(h.id) ? h.id : '?';
    return [Number.isFinite(at) ? new Date(at).toISOString() : 'Unknown time', '#' + id, /^[a-f0-9]{40}$/i.test(h.revision) ? h.revision.slice(0,12) : 'redacted', h.initiated_by?.automated ? 'automatic' : 'manual or unknown'].join(' · ');
  }).join('\n');
}

// Producers declare an integer schema generation and consumers their
// compatible range. Compare the target clients with the still-live schema.
export function decisionRefs(raw: string[]) {
  const refs = new Set<string>();
  for (const item of raw) {
    const id = manifest(item).metadata?.annotations?.['otto.dev/promotion'];
    if (typeof id === 'string' && /^[A-Z][A-Z0-9_]+-\d+$/.test(id)) refs.add(id);
  }
  return [...refs];
}

export function rollbackRisks(current: string[], target: string[], peers: string[] = []) {
  const live = new Map<string, number>();
  const risks = new Set<string>();
  for (const raw of [...current, ...peers]) {
    const m = manifest(raw);
    const a = m.metadata?.annotations;
    if (m.kind === 'Job' && /migrat|schema/i.test(m.metadata?.name ?? '')) risks.add('Check migration job ' + m.metadata?.name + ' before restoring clients.');
    const key = a?.['otto.dev/schema'];
    if (key && a && /^\d+$/.test(a['otto.dev/generation'])) {
      const generation = Number(a['otto.dev/generation']);
      if (live.has(key) && live.get(key) !== generation) risks.add(key + ' has conflicting declarations. Check each service.');
      live.set(key,generation);
    }
  }
  let checked = 0;
  const proposed = new Map<string,number>();
  for (const raw of target) {
    const a = manifest(raw).metadata?.annotations;
    if (a?.['otto.dev/schema'] && /^\d+$/.test(a['otto.dev/generation'])) proposed.set(a['otto.dev/schema'],Number(a['otto.dev/generation']));
  }
  for (const raw of [...target,...peers]) {
    const m = manifest(raw);
    const a = m.metadata?.annotations;
    if (!a) continue;
    const name = m.metadata?.name || 'Target';
    const own = a['otto.dev/schema'];
    if (live.has(own) && Number(a['otto.dev/generation']) !== live.get(own)) risks.add(own + ' schema changed · a rollback may leave generation ' + live.get(own) + ' in place.');
    const requires = safeJsonParseObject<Record<string,unknown>>(a['otto.dev/requires'], {});
    for (const [key,range] of Object.entries(requires)) {
      const version = live.get(key);
      if (version === undefined || !Array.isArray(range) || range.length !== 2 || !range.every(Number.isSafeInteger) || range[1] < range[0]) {
        risks.add(name + ' · ' + key + ' compatibility unknown');
      } else {
        checked++;
        const next = proposed.get(key);
        if (next !== undefined && (next < range[0] || next > range[1])) risks.add(name + ' requires ' + key + ' ' + range.join('–') + ' · incompatible with target generation ' + next);
        if (version < range[0] || version > range[1]) risks.add(name + ' requires ' + key + ' ' + range.join('–') + ' · incompatible with generation ' + version);
      }
    }
  }
  if (!checked) risks.add('No comparable dependency declarations. Verify client and migration compatibility manually.');
  return [...risks];
}
