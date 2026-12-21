// Provider-session status (wire) → runtime row status, tolerant of skew.
import type { ProviderSessionStatus, RuntimeSessionStatus } from '../../../lib/api/types';

const SESSION_STATUS: Record<ProviderSessionStatus, RuntimeSessionStatus> = {
  starting: 'starting', ready: 'idle', running: 'working', waiting: 'awaiting_permission', stopped: 'dormant', error: 'dormant',
};
/** Row status for a provider-session status off the wire. A status this tab
 *  does not know (a newer daemon / driver) keeps the last known row status
 *  rather than writing `undefined` (which made live work look idle, SK-03);
 *  with nothing known it falls back to `starting` — neutral, not "idle". */
export function sessionStatusOf(wire: string, prior?: RuntimeSessionStatus): RuntimeSessionStatus {
  return Object.hasOwn(SESSION_STATUS, wire) ? SESSION_STATUS[wire as ProviderSessionStatus] : prior ?? 'starting';
}
