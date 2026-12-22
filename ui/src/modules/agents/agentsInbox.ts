import { getCollator } from '../../lib/intlCache.ts';
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import type { Repo, Session } from '../../lib/api/types';
import type { InboxClass } from '../../lib/statusWords';
import { SCRATCH_ID, delegatedParentId } from '../../lib/stores/sessionBuckets.ts';
import { inboxOrder } from '../threads/threadFamilies.ts'; // ui-guards: allow — shared session family ordering

export const SESSION_GROUPING_LABELS = { workspace: 'Workspace', status: 'Status', none: 'None' } as const;
export type SessionGrouping = keyof typeof SESSION_GROUPING_LABELS;

export interface AgentsInboxPreferences {
  groupBy: SessionGrouping;
  collapsed: string[];
  hideThreads: boolean;
}

export function agentsInboxPrefsKey(userId: string | null | undefined): string {
  return `otto_agents_inbox:${userId ?? 'anonymous'}`;
}

export function parseAgentsInboxPreferences(raw: string | null): AgentsInboxPreferences {
  const saved = safeJsonParseObject<Record<string, unknown>>(raw, {});
  return {
    groupBy: saved.groupBy === 'status' || saved.groupBy === 'none' ? saved.groupBy : 'workspace',
    collapsed: Array.isArray(saved.collapsed) ? saved.collapsed.filter((id): id is string => typeof id === 'string') : [],
    hideThreads: saved.hideThreads === true,
  };
}

/** Return structured runtime threads for the Agents inbox, or an empty list
 *  when the user has enabled "Hide threads". */
export function visibleInboxThreads<T>(threads: readonly T[], hideThreads: boolean): T[] {
  return hideThreads ? [] : (threads as T[]);
}

export const SESSION_LIST_STATUS_LABELS = { needs: 'Needs you', working: 'Working', idle: 'Idle', done: 'Done' } as const;
export type SessionListStatus = keyof typeof SESSION_LIST_STATUS_LABELS;
const STATUS_ORDER = Object.keys(SESSION_LIST_STATUS_LABELS) as SessionListStatus[];
type StatusBuckets = Record<SessionListStatus, Session[]>;

export type InboxGroup =
  | { kind: 'workspace'; key: string; sessions: readonly Session[] }
  | { kind: 'status'; key: SessionListStatus; sessions: readonly Session[] }
  | { kind: 'flat'; key: 'flat'; sessions: readonly Session[] };

/** Keep the row's specific outcome word (e.g. Failed) in the Done group. */
export function sessionListStatus(key: string, cls: InboxClass): SessionListStatus {
  if (cls === 'needs' || cls === 'working') return cls;
  if (cls === 'done' || cls === 'failed' || key === 'stopped' || key === 'ended') return 'done';
  return 'idle';
}

function parseTimestamp(ts: string | null | undefined): { at: number; nanos: number } {
  if (!ts) return { at: 0, nanos: 0 };
  // Date.parse truncates the daemon's fractional seconds to milliseconds.
  const fraction = /\.\d{3}(\d{1,6})/.exec(ts)?.[1];
  return { at: Date.parse(ts) || 0, nanos: Number(fraction?.padEnd(6, '0') ?? 0) };
}

const INBOX_COLLATOR = getCollator();

/** Compare activity timestamps once per row. Break ties by id so a refresh
 *  that brings the same rows in a different order doesn't move them. */
export function byRecent<T extends Pick<Session, 'id' | 'last_active_at'>>(list: readonly T[]): T[] {
  return list
    .map((row) => ({ row, ...parseTimestamp(row.last_active_at) }))
    .sort((a, b) => b.at - a.at || b.nanos - a.nanos || INBOX_COLLATOR.compare(a.row.id, b.row.id))
    .map(({ row }) => row);
}

/** Compare creation timestamps once per row (newest first). Break ties by id
 *  so clicking a session or flipping working ↔ idle never reshuffles rows. */
export function byCreated<T extends Pick<Session, 'id'> & { created_at?: string | null }>(list: readonly T[]): T[] {
  return list
    .map((row) => ({ row, ...parseTimestamp(row.created_at) }))
    .sort((a, b) => b.at - a.at || b.nanos - a.nanos || INBOX_COLLATOR.compare(a.row.id, b.row.id))
    .map(({ row }) => row);
}

function statusBuckets(): StatusBuckets {
  return { needs: [], working: [], idle: [], done: [] };
}

