/** Each result is for one submitted batch, keyed by workspace + session.
 * Retry only updates attempted rows. A lost response is ambiguous. */
export type BroadcastState = 'Sending' | 'Delivered' | 'Missed' | 'Unconfirmed';
export type BroadcastReceipts = { workspace: string; states: Map<string, BroadcastState> };
export interface BroadcastUpdate {
  workspace: string;
  targets: string[];
  retry: boolean;
  delivered?: string[] | null;
}

export function updateBroadcast(previous: BroadcastReceipts | null, update: BroadcastUpdate): BroadcastReceipts {
  const states = new Map(update.retry && previous?.workspace === update.workspace ? previous.states : []);
  const acknowledged = new Set(update.delivered ?? []);
  for (const id of update.targets) {
    const value = update.delivered === undefined ? 'Sending'
      : update.delivered === null ? 'Unconfirmed'
      : acknowledged.has(id) ? 'Delivered' : 'Missed';
    states.set(id, value);
  }
  return { workspace: update.workspace, states };
}
