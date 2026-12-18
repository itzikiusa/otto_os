import { getCollator } from '../../lib/intlCache.ts';
import { api } from '../../lib/api/client';
import type { RuntimeSession, RuntimeEvent } from '../../lib/api/types';
import { onLive } from '../../lib/live';
import { auth } from '../../lib/stores/auth.svelte';
import { sessionProviderSlug } from '../../lib/providerRegistry';
import { midTurnDelivery, readThreadPrefs } from '../../lib/threadDelivery';

const DELIVERY_COLLATOR = getCollator();

/** Settings can open before the Threads page mounts. Subscribe while this
 * page is open and let sequenced capability updates outrank the list read. */
export function accountDelivery(provider: () => string, account: () => string, baseline: () => boolean) {
  let sessions = $state.raw<RuntimeSession[]>([]);
  const preference = readThreadPrefs().midTurn === 'queue' ? 'queue' : 'steer';
  $effect(() => {
    const owner = auth.me?.id;
    if (!owner) return;
    const request = new AbortController();
    const changed = new Map<string, RuntimeEvent>();
    const merge = (row: RuntimeSession) => {
      const ev = changed.get(row.id);
      if (!ev || ev.sequence <= row.last_sequence) return row;
      if (ev.type === 'session.closed') return { ...row, last_sequence: ev.sequence, status: 'closed' as const };
      if (ev.type !== 'provider_session.updated') return row;
      const ps = ev.provider_session;
      const next = ps.provider_slug || ps.provider;
      // Provider switches drop any previous named login, just as they do
      // in the thread list. Never present its capabilities under that login.
      const switched = !!next && (next !== sessionProviderSlug(row) || (!!ps.provider && ps.provider !== row.provider));
      const offline = (switched && !ps.capabilities) || ps.status === 'stopped' || ps.status === 'error' || ps.status === 'starting';
      return {
        ...row, last_sequence: ev.sequence, last_active_at: ev.ts,
        ...(switched ? { provider: ps.provider ?? row.provider, meta: { provider_slug: next } } : {}),
        status: offline ? 'dormant' as const : 'idle' as const,
        capabilities: ps.capabilities ?? row.capabilities,
        title: ps.title ?? row.title,
      };
    };
    const off = onLive(['agent_runtime_event'], e => {
      const ev = e.event as RuntimeEvent;
      if (ev.type !== 'provider_session.updated' && ev.type !== 'session.closed') return;
      if ((changed.get(ev.session_id)?.sequence ?? -1) >= ev.sequence) return;
      changed.set(ev.session_id, ev);
      const row = sessions.find(s => s.id === ev.session_id);
      if (row && row.last_sequence < ev.sequence) sessions = [merge(row), ...sessions.filter(s => s !== row)];
    });
    void api.get<RuntimeSession[]>('/runtime-sessions', request.signal).then(list => {
      if (!request.signal.aborted) sessions = list.filter(s => s.created_by === owner).map(merge)
        .sort((a, b) => DELIVERY_COLLATOR.compare(b.last_active_at, a.last_active_at));
    }).catch(() => {});
    return () => { request.abort(); off(); sessions = []; };
  });
  const connected = $derived(sessions.find(s => sessionProviderSlug(s) === provider() && (s.meta?.account_id ?? '') === account()
    && ['working', 'awaiting_permission', 'idle'].includes(s.status) && s.capabilities));
  return {
    get connected() { return connected; },
    get action() { return midTurnDelivery(preference, false, connected?.capabilities?.steer ?? baseline()).delivery; },
  };
}
