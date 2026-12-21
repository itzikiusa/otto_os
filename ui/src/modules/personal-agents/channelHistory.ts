import type { Session } from '../../lib/api/types';

export type History = { rows: Session[]; limited: boolean };

export function history(rows: Session[], workspace: string, limited: boolean): History {
  return { limited, rows: rows.filter(s => s.workspace_id === workspace && s.kind === 'agent'
    && s.meta?.source === 'channel' && ['slack', 'telegram'].includes(String(s.meta.channel))
    && typeof s.meta.chat === 'string' && s.meta.chat.length > 0
    && (s.meta.thread == null || typeof s.meta.thread === 'string'))
    .sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at)) };
}

export function address(s: Session): string {
  return [s.meta.channel === 'slack' ? 'Slack' : 'Telegram', s.meta.chat,
    s.meta.thread ? 'Thread ' + s.meta.thread : 'Main chat'].join(' · ');
}

function sameAddress(a: Session, b: Session): boolean {
  return a.workspace_id === b.workspace_id && a.meta.channel === b.meta.channel
    && a.meta.chat === b.meta.chat && (a.meta.thread ?? null) === (b.meta.thread ?? null);
}

/** Never revive a detached thread, a stale preview, or one with a newer binding. */
export function restorable(s: Session, {rows, limited}: History): boolean {
  if (limited || !s.archived || !s.provider_session_id || s.meta.channel_detached) return false;
  const found = rows.find(r => r.id === s.id);
  if (!found?.archived || found.meta.channel_detached || !sameAddress(found, s)
    || found.provider !== s.provider || found.provider_session_id !== s.provider_session_id
    || found.last_active_at !== s.last_active_at) return false;
  return !rows.some(r => r.id !== s.id && sameAddress(r, s)
    && (Date.parse(r.created_at) >= Date.parse(s.created_at)
      || (!r.archived && !r.meta.channel_detached && r.status !== 'exited')));
}
