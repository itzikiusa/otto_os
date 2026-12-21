import { ApiError } from '../../lib/api/client';

/** How a vault 409 should be handled. The daemon uses 409 both for a REAL
 *  optimistic-concurrency conflict ("note changed on disk") and for transient
 *  back-pressure ("indexing is busy" / "index is refreshing; retry"). Showing
 *  the conflict banner for the latter pushed users to "reload", discarding
 *  their draft over a condition that clears in a second. */
export function vaultConflictKind(e: unknown): 'disk' | 'busy' | null {
  if (!(e instanceof ApiError) || e.status !== 409) return null;
  if (/changed on disk/i.test(e.message)) return 'disk';
  if (/busy|refreshing|retry/i.test(e.message)) return 'busy';
  return null;
}
