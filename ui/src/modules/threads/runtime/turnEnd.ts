// What a view says when a turn it saw running ends (RuntimeTurnStatus.svelte).
// Pure (unit/childAgentsWorking.test.ts).

/** `watching`: the turn seen running and not announced yet. A completed turn
 *  whose agents still work is no end: it is announced with the last of them. */
export function turnEnd(
  watching: string | null,
  turn: { id: string; status: string },
  agents: number,
): { watching: string | null; end: string | null } {
  if (turn.status === 'running' || turn.status === 'pending') return { watching: turn.id, end: null };
  if (watching !== turn.id || (turn.status === 'completed' && agents > 0)) return { watching, end: null };
  return { watching: null, end: turn.status };
}
