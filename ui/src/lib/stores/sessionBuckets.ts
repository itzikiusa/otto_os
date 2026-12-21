import { getCollator } from '../intlCache.ts';
// Session-list bucketing + the shown-list query — the PURE half (no runes) so
// `node --test` can exercise it; the workspace store derives every sidebar
// list from ONE `bucketSessions` pass instead of ~12 separate O(n) filters.

import type { Session } from '../api/types';
export const BUCKET_COLLATOR = getCollator();

/** = `SCRATCH_WORKSPACE_ID` (sessionScope.ts) — inlined so this module has no
 *  runtime imports (`node --test` loads it directly; the unit test pins the
 *  two equal). */
export const SCRATCH_ID = 'scratch';

/** Background-spawned session sources that never surface in the sidebar's flat
 *  session lists (they live in their own panels/views). MUST stay byte-identical
 *  to the Rust source of truth: `BACKGROUND_SESSION_SOURCES` in
 *  `crates/otto-core/src/domain.rs` (which also drives server-side durability
 *  and the `foreground=true` list filter). Every derived list filters through
 *  `isForeground` — never re-inline a source blacklist. */
export const BACKGROUND_SOURCES = new Set([
  'channel',
  'review',
  'review_summarizer',
  'skilleval',
  'skillreview',
  'product-analysis',
  'product_refine',
  'swarm',
  'canvas_assist',
  'canvas_assist_preview',
  'mockup_assist',
  'db_assist',
  'workflow',
  'vault-docs',
  'vault-docs-review',
  'pr-draft',
  'commit-draft',
  'insights',
  'run_with_otto',
  'goal_loop',
  'discovery_chat',
  'scheduled_task',
  'finding',
  'assistant',
  'design_assist',
  'browser_summarize',
  'production_plan',
  'thread_flow',
]);

/** A user-facing foreground session (sidebar-listable). */
export function isForeground(s: Session): boolean {
  const src = (s.meta as { source?: unknown } | null)?.source;
  return typeof src !== 'string' || !BACKGROUND_SOURCES.has(src);
}

/** Whether `s` belongs to the dedicated `Threads` surface (`#/threads`) rather than `#/agents`. */
export function isThreadSurfaceSession(s: Session): boolean {
  return (s.meta as { surface?: unknown } | null)?.surface === 'threads';
}

/** An IDE Terminal shell (`meta.ide_terminal`, which every IDE shell has
 *  carried since the first IDE build) stays out of every Agents list and
 *  count unless the person chose "Show in Agents" on its tab
 *  (`meta.show_in_agents`). The daemon and the IDE still see it. */
export function hiddenFromAgents(s: { meta?: Session['meta'] }): boolean {
  const m = s.meta as { ide_terminal?: unknown; show_in_agents?: unknown } | null;
  return m?.ide_terminal === true && m.show_in_agents !== true;
}

/** A session index or list to resolve a delegating parent from. */
export type SessionPool = ReadonlyMap<string, Session> | readonly Session[];

/** Parent session ID when this session was delegated or handed over from another session. */
export function delegatedParentId(s: Session | null | undefined): string | null {
  if (!s?.meta) return null;
  const m = s.meta as Record<string, unknown>;
  if (typeof m.delegated_by === 'string' && m.delegated_by.trim() !== '') return m.delegated_by.trim();
  if (typeof m.parent_session_id === 'string' && m.parent_session_id.trim() !== '') return m.parent_session_id.trim();
  if (typeof m.handover_from === 'string' && m.handover_from.trim() !== '') return m.handover_from.trim();
  const work = m.work as { parent_session_id?: unknown } | undefined;
  if (typeof work?.parent_session_id === 'string' && work.parent_session_id.trim() !== '') {
    return work.parent_session_id.trim();
  }
  return null;
}

/** THE one membership rule for Agents vs Threads: a session's own
 *  `meta.surface` decides (an explicit `'agents'`, e.g. after "Open in
 *  Terminal", wins over its parent); without one it inherits from the session
 *  that delegated it, up the chain. A parent not in `pool` counts as Agents. */
export function inThreadsScope(s: Session, pool: SessionPool = []): boolean {
  const get = (id: string): Session | undefined => ('get' in pool ? pool.get(id) : pool.find((p) => p.id === id));
  const seen = new Set<string>();
  for (let cur: Session | undefined = s; cur && !seen.has(cur.id); ) {
    const surface = (cur.meta as { surface?: unknown } | null)?.surface;
    if (surface === 'threads') return true;
    if (surface === 'agents') return false;
    seen.add(cur.id);
    const parentId = delegatedParentId(cur);
    cur = parentId ? get(parentId) : undefined;
  }
  return false;
}

