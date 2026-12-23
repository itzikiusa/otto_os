// What the inbox rows need beyond a runtime thread's row (threadInbox.ts):
// the kinds of its pending requests (Approval vs Question) and when its
// running turn started ("4 min"). Kept from the live runtime events;
// a thread waiting or working before this tab saw its events is read once
// from its event replay (newest turn only, compact). This window only.
// The same events say what a waiting thread asks for and what a working one
// does right now.
import { api } from '../../lib/api/client';
import type { RuntimeEvent, RuntimeReplay, RuntimeRequest, TurnItem } from '../../lib/api/types';
import { workingOn, type WaitingRequest } from '../../lib/sessionRow';
import { onLive } from '../../lib/live';
import { runtimeThreads } from './runtime/runtimeThreads.svelte';
import { mcpAsks } from './runtime/mcpAsksStore.svelte';

const MAX_READS = 3;

class InboxLive {
  /** session → pending request id → its kind. */
  kinds = $state<Record<string, Record<string, string>>>({});
  /** session → epoch ms its running turn started. */
  since = $state<Record<string, number>>({});
  /** session → request id → what it asks (the prompt arrives on its own item). */
  private asks = $state<Record<string, Record<string, Partial<WaitingRequest>>>>({});
  /** session → what its running turn does ("editing files"). */
  private doing = $state<Record<string, string>>({});
  // Newest live status for each requested row. A late replay cannot
  // restore a question already answered on another device.
  private read = new Map<string, number>();
  /** Reads waiting their turn: at most `MAX_READS` in flight, so a reload
   *  with many waiting threads does not fire one request per row at once. */
  private queue: string[] = [];
  private refresh = new Map<string, number>();
  private inflight = 0;
  private refs = 0;
  private stop: (() => void) | null = null;

  fold(ev: RuntimeEvent): void {
    const id = ev.session_id;
    if (ev.type === 'turn_item.updated') {
      if (ev.sequence > (this.read.get(id) ?? -1)) this.foldItem(id, ev.turn_item);
      return;
    }
    if (ev.type !== 'runtime_request.updated' && ev.type !== 'provider_turn.updated'
      && ev.type !== 'turn.terminal' && ev.type !== 'session.closed' && ev.type !== 'session.deleted') return;
    if (ev.sequence <= (this.read.get(id) ?? -1)) return;
    this.read.set(id, ev.sequence);
    if (ev.type === 'runtime_request.updated') {
      const r = ev.runtime_request;
      const { [r.id]: _drop, ...rest } = this.kinds[id] ?? {};
      this.kinds[id] = r.status === 'pending' ? { ...rest, [r.id]: r.kind } : rest;
      this.foldAsk(id, r);
    } else if (ev.type === 'provider_turn.updated') {
      const t = ev.provider_turn;
      const at = t.started_at ? Date.parse(t.started_at) : NaN;
      if ((t.status === 'running' || t.status === 'pending') && Number.isFinite(at)) this.since[id] = at;
      else if (t.completed_at) {
        delete this.since[id];
        delete this.doing[id];
      }
    } else {
      delete this.since[id];
      delete this.kinds[id];
      delete this.asks[id];
      delete this.doing[id];
    }
  }

  private foldAsk(id: string, r: RuntimeRequest): void {
    const { [r.id]: known, ...rest } = this.asks[id] ?? {};
    if (r.status === 'pending') this.asks[id] = { ...rest, [r.id]: { ...known, kind: r.kind, question: r.questions?.[0]?.prompt ?? r.question_title ?? null } };
    else if (known) this.asks[id] = rest;
  }

  /** Runs for every streamed piece: writes only when the words change. */
  private foldItem(id: string, item: TurnItem): void {
    if (item.type === 'approval_request') {
      if ((item.status !== 'waiting' && item.status !== 'pending') || !item.prompt || this.asks[id]?.[item.request_id]?.prompt === item.prompt) return;
      this.asks[id] = { ...this.asks[id], [item.request_id]: { ...this.asks[id]?.[item.request_id], prompt: item.prompt } };
      return;
    }
    if (item.parent_item_id) return;
    const words = item.status === 'running' || item.status === 'pending' ? workingOn(item) : null;
    if (words && this.doing[id] !== words) this.doing[id] = words;
  }

  /** When `id`'s running turn started (epoch ms): from its live events, else
   *  the row's derived `meta.last_turn_started_at` (a thread already working
   *  when the page loaded) — never a read. */
  workingSince(id: string, meta: Record<string, unknown> | null | undefined): number | null {
    const live = this.since[id];
    if (live) return live;
    const at = typeof meta?.last_turn_started_at === 'string' ? Date.parse(meta.last_turn_started_at) : NaN;
    return Number.isFinite(at) ? at : null;
  }

