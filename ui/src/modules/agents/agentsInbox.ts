import type { Repo, Session } from '../../lib/api/types';
import type { InboxClass } from '../../lib/statusWords';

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
  try {
    const saved = JSON.parse(raw ?? 'null') as Partial<AgentsInboxPreferences> | null;
    return {
      groupBy: saved?.groupBy === 'status' || saved?.groupBy === 'none' ? saved.groupBy : 'workspace',
      collapsed: Array.isArray(saved?.collapsed) ? saved.collapsed.filter((id) => typeof id === 'string') : [],
      hideThreads: saved?.hideThreads === true,
    };
  } catch {
    return { groupBy: 'workspace', collapsed: [], hideThreads: false };
  }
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

/** Compare activity timestamps once per row. Break ties by id so a refresh
 *  that brings the same rows in a different order doesn't move them. */
export function byRecent<T extends Pick<Session, 'id' | 'last_active_at'>>(list: readonly T[]): T[] {
  return list
    .map((row) => ({ row, ...parseTimestamp(row.last_active_at) }))
    .sort((a, b) => b.at - a.at || b.nanos - a.nanos || a.row.id.localeCompare(b.row.id))
    .map(({ row }) => row);
}

/** Compare creation timestamps once per row (newest first). Break ties by id
 *  so clicking a session or flipping working ↔ idle never reshuffles rows. */
export function byCreated<T extends Pick<Session, 'id'> & { created_at?: string | null }>(list: readonly T[]): T[] {
  return list
    .map((row) => ({ row, ...parseTimestamp(row.created_at) }))
    .sort((a, b) => b.at - a.at || b.nanos - a.nanos || a.row.id.localeCompare(b.row.id))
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
 *  - In `status`, `single`, and `none` modes: one recency sort followed by a
 *    stable status-bucket pass. */
export function groupAgentSessions(
  list: readonly Session[],
  statusOf: (s: Session) => SessionListStatus,
  groupBy: SessionGrouping | 'single',
  _currentWorkspaceId: string | null,
  keepInputOrder = false,
  workspaceLabel?: (id: string) => string,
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
      .sort(([a], [b]) => labelOf(a).localeCompare(labelOf(b)) || a.localeCompare(b))
      .map(([key, sessions]) => ({ kind: 'workspace' as const, key, sessions }));
  }

  const rows = groupBy === 'single' && keepInputOrder ? list : byRecent(list);
  if (groupBy === 'none') return [{ kind: 'flat', key: 'flat', sessions: rows }];

  const buckets = statusBuckets();
  for (const row of rows) buckets[statusOf(row)].push(row);
  if (groupBy === 'single') return [{ kind: 'flat', key: 'flat', sessions: STATUS_ORDER.flatMap((status) => buckets[status]) }];
  return STATUS_ORDER.filter((key) => buckets[key].length > 0).map((key) => ({ kind: 'status', key, sessions: buckets[key] }));
}

/** Search: title, provider, folder, branch or workspace name. */
export function matchesQuery(s: Session, q: string, extra: readonly (string | null | undefined)[] = []): boolean {
  const n = q.trim().toLowerCase();
  if (!n) return true;
  return [s.title, s.provider, s.cwd, ...extra].some((v) => (v ?? '').toLowerCase().includes(n));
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
