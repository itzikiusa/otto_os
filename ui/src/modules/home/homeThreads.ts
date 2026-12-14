// Threads on Home. The workspace store splits sessions into Agents and Threads
// (lib/stores/sessionBuckets.ts) and its Agents lists (`foregroundActive`,
// `plainAgentSessions`) leave every Threads-scope session out, so Home lists
// those itself: once each, labelled as a thread, opening `#/threads/<id>`.
// Structured runtime threads are not in the session list at all — only their
// "needs you" flags are counted (`ws.threadsNeedsYouCount`) — so they show as
// one row that opens Threads. Pure: `node --test` loads it directly.

import type { Session } from '../../lib/api/types';
import type { SessionStateInfo } from '../../lib/status';
import { isForeground, opensInThreads } from '../../lib/stores/sessionBuckets';

/** Live Threads-scope sessions Threads shows, in input order (non-archived,
 *  foreground, not a connection, not a terminal-dock shell). */
export function threadSessions(sessions: readonly Session[] | undefined, pool: ReadonlyMap<string, Session> | undefined): Session[] {
  if (!sessions) return [];
  const byId = pool ?? new Map(sessions.map((s) => [s.id, s] as const));
  return sessions.filter((s) => !s.archived && s.kind !== 'connection' && isForeground(s) && opensInThreads(s, byId));
}

// The Agents widget combines both lists. Deduplicate once and compute live
// status and timestamp once per row, outside the sort comparator.
export function sessionRoster(
  agents: readonly Session[],
  threads: readonly Session[],
  stateOf: (s: Session) => SessionStateInfo,
) {
  const byId = new Map(agents.map(s => [s.id, s]));
  for (const t of threads) if (!byId.has(t.id)) byId.set(t.id, t);
  return Array.from(byId.values(), session => {
    const state = stateOf(session);
    const rank = state.key === 'needs-you' ? 0 : state.key === 'working' ? 1 : 2;
    return { session, state, rank, active: Date.parse(session.last_active_at) };
  }).sort((a, b) => a.rank - b.rank || b.active - a.active);
}

/** Route a thread opens on. */
export function threadRoute(id: string): string {
  return `threads/${encodeURIComponent(id)}`;
}

/** Threads waiting on a person that Home cannot list by name (runtime
 *  threads): the store's total minus the listed ones, never negative. */
export function unlistedWaiting(total: number | undefined, listed: number): number {
  return Math.max(0, (Number.isFinite(total) ? (total as number) : 0) - listed);
}