/** Group sessions for the Agents inbox.
 *  - In `workspace` mode: workspace groups stay in a completely stable
 *    alphabetical order by `workspaceLabel(id)` (falling back to `id`, tie-broken
 *    by `id`) — never hoisting `currentWorkspaceId` — and rows inside each group
 *    sort stably by `created_at` descending (tie-broken by `id`) so switching
 *    sessions or status/activity flips never reshuffle the sidebar.
 *  - In `status`, `single`, and `none` modes: `order` decides. `fixed` (the
 *    default) is that same `created_at` order, so a row has one place in every
 *    scope and only `status` groups move it. `recent` sorts by last activity,
 *    and `single` then lists by status. `keepInputOrder` (a manual or token
 *    sort) keeps the list exactly as given. */
export function groupAgentSessions(
  list: readonly Session[],
  statusOf: (s: Session) => SessionListStatus,
  groupBy: SessionGrouping | 'single',
  _currentWorkspaceId: string | null,
  keepInputOrder = false,
  workspaceLabel?: (id: string) => string,
  order: 'fixed' | 'recent' = 'fixed',
): InboxGroup[] {
  if (list.length === 0) return [];

  if (groupBy === 'workspace') {
    const workspaces = new Map<string, Session[]>();
    for (const row of byCreated(list)) {
      let groupRows = workspaces.get(row.workspace_id);
      if (!groupRows) {
        groupRows = [];
        workspaces.set(row.workspace_id, groupRows);
      }
      groupRows.push(row);
    }
    const labelOf = (id: string): string => workspaceLabel?.(id) ?? id;
    return [...workspaces.entries()]
      .sort(([a], [b]) => INBOX_COLLATOR.compare(labelOf(a), labelOf(b)) || INBOX_COLLATOR.compare(a, b))
      .map(([key, sessions]) => ({ kind: 'workspace' as const, key, sessions }));
  }

  const rows = groupBy === 'single' && keepInputOrder ? list : order === 'recent' ? byRecent(list) : byCreated(list);
  if (groupBy === 'none' || (groupBy === 'single' && order === 'fixed')) return [{ kind: 'flat', key: 'flat', sessions: rows }];

  const buckets = statusBuckets();
  for (const row of rows) buckets[statusOf(row)].push(row);
  if (groupBy === 'single') return [{ kind: 'flat', key: 'flat', sessions: STATUS_ORDER.flatMap((status) => buckets[status]) }];
  return STATUS_ORDER.filter((key) => buckets[key].length > 0).map((key) => ({ kind: 'status', key, sessions: buckets[key] }));
}

/** The score that keeps an already sorted list in its order once threadFamilies
 *  `inboxOrder` nests workers under their parents. With `hold` a family has its
 *  parent's place, so a worker that starts or stops moves no other row.
 *  Without it the family rises to its first member. */
export function familyScore(sessions: readonly Session[], parentOf: (s: Session) => string | null, hold: boolean): (s: Session) => number {
  const position = new Map(sessions.map((s, index) => [s.id, index]));
  if (!hold) return (s) => position.get(s.id) ?? 0;
  return (s) => {
    const parent = parentOf(s);
    const nested = !!parent && parent !== s.id && position.has(parent);
    return (position.get(s.id) ?? 0) + (nested ? sessions.length : 0);
  };
}

export interface InboxListRow {
  session: Session;
  /** Nested under its parent. */
  child: boolean;
  /** Nested under a parent from another workspace, so it names its own. */
  away: boolean;
}

/** Sorted sessions as rows. Workers nest under their parent, which keeps its
 *  place (`hold`) or rises with them (`rise`). Manual order ignores the links (`flat`). */
export function familyRows(sessions: readonly Session[], family: 'flat' | 'hold' | 'rise'): InboxListRow[] {
  // Most groups have no workers: their rows are already in display order.
  if (family === 'flat' || !sessions.some((s) => delegatedParentId(s))) return sessions.map((session) => ({ session, child: false, away: false }));
  const workspaceOf = new Map(sessions.map((s) => [s.id, s.workspace_id]));
  return inboxOrder(sessions, familyScore(sessions, delegatedParentId, family === 'hold'), delegatedParentId)
    .map(({ session, child }) => ({ session, child, away: child && workspaceOf.get(delegatedParentId(session) ?? '') !== session.workspace_id }));
}

/** A manual or token sort orders the workspace's own terminals. The rows after
 *  them (scratch, threads) keep their place too: newest created first. */
export function keptOrder(own: readonly Session[], others: readonly Session[]): Session[] {
  return [...own, ...byCreated(others)];
}

/** How many of these sessions need you or are working, whatever the search. */
export function statusCounts(sessions: Iterable<Session>, classOf: (s: Session) => InboxClass): { needs: number; working: number } {
  const counts = { needs: 0, working: 0 };
  for (const s of sessions) {
    const cls = classOf(s);
    if (cls === 'needs' || cls === 'working') counts[cls]++;
  }
  return counts;
}

