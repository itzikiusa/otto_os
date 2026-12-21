import type { ScheduledTask } from '../../lib/api/types';

/** Where a task's report goes, in words. */
export function destLabel(t: Pick<ScheduledTask, 'destination'>): string {
  const d = t.destination ?? {};
  if (Array.isArray(d.also) && d.also.length) return `Sends to ${d.also.length + 1} destinations`;
  switch (d.type as string) {
    case 'slack':
      return 'Sends to Slack';
    case 'telegram':
      return 'Sends to Telegram';
    case 'email':
      return d.to ? `Emails ${d.to as string}` : 'Sends by email';
    case 'webhook':
      return 'Posts to a webhook';
    default:
      return 'Report kept in Otto';
  }
}

/** The label's tooltip: the exact URL / chat id when there is one. */
export function destTitle(t: Pick<ScheduledTask, 'destination'>): string {
  const d = t.destination ?? {};
  if (d.type === 'webhook' && d.url) return String(d.url);
  if ((d.type === 'slack' || d.type === 'telegram') && d.chat_id) return `Chat / channel ${String(d.chat_id)}`;
  return destLabel(t);
}
