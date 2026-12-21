// Pending turn-focus navigation coordinator shared by Agents and structured
// Runtime Threads (OT-05.30). Lives in `lib/` so both `modules/agents` and
// `modules/threads` coordinate deep-linked turn focus without cross-module imports.

export interface TurnFocusRequest {
  sessionId: string;
  turnId: string;
  nonce: number;
}

export interface TurnFocusTarget {
  turnIndex: number;
  renderId: string;
}

type Listener = (req: TurnFocusRequest) => void;

const pendingBySession = new Map<string, TurnFocusRequest>();
const listeners = new Set<Listener>();
let nextNonce = 1;

/** Return a trimmed non-empty turn identifier, or null when no turn is available. */
export function normalizeTurnId(turnId: string | null | undefined): string | null {
  if (typeof turnId !== 'string') return null;
  const clean = turnId.trim();
  return clean.length > 0 ? clean : null;
}

/** Queue focus on a specific turn of `sessionId` and notify active listeners
 *  (e.g. an already-mounted SessionView, ConversationView, or RuntimeThread). */
export function requestTurnFocus(sessionId: string, turnId: string | null | undefined): TurnFocusRequest | null {
  const cleanSession = sessionId.trim();
  const cleanTurn = normalizeTurnId(turnId);
  if (!cleanSession || !cleanTurn) return null;
  const req: TurnFocusRequest = {
    sessionId: cleanSession,
    turnId: cleanTurn,
    nonce: nextNonce++,
  };
  pendingBySession.set(cleanSession, req);
  for (const fn of [...listeners]) fn(req);
  return req;
}

/** Read the currently pending turn-focus request for `sessionId`, if any. */
export function peekTurnFocus(sessionId: string): TurnFocusRequest | null {
  return pendingBySession.get(sessionId) ?? null;
}

/** Consume the pending request for `sessionId` when its nonce still matches. */
export function consumeTurnFocus(sessionId: string, nonce: number): boolean {
  const cur = pendingBySession.get(sessionId);
  if (!cur || cur.nonce !== nonce) return false;
  pendingBySession.delete(sessionId);
  return true;
}

/** Subscribe to new turn-focus requests; returns an unsubscribe callback. */
export function subscribeTurnFocus(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Reset all pending turn-focus requests (used by unit tests). */
export function clearAllTurnFocus(): void {
  pendingBySession.clear();
}

/** Resolve a target `turnId` against loaded flat `turns` and grouped render items
 *  so `ConversationView` can mount the right window slice (`turnIndex`), unfold
 *  work steps (`ctx.revealId = renderId`), and scroll to `[data-turn-id="${renderId}"]`. */
export function resolveTurnFocusTarget(
  turns: readonly { id: string }[],
  groups: readonly { id: string; turns: readonly { id: string }[] }[],
  turnId: string,
): TurnFocusTarget | null {
  const clean = normalizeTurnId(turnId);
  if (!clean) return null;
  const turnIndex = turns.findIndex((t) => t.id === clean);
  const group = groups.find((g) => g.id === clean || g.turns.some((t) => t.id === clean));
  if (turnIndex < 0 && !group) return null;
  const resolvedIndex = turnIndex >= 0
    ? turnIndex
    : Math.max(0, turns.findIndex((t) => t.id === group!.turns[0]?.id));
  return {
    turnIndex: resolvedIndex,
    renderId: group?.id ?? clean,
  };
}