/** The workspace a session is listed under. A scratch session has none. */
export function sessionWorkspaceName(id: string | null | undefined, workspaces: ReadonlyMap<string, { name: string }>): string {
  return !id || id === SCRATCH_ID ? 'No workspace' : (workspaces.get(id)?.name ?? 'Workspace');
}

/** Filter the already sorted groups. A query changes membership, never the
 *  relative order. Family nesting happens afterwards so a matching worker is
 *  still reachable if its parent doesn't match. */
export function filterInboxGroups(groups: readonly InboxGroup[], matches: (s: Session) => boolean): InboxGroup[] {
  const out: InboxGroup[] = [];
  for (const group of groups) {
    const sessions = group.sessions.filter(matches);
    if (sessions.length) out.push(sessions.length === group.sessions.length ? group : { ...group, sessions });
  }
  return out;
}

/** Normalize once per query. Resolving the repository branch may walk the
 *  entire folder path, so check the cheaper fields first. */
export function sessionMatcher(
  q: string,
  workspace: (id: string) => string,
  branch: (s: Session) => string | null,
): (s: Session) => boolean {
  const needle = q.trim().toLowerCase();
  if (!needle) return () => true;
  const hit = (v: string | null | undefined) => !!v && v.toLowerCase().includes(needle);
  return (s: Session) => hit(s.title) || hit(s.provider) || hit(s.cwd) || hit(workspace(s.workspace_id)) || hit(branch(s));
}

/** Build a normalized path → repo map once so per-row branch lookup avoids
 *  scanning `repos` for every session row. */
export function buildRepoPathMap(repos: readonly Repo[], fallback: readonly Repo[] = []): Map<string, Repo> {
  const map = new Map<string, Repo>();
  for (const r of repos) {
    const p = r.path.replace(/\/+$/, '');
    if (p && !map.has(p)) map.set(p, r);
  }
  for (const r of fallback) {
    const p = r.path.replace(/\/+$/, '');
    if (p && !map.has(p)) map.set(p, r);
  }
  return map;
}

/** Match a session's `cwd` (or any ancestor directory) against a prebuilt
 *  normalized path → repo map. */
export function findRepoByPath(cwd: string | null | undefined, map: ReadonlyMap<string, Repo>): Repo | null {
  if (!cwd || map.size === 0) return null;
  let p = cwd.replace(/\/+$/, '');
  while (p) {
    const hit = map.get(p);
    if (hit) return hit;
    const slash = p.lastIndexOf('/');
    if (slash <= 0) break;
    p = p.slice(0, slash);
  }
  return null;
}

/** Use the session's branch when known, otherwise the matching repository. */
export function sessionBranch(
  s: Session,
  repos: ReadonlyMap<string, Repo>,
  branchForRepo: (id: string) => string | null,
): string | null {
  const meta = s.meta;
  const branch = meta?.git_branch ?? meta?.branch ?? meta?.worktree_branch;
  if (typeof branch === 'string' && branch.trim()) return branch.trim();
  const repo = findRepoByPath(s.cwd, repos);
  return repo ? branchForRepo(repo.id) : null;
}

/** Pick the next session that needs attention after `activeId` (wrapping around),
 *  never returning `activeId` itself when another session needs attention. */
export function nextNeedsYouSession(
  sessions: readonly Session[],
  activeId: string | null,
  isNeedsYou: (id: string) => boolean,
): Session | null {
  const flagged = sessions.filter((s) => !s.archived && isNeedsYou(s.id));
  if (flagged.length === 0) return null;
  const idx = activeId ? flagged.findIndex((s) => s.id === activeId) : -1;
  if (idx >= 0) {
    if (flagged.length === 1) return null;
    return flagged[(idx + 1) % flagged.length];
  }
  return flagged[0];
}

export interface OverviewState {
  status: string;
  kind: InboxClass;
  stale: boolean;
  parentId: string | null;
  workspace: string;
}

/** Keep a waiting child visible on its own, even when its parent is idle or
 *  collapsed in the inbox. Join only within the already permitted scope. */
export function sessionOverview(sessions: readonly Session[], describe: (s: Session) => OverviewState) {
  const unique = new Map(sessions.map(s => [s.id, s]));
  const rank: Record<InboxClass, number> = { needs: 0, failed: 1, working: 2, done: 3, rest: 4 };
  return Array.from(unique.values(), session => {
    const state = describe(session);
    const parent = state.parentId && state.parentId !== session.id ? unique.get(state.parentId) : null;
    const parentTitle = parent && parent.workspace_id === session.workspace_id ? parent.title : null;
    return { ...state, session, parentTitle };
  }).sort((a, b) => rank[a.kind] - rank[b.kind]);
}