  /** The kinds of `id`'s pending requests (empty when unknown); a waiting
   *  MCP approval card (`mcpAsks`) counts as a permission request. */
  kindsOf(id: string): string[] {
    const kinds = Object.values(this.kinds[id] ?? {});
    return mcpAsks.waiting(id) ? [...kinds, 'permission'] : kinds;
  }

  /** `id`'s oldest pending request, for lib/sessionRow.ts `sessionWants`
   *  (null when unknown); an MCP approval card says which tool it would use. */
  requestOf(id: string): WaitingRequest | null {
    for (const [rid, kind] of Object.entries(this.kinds[id] ?? {})) return { ...this.asks[id]?.[rid], kind };
    if (!mcpAsks.waiting(id)) return null;
    const card = mcpAsks.pending(id)[0];
    if (card?.kind === 'human_ask') return { kind: 'question', question: card.title };
    return { kind: 'tool', prompt: card?.tool?.replace(/^otto\./, '').replace(/[_.]+/g, ' ') };
  }

  /** What `id`'s running turn does, as far as this tab saw its events. */
  doingOf(id: string): string | null {
    return this.doing[id] ?? null;
  }

  /** Read a waiting / working thread's newest turn once, when this tab has
   *  not seen its events (a reload). Called from a row, never in a derive. */
  ensure(id: string): void {
    if (this.read.has(id) || this.kinds[id] || this.since[id]) return;
    this.read.set(id, -1);
    this.queue.push(id);
    this.pump();
  }

  /** A list refresh is authoritative about whether a thread is still waiting.
   * Recheck changed waits only, even when both lists arrive on reconnect.
   * MCP requests are independent and remain in their own store. */
  private reconcile(id: string, seq: number | null | undefined, status?: string): void {
    if (!status || seq == null || seq <= (this.read.get(id) ?? -1)) return;
    if (status !== 'awaiting_permission') {
      if (!this.read.has(id)) return;
      delete this.kinds[id];
      delete this.asks[id];
      if (status !== 'working' && status !== 'starting') {
        delete this.since[id];
        delete this.doing[id];
      }
      this.read.set(id, seq);
      return;
    }
    // First reads belong to visible inbox rows (ensure). Starting one for
    // every child here would duplicate its open conversation's projection.
    if (!this.read.has(id) || seq <= (this.refresh.get(id) ?? -1)) return;
    this.refresh.set(id, seq);
    if (!this.queue.includes(id)) this.queue.push(id);
    this.pump();
  }

  private pump(): void {
    while (this.inflight < MAX_READS && this.queue.length) {
      const id = this.queue.shift()!;
      this.inflight++;
      void this.readOne(id).finally(() => {
        this.inflight--;
        this.pump();
      });
    }
  }

  private readOne(id: string): Promise<void> {
    const visit = this.read;
    return api
      .get<RuntimeReplay>(`/runtime-sessions/${encodeURIComponent(id)}/events?after_sequence=0&tail_turns=1&compact=1`)
      .then((r) => {
        if (visit !== this.read) return;
        const seq = r.kind === 'events' ? r.last_sequence : r.snapshot_sequence;
        const expected = this.refresh.get(id) ?? -1;
        if (seq < expected) this.refresh.delete(id); // the next list can retry a stale snapshot
        if (seq < Math.max(visit.get(id) ?? -1, expected)) return;
        delete this.kinds[id];
        delete this.since[id];
        delete this.asks[id];
        delete this.doing[id];
        if (r.kind === 'events') {
          visit.set(id, -1);
          for (const ev of r.events) this.fold(ev);
        } else {
          for (const q of r.snapshot.runtime_requests ?? []) if (q.status === 'pending') {
            this.kinds[id] = { ...this.kinds[id], [q.id]: q.kind };
            this.foldAsk(id, q);
          }
          for (const item of r.snapshot.turn_items ?? []) this.foldItem(id, item);
          const running = (r.snapshot.turns ?? []).find((t) => t.status === 'running' || t.status === 'pending');
          if (running?.started_at) this.since[id] = Date.parse(running.started_at);
        }
        visit.set(id, seq);
      })
      .catch(() => {
        if (visit === this.read) this.refresh.delete(id); // retry on the next list response
      });
  }

  /** Listen while the sidebar is mounted; returns the unsubscribe. */
  mount(): () => void {
    const releaseMcp = mcpAsks.hold();
    if (this.refs++ === 0) {
      const offLive = onLive(['agent_runtime_event'], (e) => this.fold(e.event as RuntimeEvent));
      const offRows = runtimeThreads.onSequence((id, seq, status) => this.reconcile(id, seq, status));
      this.stop = () => { offLive(); offRows(); };
    }
    return () => {
      releaseMcp();
      if (--this.refs === 0) {
        this.stop?.();
        this.stop = null;
        this.queue = [];
        this.read = new Map();
        this.refresh.clear();
        this.kinds = {};
        this.since = {};
        this.asks = {};
        this.doing = {};
      }
    };
  }
}

export const inboxLive = new InboxLive();
