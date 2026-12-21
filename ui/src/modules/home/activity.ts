import type { MachineStatus, Session } from '../../lib/api/types';

// Capacity is machine-wide. Only join holder IDs after checking the session's
// owner workspace. Ignore anonymous reservations and duplicate queue entries.
export function slotHolders(machine: MachineStatus | null) {
  const holds = new Set<string>();
  for (const wait of [machine?.admission, ...(machine?.queued ?? []).map(q => q.wait)]) {
    if (wait?.kind === 'live_ceiling') for (const h of wait.holders) if (h.session_id) holds.add(h.session_id);
  }
  return holds;
}

export function workerState(session: Session, workspace: string | null | undefined,
  status: Session['status'], holds: Set<string>) {
  if (session.workspace_id !== workspace || session.kind !== 'agent' || session.archived) return;
  return { held: holds.has(session.id), idle: status === 'idle', stopped: status === 'exited' || status === 'reconnectable' };
}

// A successful read with no output in the window belongs ahead of recent
// activity. A failed read tells us nothing about how long a worker has stalled.
export function activityTime(at: string | null | undefined, unavailable: boolean) {
  if (unavailable) return Infinity;
  const time = Date.parse(at ?? '');
  return Number.isFinite(time) ? time : -Infinity;
}
