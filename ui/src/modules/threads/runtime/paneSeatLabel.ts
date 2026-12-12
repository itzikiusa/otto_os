import { formatEffortShort, formatModelLabel } from '../../../lib/providerModels';
import { harnessLabel } from '../../../lib/providers';
import { auth } from '../../../lib/stores/auth.svelte';
import { councilMembers, councilOf } from './council';
import { seatLabel as runningSeatLabel, type SeatNamer } from './paneStrip';
import { runtimeThreads } from './runtimeThreads.svelte';

/** How a running seat's model and effort read (paneStrip.ts `seatLabel`). */
export const seatNamer: SeatNamer = (provider, model, effort) => ({
  model: model ? formatModelLabel(provider, model, auth.meta) : harnessLabel(provider),
  effort: effort ? formatEffortShort(effort) : null,
});

/** "Seat 2 · Opus · High" for a council thread, null for any other. */
export function paneSeatLabel(id: string): string | null {
  const s = runtimeThreads.get(id);
  const meta = councilOf(s);
  if (!s || !meta) return null;
  // Only legacy, unnumbered seats need a scan to reconstruct their order.
  const seats = meta.seat > 0 || meta.role === 'synthesis' ? [] : councilMembers(Object.values(runtimeThreads.byId), id)?.seats ?? [];
  return runningSeatLabel(s, seats, seatNamer);
}
