// Device history contains navigation metadata only. A task visit points
// back to an existing link, never a second copy of its label or contents.
import { lsGet, lsRemove, lsSet } from './storage.ts';
import { safeJsonParse } from './safeJson.ts';
import { newId } from './id.ts';
import { cleanTaskLink, linkIdentity, taskId, type TaskLink, type TaskScope } from './workspaceTasks.ts';

type Location = Extract<TaskLink, { kind: 'ide' | 'database' | 'git' }>;
export type Visit = Location | { kind: 'connection'; id: string; label: string } | { kind: 'task'; uid: string };
export type Viewed = { id: string; at: number; visit: Visit };
export type History = { since: number; hidden: Record<string, number>; entries: Viewed[] };

export const RECENT_PREFIX = 'otto.recent.v1.';
const userPrefix = (user: string) => RECENT_PREFIX + JSON.stringify(user) + '.';
export const recentKey = (scope: TaskScope) => userPrefix(scope.user) + JSON.stringify(scope.workspace);
const cutoff = (scope: TaskScope) => userPrefix(scope.user) + 'since';
const timestamp = (value: unknown): number => typeof value === 'number' && Number.isSafeInteger(value) && value > 0 && value < 8640000000000000 ? value : 0;
const MAX_VISITS = 50;

export function identity(visit: Visit): string {
  switch (visit.kind) {
    case 'task': return 'task:' + visit.uid;
    case 'connection': return 'connection:' + visit.id;
    default: return linkIdentity(visit);
  }
}

function clean(value: unknown): Visit | null {
  if (!value || typeof value !== 'object') return null;
  const { kind, id, uid, label } = value as Record<string, unknown>;
  if (kind === 'task' && taskId(uid)) return { kind, uid };
  if (kind === 'connection' && taskId(id) && typeof label === 'string' && label.trim()) return { kind, id, label };
  const link = cleanTaskLink(value);
  return link && (link.kind === 'ide' || link.kind === 'database' || (link.kind === 'git' && link.tab === 'pr')) ? link : null;
}

export function readHistory(scope: TaskScope): History {
  const out: History = { since: timestamp(Number(lsGet(cutoff(scope)))), hidden: {}, entries: [] };
  const source = safeJsonParse<{ since?: unknown; hidden?: Record<string, unknown>; entries?: { id?: unknown; visit?: unknown; at?: unknown }[] } | null>(lsGet(recentKey(scope)), null);
  if (source && typeof source === 'object') {
    out.since = Math.max(out.since, timestamp(source?.since));
    for (const [key, at] of Object.entries(source?.hidden ?? {})) {
      if (/^(design|session|task):[a-zA-Z0-9_-]+$/.test(key) && timestamp(at)) out.hidden[key] = timestamp(at);
    }
    if (!Array.isArray(source?.entries)) return out;
    const seen = new Set<string>();
    for (const entry of source.entries) {
      const visit = clean(entry?.visit);
      const at = timestamp(entry?.at);
      if (!visit || !taskId(entry.id) || at <= out.since || seen.has(identity(visit)) || seen.has(entry.id)) continue;
      seen.add(entry.id);
      seen.add(identity(visit));
      out.entries.push({ id: entry.id, at, visit });
      if (out.entries.length >= MAX_VISITS) break;
    }
  }
  return out;
}

function write(scope: TaskScope, history: History): boolean {
  const key = recentKey(scope), value = JSON.stringify(history);
  lsSet(key, value);
  return lsGet(key) === value;
}

export function rememberVisit(scope: TaskScope, value: Visit, at = Date.now()): boolean {
  const visit = clean(value);
  if (!visit) return false;
  const history = readHistory(scope);
  if (at <= history.since) return false;
  const key = identity(visit);
  const prior = history.entries.find(e => identity(e.visit) === key);
  if (prior && prior.at > at) return false;
  history.entries = [{ id: prior?.id ?? newId(), at, visit }, ...history.entries.filter(e => identity(e.visit) !== key)]
    .sort((a,b) => b.at - a.at).slice(0, MAX_VISITS);
  return write(scope, history);
}

export function removeRecent(scope: TaskScope, ids: readonly string[], keys: readonly string[], at: number): boolean {
  const history = readHistory(scope);
  const idSet = new Set(ids);
  history.entries = history.entries.filter(e => !idSet.has(e.id) || e.at > at);
  // Task, design and finished-session rows are derived from other stores.
  // Hide just the current revision. A new visit or update makes it visible.
  for (const key of keys) if (/^(design|session|task):[a-zA-Z0-9_-]+$/.test(key)) history.hidden[key] = Math.max(at, Date.now());
  return write(scope, history);
}

export function clearRecent(scope: TaskScope, device: boolean): boolean {
  const since = Date.now();
  if (!device) return write(scope, { since, hidden: {}, entries: [] });
  // Restrict device-wide cleanup to this account's history namespace.
  try {
    const prefix = userPrefix(scope.user);
    const keys = Object.keys(localStorage).filter(k => k.startsWith(prefix) && k !== cutoff(scope));
    lsSet(cutoff(scope), String(since));
    if (lsGet(cutoff(scope)) !== String(since)) return false;
    for (const key of keys) lsRemove(key);
    return keys.every(k => lsGet(k) === null);
  } catch { return false; }
}
