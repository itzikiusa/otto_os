import { getCollator } from '../intlCache.ts';
// Sidebar session order — the PURE half (no runes, no DOM) so `node --test`
// can exercise it and the store file can re-export it. "Fixed" (the default) is
// newest created first and "Recent" follows activity (both sorted by the
// inbox); "Manual" applies a persisted id order.
import type { Id } from '../api/types';

export type OrderMode = 'fixed' | 'recent' | 'manual' | 'tokens';
export const ORDER_MODES: readonly OrderMode[] = ['fixed', 'recent', 'manual', 'tokens'];
export const LS_SESSION_ORDER = 'otto_session_order_'; // + ws key → { mode, order: Id[] }
/** The ws key of the All workspaces list: opening a row there switches the
 *  current workspace, which must not bring another order with it. */
export const ALL_WORKSPACES_ORDER = 'all';
export const SESSION_COLLATOR = getCollator();

/** Manual order: ids NOT in `order` (new sessions) go on TOP, newest created first (string compare — ISO), so
 *  activity never moves them; then the known ids in `order`'s sequence. Ids in `order` with no session are ignored. */
export function applyOrder<T extends { id: Id; created_at: string }>(sessions: T[], order: Id[]): T[] {
  const byId = new Map(sessions.map((s) => [s.id, s]));
  const known = new Set(order.filter((id) => byId.has(id)));
  const fresh = sessions
    .filter((s) => !known.has(s.id))
    .sort((a, b) => SESSION_COLLATOR.compare(b.created_at, a.created_at));
  const seen = new Set<Id>();
  const rest: T[] = [];
  for (const id of order) {
    const s = byId.get(id);
    if (s && !seen.has(id)) {
      rest.push(s);
      seen.add(id);
    }
  }
  return [...fresh, ...rest];
}

/** Pull `fromId` out of `ids` and reinsert at `toId`'s position (ui.reorderSidebar semantics); unknown ids ⇒ unchanged. */
export function reorder(ids: Id[], fromId: Id, toId: Id): Id[] {
  if (fromId === toId) return ids;
  const next = [...ids];
  const from = next.indexOf(fromId);
  const to = next.indexOf(toId);
  if (from < 0 || to < 0) return ids;
  next.splice(from, 1);
  next.splice(to, 0, fromId);
  return next;
}

/** Tokens order (A5): most tokens first; sessions with no recorded usage
 *  keep their incoming (recent) order after them. Stable for ties. */
export function applyTokenOrder<T extends { id: Id }>(sessions: T[], tokens: Record<Id, number>): T[] {
  return sessions
    .map((s, i) => ({ s, i, t: tokens[s.id] ?? -1 }))
    .sort((a, b) => b.t - a.t || a.i - b.i)
    .map((x) => x.s);
}
