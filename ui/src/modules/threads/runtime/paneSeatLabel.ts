import { formatEffortShort, formatModelLabel } from '../../../lib/providerModels';
import { harnessLabel } from '../../../lib/providers';
import { auth } from '../../../lib/stores/auth.svelte';
import { councilMembers } from './council';
import { seatLabel as runningSeatLabel, type SeatNamer } from './paneStrip';
import { runtimeThreads } from './runtimeThreads.svelte';

/** How a running seat's model and effort read (paneStrip.ts `seatLabel`). */
export const seatNamer: SeatNamer = (provider, model, effort) => ({
  model: model ? formatModelLabel(provider, model, auth.meta) : harnessLabel(provider),
  effort: effort ? formatEffortShort(effort) : null,
});

/** "Seat 2 · Opus · High" for a council thread, null for any other. */
export function paneSeatLabel(id: string): string | null {
  const c = councilMembers(Object.values(runtimeThreads.byId), id);
  const s = runtimeThreads.get(id);
  return c && s ? runningSeatLabel(s, c.seats, seatNamer) : null;
}
