// ---------------------------------------------------------------------------
// Why / when a session went dormant (review A4)
// ---------------------------------------------------------------------------

/** `meta.suspended` as the daemon stamps it (manager.rs `stamp_suspended`). */
export interface SuspendedMeta {
  reason?: string;
  at?: string;
  /** The cause, for `reason: "respawn_failed"` (manager.rs `respawn_failed`). */
  error?: string;
}

/** `meta.suspended.reason` when an explicit restart killed the old process and
 *  could not start the new one: the note leads with the cause instead of
 *  blaming a memory-saving suspend. */
export const SUSPEND_REASON_RESPAWN_FAILED = 'respawn_failed';

const SUSPEND_REASONS: Record<string, string> = {
  idle: 'idle too long',
  cap: 'live-session limit',
  restart: 'Otto restarted',
  released: 'released to free memory',
};

/** Formats a past instant (epoch ms) as a relative label. In the UI pass
 *  `rel` from `lib/stores/now.svelte` — the one relative-time formatter
 *  (content.md §7) — so the note reads like every other "3h ago". */
export type AgoFormatter = (atMs: number) => string;

/** Fallback for callers without the shared clock (node tests; unit/status.test.ts
 *  pins this wording). The UI passes `rel` instead. */
function agoLabel(atMs: number, nowMs: number): string {
  const s = Math.max(0, Math.floor((nowMs - atMs) / 1000));
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86_400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86_400)}d ago`;
}

/**
 * "Suspended 3h ago · idle too long" from `meta.suspended`, or null when the
 * session carries no (readable) stamp. Callers show it only while the session
 * is actually dormant — a resume clears the stamp, but a stale meta copy must
 * never relabel a live session. `ago` formats the stamp (pass `rel`).
 */
export function suspendedNote(
  meta: Record<string, unknown> | null | undefined,
  nowMs: number,
  ago?: AgoFormatter,
): string | null {
  const raw = meta?.suspended;
  if (!raw || typeof raw !== 'object') return null;
  const s = raw as SuspendedMeta;
  const at = typeof s.at === 'string' ? Date.parse(s.at) : NaN;
  const agoText = Number.isNaN(at) ? '' : ago ? ago(at) : agoLabel(at, nowMs);
  if (s.reason === SUSPEND_REASON_RESPAWN_FAILED) {
    const cause = typeof s.error === 'string' ? s.error.trim() : '';
    return `Couldn’t restart${cause ? `: ${cause}` : ''}${agoText ? ` · ${agoText}` : ''}`;
  }
  const why = typeof s.reason === 'string' ? (SUSPEND_REASONS[s.reason] ?? null) : null;
  if (Number.isNaN(at) && !why) return null;
  const when = agoText ? ` ${agoText}` : '';
  return `Suspended${when}${why ? ` · ${why}` : ''}`;
}
