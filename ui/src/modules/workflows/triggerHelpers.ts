import { cadenceLabel } from '../../lib/cadence.ts';
import type { IconName } from '../../lib/components/Icon.svelte';
import type { TriggerKind, WorkflowTrigger } from '../../lib/api/types';
import { EVENT_KINDS, type TriggerFieldErrors } from './triggerForm.ts';

export const CRON_PRESETS = [
  { label: 'Every 15m', expr: '*/15 * * * *' },
  { label: 'Hourly', expr: '0 * * * *' },
  { label: 'Daily 9am', expr: '0 9 * * *' },
  { label: 'Weekdays 9am', expr: '0 9 * * 1-5' },
] as const;

export const TRIGGER_KIND_LABEL: Record<string, string> = {
  schedule: 'Schedule',
  webhook: 'Webhook',
  event: 'Event',
  chat: 'Chat binding',
};

export function triggerKindIcon(kind: TriggerKind): IconName {
  if (kind === 'schedule') return 'clock';
  if (kind === 'webhook') return 'zap';
  if (kind === 'chat') return 'comment';
  return 'bell';
}

export function chatSnippetFor(workflowName: string): string {
  return (
    `@<your-bot>\n` +
    `Action: Workflow\n` +
    `Name: ${workflowName || '<workflow name>'}\n` +
    `Msg: what you want done — instructions for the agents\n` +
    `Jira ticket:\n` +
    `Working Directory: /abs/path/to/repo\n` +
    `Branch: <base branch>, create wt from it\n` +
    `Relevant Info: ~/other/repo\n` +
    `Goals:\n` +
    `  - goal 1\n` +
    `  - under 20 minutes`
  );
}

export function webhookUrlFor(originBase: string, workflowId: string, t: WorkflowTrigger): string | null {
  const tok = t.spec?.token;
  if (typeof tok !== 'string' || !tok) return null;
  return `${originBase}/api/v1/workflows/${encodeURIComponent(workflowId)}/webhook/${encodeURIComponent(tok)}`;
}

/** The daemon listens on loopback by default: a webhook URL on it works from
 *  this Mac only, so GitHub/Jira can't call it. */
export function isLoopbackBase(originBase: string): boolean {
  return /^https?:\/\/(?:localhost|127\.|\[::1\])/i.test(originBase);
}

export function describeTriggerSpec(t: WorkflowTrigger): string {
  const s = t.spec as Record<string, unknown>;
  if (t.kind === 'schedule') {
    const c = s.cadence as string | undefined;
    if (c && ['interval', 'daily', 'weekly', 'cron', 'once'].includes(c)) {
      return cadenceLabel(s, typeof s.timezone === 'string' ? s.timezone : 'UTC', { cronWords: true });
    }
    return 'Custom schedule';
  }
  if (t.kind === 'webhook') {
    const tok = s.token as string | undefined;
    return tok ? `token: ${tok.slice(0, 8)}…` : 'token pending';
  }
  if (t.kind === 'event') {
    const label = EVENT_KINDS.find(([kind]) => kind === s.event_kind)?.[1] ?? 'Unknown event';
    const status = (s.filter_json as Record<string, unknown> | null)?.status;
    const filtered = typeof status === 'string' ? ` · ${status}` : '';
    return label + filtered + (s.queue_if_busy === true ? ' · Inbox on' : '');
  }
  if (t.kind === 'chat') {
    const ch = (s.channel as string | undefined) ?? '?';
    const chat = (s.chat as string | undefined) ?? '?';
    const thread = s.thread ? ` · thread ${s.thread}` : '';
    const mention = s.mention_only ? ' · @mention only' : '';
    return `${ch}: ${chat}${thread}${mention}`;
  }
  return '';
}

export function mapTriggerServerError(msg: string): TriggerFieldErrors {
  const lower = msg.toLowerCase();
  if (lower.includes('run_at')) return { runAt: msg };
  if (lower.includes('timezone') || lower.includes('zone')) return { timezone: msg };
  if (lower.includes('cron') || lower.includes('expr')) return { cron: msg };
  if (lower.includes('filter')) return { filter: msg };
  if (lower.includes('interval') || lower.includes('every_min')) return { everyMin: msg };
  if (lower.includes('time') || lower.includes('hh:mm')) return { atTime: msg };
  return {};
}
