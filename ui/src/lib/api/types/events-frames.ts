// Contract mirror: the control frames of `/ws/events`, beside its events
// (./events). Mirrors docs/contracts/ws.md — change them together.

/** Per-connection `/ws/events` frame (ws.md "Lag resync frame"): the daemon
 *  dropped `skipped` events for this socket — refetch event-fed state. Never an
 *  `OttoEvent` variant. */
export interface EventsResyncFrame {
  type: 'resync';
  skipped: number;
}

/** Client → `/ws/events` (any socket, ws.md "Topic subscription"): deliver
 *  only these event types (an empty list clears the filter). ≤ 64 topics of
 *  ≤ 64 chars; `resync` frames are always delivered. */
export interface EventsSubscribeFrame {
  type: 'subscribe';
  topics: string[];
}

/** Server → that socket: the active filter (`null` = everything) and the
 *  daemon's boot id (a different id than before = the daemon restarted). */
export interface EventsSubscribeAckFrame {
  type: 'subscribe_ack';
  topics: string[] | null;
  boot_id: string;
}
