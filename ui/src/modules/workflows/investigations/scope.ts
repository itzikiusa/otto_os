// Scoped runtime evidence (backlog E4). Every piece of evidence can carry the
// cues it came with — connection, account, region, cluster, namespace,
// deployment, revision — and an investigation can be pinned to one connection.
// Nothing is joined silently: different accounts / clusters / namespaces and
// missing revisions are explained, evidence from another connection is
// refused, and changing the pinned connection marks what was gathered under
// the old one as stale instead of quietly treating it as current.
// Pure (no imports at runtime) so node --test can load it.
import type { Env, Evidence, Investigation } from './investigationModel.ts';

export const SCOPE_FIELDS = ['account', 'region', 'cluster', 'namespace'] as const;
export const JOIN_FIELDS = ['deployment', 'revision'] as const;
export type ScopeField = (typeof SCOPE_FIELDS)[number] | (typeof JOIN_FIELDS)[number];
export type Scope = Partial<Record<ScopeField | 'connection', string>>;
export type Connection = { name: string; environment: Env; since: number } & Partial<Record<(typeof SCOPE_FIELDS)[number], string>>;

const LABEL: Record<ScopeField, string> = { account: 'account', region: 'region', cluster: 'cluster', namespace: 'namespace', deployment: 'deployment', revision: 'revision' };
const ENVS = ['dev', 'staging', 'prod'];
const clean = (v: unknown): string => (typeof v === 'string' ? v.trim().slice(0, 120) : '');

/** Validated scope cues; empty fields are dropped; null when there are none. */
export function scopeOf(v: unknown): Scope | null {
  if (!v || typeof v !== 'object') return null;
  const r = v as Record<string, unknown>;
  const out: Scope = {};
  for (const k of ['connection', ...SCOPE_FIELDS, ...JOIN_FIELDS] as const) { const s = clean(r[k]); if (s) out[k] = s; }
  return Object.keys(out).length ? out : null;
}

export function connectionOf(v: unknown): Connection | null {
  if (!v || typeof v !== 'object') return null;
  const r = v as Record<string, unknown>;
  const name = clean(r.name);
  if (!name || typeof r.environment !== 'string' || !ENVS.includes(r.environment) || typeof r.since !== 'number' || !(r.since > 0)) return null;
  const c: Connection = { name, environment: r.environment as Env, since: r.since };
  for (const k of SCOPE_FIELDS) { const s = clean(r[k]); if (s) c[k] = s; }
  return c;
}

/** "conn staging-eks · account 1111 · region eu-west-1 · …" */
export function scopeLine(s: Scope | null | undefined): string {
  if (!s) return '';
  const parts = s.connection ? ['via ' + s.connection] : [];
  for (const k of [...SCOPE_FIELDS, ...JOIN_FIELDS]) if (s[k]) parts.push(LABEL[k] + ' ' + s[k]);
  return parts.join(' · ');
}

/** Cues the pinned connection supplies for new evidence (kept, never guessed). */
export function defaultsFrom(c: Connection | undefined): Scope {
  if (!c) return {};
  const s: Scope = { connection: c.name };
  for (const k of SCOPE_FIELDS) if (c[k]) s[k] = c[k];
  return s;
}

/** Before adding: refuse evidence from another connection; explain cue mismatches. */
export function checkScope(inv: Investigation, scope: Scope | null): { ok: true; notes: string[] } | { ok: false; error: string } {
  const c = inv.connection;
  if (!c || !scope) return { ok: true, notes: [] };
  if (scope.connection && scope.connection !== c.name) {
    return { ok: false, error: 'This came from connection ' + scope.connection + '; the investigation is pinned to ' + c.name + '. It was not added — change the connection first, or start a separate investigation.' };
  }
  const notes: string[] = [];
  for (const k of SCOPE_FIELDS) if (scope[k] && c[k] && scope[k] !== c[k]) notes.push('Its ' + LABEL[k] + ' is ' + scope[k] + ', not ' + c[k] + ' — it is kept apart, not joined.');
  return { ok: true, notes };
}

/** Pin (or change) the connection. Another environment is refused; evidence
 *  gathered under a different connection becomes stale. */
export function pinConnection(inv: Investigation, next: Omit<Connection, 'since'>, now: number):
  { ok: true; inv: Investigation; invalidated: string[] } | { ok: false; error: string } {
  const c = connectionOf({ ...next, since: now });
  if (!c) return { ok: false, error: 'Name the connection.' };
  if (c.environment !== inv.environment) {
    return { ok: false, error: c.name + ' is ' + c.environment + '; this investigation is ' + inv.environment + '. It was not switched — start a separate investigation for ' + c.environment + '.' };
  }
  const invalidated: string[] = [];
  const evidence = inv.evidence.map((e): Evidence => {
    const from = e.scope?.connection;
    if (from && from !== c.name && !e.staleFrom) { invalidated.push(e.id); return { ...e, staleFrom: from }; }
    if (from && from === c.name && e.staleFrom) { const { staleFrom: _, ...rest } = e; return rest; }
    return e;
  });
  return { ok: true, inv: { ...inv, connection: c, evidence, updatedAt: now }, invalidated };
}

/** Why evidence does or doesn't join up, in plain words. */
export function joinReport(inv: Investigation): string[] {
  const out: string[] = [];
  const scoped = inv.evidence.filter((e) => e.scope);
  for (const k of SCOPE_FIELDS) {
    const counts = new Map<string, number>();
    for (const e of scoped) if (e.scope?.[k]) counts.set(e.scope[k]!, (counts.get(e.scope[k]!) ?? 0) + 1);
    if (counts.size > 1) out.push('Evidence spans ' + counts.size + ' ' + LABEL[k] + 's (' + [...counts].map(([v, n]) => v + ': ' + n).join(', ') + ') — they are not joined.');
  }
  const noRev = scoped.filter((e) => e.scope?.deployment && !e.scope.revision);
  if (noRev.length) out.push(noRev.length + (noRev.length === 1 ? ' item names' : ' items name') + ' a deployment without a revision — it can’t be matched to a commit or deploy.');
  const revs = new Set(scoped.map((e) => e.scope?.revision).filter(Boolean));
  for (const r of inv.related.filter((x) => x.kind === 'deployment' || x.kind === 'commit')) {
    if (r.ref.trim() && revs.size && !revs.has(r.ref.trim())) out.push(r.kind + ' ' + r.ref.trim() + ' has no evidence from that revision.');
  }
  const stale = inv.evidence.filter((e) => e.staleFrom);
  if (stale.length) out.push(stale.length + (stale.length === 1 ? ' item was' : ' items were') + ' gathered under a previous connection (' + [...new Set(stale.map((e) => e.staleFrom))].join(', ') + ') — treat as stale.');
  const unscoped = inv.evidence.length - scoped.length;
  if (inv.connection && unscoped) out.push(unscoped + (unscoped === 1 ? ' item has' : ' items have') + ' no scope cues — it can’t be tied to ' + inv.connection.name + '.');
  return out;
}