/** Whether Threads shows `s` as a pane: a Threads-scope session, except a
 *  shell its terminal dock started (`meta.threads_terminal`) — Threads has
 *  no pane for one, so it opens as a terminal on Agents. */
export function opensInThreads(s: Session, pool: SessionPool = []): boolean {
  return inThreadsScope(s, pool) && (s.meta as { threads_terminal?: unknown } | null)?.threads_terminal !== true;
}

/** The route a session opens on: `threads/<id>` when Threads shows it
 *  ({@link opensInThreads}), else `agents/<id>` (also when the row isn't loaded). */
export function sessionRoute(s: Session | null | undefined, id: string, pool: SessionPool = []): string {
  return s && opensInThreads(s, pool) ? `threads/${id}` : `agents/${id}`;
}

/** Whether the sidebar lists `s` (when live): a connection, a foreground
 *  agent, or a Slack/Telegram channel ticket — the client twin of the
 *  daemon's `foreground=true&with_sources=channel` filter. */
export function isShownKind(s: Session): boolean {
  if (s.kind !== 'agent' || isForeground(s)) return true;
  return (s.meta as { source?: unknown } | null)?.source === 'channel';
}

/** The `GET /workspaces/{id}/sessions` query for the main list: live rows the
 *  sidebar shows (+ any extra background sources a mounted panel asked for). */
export function shownListQuery(extraSources: Iterable<string> = []): string {
  const srcs = ['channel', ...[...extraSources].filter((s) => s !== 'channel')].sort((a, b) =>
    a === 'channel' ? -1 : b === 'channel' ? 1 : BUCKET_COLLATOR.compare(a, b),
  );
  return `?archived=false&foreground=true&with_sources=${srcs.map(encodeURIComponent).join(',')}`;
}

/** Max ids per `?ids=` request (the daemon's cap). */
export const IDS_CHUNK = 64;

/** `ids` split into `?ids=` chunks the daemon accepts. */
export function idChunks(ids: Iterable<string>): string[][] {
  const out: string[][] = [];
  let cur: string[] = [];
  for (const id of ids) {
    cur.push(id);
    if (cur.length === IDS_CHUNK) {
      out.push(cur);
      cur = [];
    }
  }
  if (cur.length > 0) out.push(cur);
  return out;
}

/** Re-partition an already-loaded session pool across the newly selected
 *  workspace (`targetId` + scratch) and all other workspaces, deduped by id,
 *  so switching workspaces never blanks the sidebar while the daemon refresh
 *  reconciles in the background. */
export function partitionSessionsForWorkspace(
  sessions: readonly Session[],
  otherWsSessions: readonly Session[],
  targetId: string,
  otherWorkspaceIds: ReadonlySet<string> | null,
  visible: (s: Session) => boolean,
): { sessions: Session[]; otherWsSessions: Session[] } {
  const seen = new Set<string>();
  const nextSessions: Session[] = [];
  const nextOther: Session[] = [];
  for (const s of [...sessions, ...otherWsSessions]) {
    if (seen.has(s.id)) continue;
    seen.add(s.id);
    if (s.workspace_id === targetId || s.workspace_id === SCRATCH_ID) {
      if (visible(s)) nextSessions.push(s);
    } else if (!s.archived && visible(s) && (otherWorkspaceIds === null || otherWorkspaceIds.has(s.workspace_id))) {
      nextOther.push(s);
    }
  }
  return { sessions: nextSessions, otherWsSessions: nextOther };
}

const byRecent = (a: Session, b: Session): number => BUCKET_COLLATOR.compare(b.last_active_at, a.last_active_at);

export interface SessionBuckets {
  /** Non-archived rows. */
  active: Session[];
  /** Non-archived, foreground `#/agents` scope (excludes `#/threads` surface). */
  foregroundActive: Session[];
  /** Non-archived, foreground `#/threads` scope sessions ({@link inThreadsScope}). */
  threads: Session[];
  /** Non-archived agents of the current workspace (not scratch, not `#/threads`). */
  agent: Session[];
  /** Foreground `#/agents` sessions of the scratch workspace ("No workspace" group). */
  scratch: Session[];
  /** Non-archived connection sessions. */
  connection: Session[];
  /** Foreground `#/agents` sessions of the current workspace (sidebar "Agents"). */
  plainAgent: Session[];
  /** Telegram / Slack channel agents, newest first. */
  telegram: Session[];
  slack: Session[];
}

/** ONE pass over `sessions` into every sidebar list (each keeps the input
 *  order; the channel groups are sorted newest first). */
