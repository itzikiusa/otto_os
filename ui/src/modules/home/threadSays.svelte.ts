// Fills in what a thread's row on Home cannot say by itself: what a waiting
// thread asks for and since when, and what an agent was asked to do. Loaded only when such a
// row is on the page (HomeToday.svelte). One small read per waiting thread (its
// newest turn, compact) and one per agent that handed work over; read again
// when the thread's request changes or it starts waiting anew.
import { untrack } from 'svelte';
import { api } from '../../lib/api/client';
import type { Id, PersonalAgentDelegation, RuntimeEvent, RuntimeReplay } from '../../lib/api/types';
import { onLive } from '../../lib/live';
import { mapLimit } from '../../lib/poll';
import { auth } from '../../lib/stores/auth.svelte';
import { noteRuntimeAsked } from '../../lib/stores/runtimeAttention.svelte';
import { askText, oldestPending } from './threadAsk';
import { today } from './today.svelte';

const MAX_READS = 2;
const enc = encodeURIComponent;

async function readAsk(id: Id): Promise<{ text: string; at?: string }> {
  const r = await api.bg.get<RuntimeReplay>(`/runtime-sessions/${enc(id)}/events?after_sequence=0&tail_turns=1&compact=1`);
  const said = (requests: Parameters<typeof askText>[0], items: Parameters<typeof askText>[1]) =>
    ({ text: askText(requests, items), at: oldestPending(requests)?.created_at });
  if (r.kind === 'snapshot') return said(r.snapshot.runtime_requests ?? [], r.snapshot.turn_items ?? []);
  const requests = r.events.flatMap((ev) => (ev.type === 'runtime_request.updated' ? [ev.runtime_request] : []));
  const items = r.events.flatMap((ev) => (ev.type === 'turn_item.updated' ? [ev.turn_item] : []));
  // The last one wins: an entity is sent whole on every change.
  const newest = <T extends { id: string }>(rows: T[]): T[] => [...new Map(rows.map((x) => [x.id, x])).values()];
  return said(newest(requests), newest(items));
}

/** Watch Home's thread rows; returns the stop. */
export function watchThreadSays(): () => void {
  let live = true;
  /** Asked already, until it stops waiting or its request changes. */
  const asked = new Set<Id>();
  const leads = new Set<Id>();

  function ask(ids: readonly Id[]): void {
    const fresh = ids.filter((id) => !asked.has(id));
    for (const id of fresh) asked.add(id);
    void mapLimit(fresh, MAX_READS, async (id) => {
      try {
        const { text, at } = await readAsk(id);
        if (!live || !asked.has(id)) return;
        today.asks = { ...today.asks, [id]: text };
        if (at) noteRuntimeAsked(id, at); // the row counts from when it asked
      } catch {
        // The row keeps its plain words; the next request change asks again.
      }
    });
  }

  const stopEffect = $effect.root(() => {
    $effect(() => {
      const ids = today.unsaid.asking;
      untrack(() => {
        for (const id of asked) if (!ids.includes(id)) asked.delete(id);
        ask(ids);
      });
    });
    $effect(() => {
      if (!auth.can('scheduled_tasks', 'view')) return;
      const fresh = today.unsaid.leads.filter((id) => !leads.has(id));
      for (const id of fresh) leads.add(id);
      untrack(() => void mapLimit(fresh, MAX_READS, readTasks));
    });
  });

  async function readTasks(lead: Id): Promise<void> {
    try {
      const rows = await api.bg.get<PersonalAgentDelegation[]>(`/personal-agents/${enc(lead)}/delegations`);
      if (live) today.tasks = { ...today.tasks, ...Object.fromEntries(rows.map((d) => [d.id, d.task.trim().split('\n')[0]])) };
    } catch {
      leads.delete(lead); // the row says who handed it over
    }
  }

  const stopLive = onLive(['agent_runtime_event', 'personal_agent_changed'], (e) => {
    if (e.type === 'personal_agent_changed') {
      if (e.what !== 'delegations') return;
      for (const id of leads) void readTasks(id);
      return;
    }
    const ev = e.event as RuntimeEvent;
    // What it asks for arrives on an item of its own, beside the request.
    const changed = ev.type === 'runtime_request.updated' || (ev.type === 'turn_item.updated' && ev.turn_item.type === 'approval_request');
    if (!changed || !asked.has(ev.session_id)) return;
    asked.delete(ev.session_id);
    if (today.unsaid.asking.includes(ev.session_id)) ask([ev.session_id]);
  });

  return () => {
    live = false;
    stopEffect();
    stopLive();
  };
}
