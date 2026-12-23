// The listener-health badge of a Slack / Telegram card (Settings ▸ Slack,
// Telegram & webhooks), from `GET …/integrations/status`.
import type { Channel, Integration, ListenerStatus } from '../../lib/api/types';
import type { Tone } from '../../lib/status';

export interface ChannelHealth {
  tone: Tone;
  label: string;
  /** Why — shown under the card for anything that needs attention. */
  detail?: string;
  since?: string;
  lastEvent?: string;
}

/** The listener-health badge for an ENABLED Slack/Telegram card (webhooks
 *  have no listener; a disabled card shows nothing). */
export function channelHealth(
  intg: Integration | null, channel: Channel, statuses: ListenerStatus[], statusError: string, statusLoaded: boolean,
): ChannelHealth | null {
  if (!intg?.enabled || !intg.has_bot_token || channel === 'webhook') return null;
  const st = statuses.find((x) => x.channel === channel);
  if (!st) {
    return statusError && !statusLoaded
      ? { tone: 'warning', label: 'Status unavailable', detail: statusError }
      : { tone: 'neutral', label: 'Starting…' };
  }
  const base = { since: st.since, lastEvent: st.last_event_at };
  if (statusError) return { ...base, tone: 'warning', label: 'Status stale', detail: statusError };
  switch (st.state) {
    case 'connected': return { ...base, tone: 'success', label: 'Connected' };
    case 'busy': return { ...base, tone: 'warning', label: 'Busy, retrying messages', detail: st.detail };
    case 'connecting':
      return { ...base, tone: 'info', label: 'Connecting…' };
    case 'reconnecting':
      return { ...base, tone: 'warning', label: 'Reconnecting', detail: st.detail ?? st.last_error };
    case 'failing':
      return { ...base, tone: 'danger', label: 'Not connected', detail: st.detail ?? st.last_error };
    case 'waiting_for_token':
      return { ...base, tone: 'warning', label: 'Waiting for token', detail: st.detail };
    case 'conflict':
      return { ...base, tone: 'danger', label: 'Token in use', detail: st.detail };
  }
}