export function bucketSessions(sessions: readonly Session[], byId?: ReadonlyMap<string, Session>): SessionBuckets {
  const pool = byId ?? new Map(sessions.map((s) => [s.id, s] as const));
  const b: SessionBuckets = {
    active: [],
    foregroundActive: [],
    threads: [],
    agent: [],
    scratch: [],
    connection: [],
    plainAgent: [],
    telegram: [],
    slack: [],
  };
  for (const s of sessions) {
    if (s.archived) continue;
    b.active.push(s);
    const fg = isForeground(s);
    const inThreads = inThreadsScope(s, pool);
    if (inThreads) {
      if (fg && s.kind !== 'connection') b.threads.push(s);
      continue;
    }
    if (hiddenFromAgents(s)) continue;
    if (fg) b.foregroundActive.push(s);
    if (s.kind === 'connection') {
      b.connection.push(s);
      continue;
    }
    if (s.kind !== 'agent') continue;
    if (s.workspace_id === SCRATCH_ID) {
      if (fg) b.scratch.push(s);
      continue;
    }
    b.agent.push(s);
    if (fg) b.plainAgent.push(s);
    const ch = (s.meta as { channel?: unknown } | null)?.channel;
    if (ch === 'telegram') b.telegram.push(s);
    else if (ch === 'slack') b.slack.push(s);
  }
  b.telegram.sort(byRecent);
  b.slack.sort(byRecent);
  return b;
}

/** The exact sessions counted by the green "Agents N" badge: of the row groups
 *  the Agents section renders (current workspace agents, "No workspace", and —
 *  with All workspaces on — every other workspace's group), the rows whose dot
 *  is the green "working" one — live status `working` (events-fed, else row's
 *  own) and not flagged needs-you, whose dot wins (`sessionState`). */
export function visibleWorkingSessions(
  groups: readonly (readonly Session[])[],
  statusMap: Readonly<Record<string, string>>,
  needsYou: Readonly<Record<string, boolean>>,
): Session[] {
  const seen = new Set<string>();
  const out: Session[] = [];
  for (const rows of groups) {
    for (const s of rows) {
      if (seen.has(s.id)) continue;
      seen.add(s.id);
      if ((statusMap[s.id] ?? s.status) === 'working' && needsYou[s.id] !== true) out.push(s);
    }
  }
  return out;
}

/** The "Agents N" badge count over the exact {@link visibleWorkingSessions}. */
export function visibleWorkingCount(
  groups: readonly (readonly Session[])[],
  statusMap: Readonly<Record<string, string>>,
  needsYou: Readonly<Record<string, boolean>>,
): number {
  return visibleWorkingSessions(groups, statusMap, needsYou).length;
}

/** The exact "waiting on you" count over the same deduplicated agent scope as
 *  {@link visibleWorkingSessions} so both halves of the Agents badge agree
 *  across single-workspace and all-workspaces scope (OT-05.31). */
export function visibleNeedsYouCount(
  groups: readonly (readonly Session[])[],
  needsYou: Readonly<Record<string, boolean>>,
): number {
  const seen = new Set<string>();
  let count = 0;
  for (const rows of groups) {
    for (const s of rows) {
      if (seen.has(s.id)) continue;
      seen.add(s.id);
      if (needsYou[s.id] === true) count++;
    }
  }
  return count;
}

/** Saved filter state while temporarily revealing the exact working sessions
 *  counted by the green Agents badge ("Show N working"). */
export interface WorkingRevealState {
  savedNeedsYouFilter: boolean;
  savedQuery: string;
  returnRoute: string | null;
}

/** Enter working-session reveal without clobbering an already-saved prior
 *  filter if the reveal action is triggered more than once. */
export function beginWorkingReveal(
  existing: WorkingRevealState | null,
  current: { needsYouFilter: boolean; query: string; returnRoute: string | null },
): WorkingRevealState {
  if (existing) return existing;
  return {
    savedNeedsYouFilter: current.needsYouFilter,
    savedQuery: current.query,
    returnRoute: current.returnRoute,
  };
}

/** True when `reveal` paused an explicit filter (search query or Needs-you). */
export function hasPausedFilter(reveal: WorkingRevealState | null | undefined): boolean {
  if (!reveal) return false;
  return reveal.savedNeedsYouFilter || reveal.savedQuery.trim() !== '';
}

/** Count how many badge-counted working sessions are currently hidden by active
 *  inbox filters or collapsed workspace groups. */
export function hiddenWorkingCount(
  working: readonly Pick<Session, 'id'>[],
  visibleIds: ReadonlySet<string>,
): number {
  let hidden = 0;
  for (const s of working) {
    if (!visibleIds.has(s.id)) hidden++;
  }
  return hidden;
}

/** Row-menu label for revealing the exact sessions counted by the green badge. */
export function showWorkingMenuLabel(workingCount: number): string {
  return `Show ${workingCount} working`;
}
