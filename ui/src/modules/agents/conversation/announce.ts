// What the chat tells a screen reader when the session's status changes: only
// the moments that matter (working, finished, needs you), not every streamed
// frame or tool row. A turn that ends while its agents work on is no finish:
// the session is still working. Pure (unit/childAgentsWorking.test.ts).

/** The words for `was` → `now` working, or null when nothing changed. An agent
 *  Otto reads from its screen (`Session.status_source`) only went quiet. */
export function workEdge(was: boolean, now: boolean, agent: string, s: { waiting: boolean; source?: 'turns' | 'screen' }): string | null {
  if (was === now) return null;
  if (now) return `${agent} is working`;
  if (s.waiting) return `${agent} is waiting for you`;
  return s.source === 'screen' ? `${agent} went quiet` : `${agent} finished responding`;
}
