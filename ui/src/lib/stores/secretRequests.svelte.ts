// Private secret requests (`otto.request_secret`, T3 Code #15907): a thread's
// agent asks its owner for a token or password. The card lives here by thread
// id; the value is typed into the card and posted straight to the daemon — it
// is never kept in a store, a draft or the timeline.
import { api } from '../api/client';
import type { Id, OttoEvent } from '../api/types';
import { appLive } from '../live';

export interface SecretRequest {
  request_id: Id;
  session_id: Id;
  prompt: string;
  name?: string | null;
}

class SecretRequests {
  /** Pending requests by thread (one at a time per thread: the newest). */
  bySession: Record<Id, SecretRequest> = $state({});
  #loaded = false;
  /** Request ids already answered/declined/resolved so an in-flight `load()` cannot resurrect them. */
  #settled = new Set<Id>();
  /** Threads an event spoke about since the newest read began. */
  #changed = new Set<Id>();

  #markSettled(requestId: Id): void {
    this.#settled.add(requestId);
    if (this.#settled.size > 500) {
      const oldest = this.#settled.values().next().value;
      if (oldest !== undefined) this.#settled.delete(oldest);
    }
  }

  /** Pending requests survive a reload: read them once. */
  async load(): Promise<void> {
    if (this.#loaded) return;
    this.#loaded = true;
    try {
      await this.#read();
    } catch {
      this.#loaded = false;
    }
  }

  /** Events were missed: a card that is no longer asked for goes, a new one
   *  shows. A failed read keeps the cards (what is typed in one stays too). */
  async refresh(): Promise<void> {
    if (this.#loaded) await this.#read().catch(() => {});
  }

  async #read(): Promise<void> {
    const changed = (this.#changed = new Set());
    const { items } = await api.bg.get<{ items: SecretRequest[] }>('/secret-requests');
    if (changed !== this.#changed) return; // a later read answers
    const asked = new Map<Id, SecretRequest>();
    for (const it of items) if (!this.#settled.has(it.request_id) && !asked.has(it.session_id)) asked.set(it.session_id, it);
    for (const id of Object.keys(this.bySession)) if (!asked.has(id) && !changed.has(id)) delete this.bySession[id];
    for (const [id, it] of asked) {
      if (!changed.has(id) && this.bySession[id]?.request_id !== it.request_id) this.bySession[id] = it;
    }
  }

  applyEvent(ev: Extract<OttoEvent, { type: 'secret_request_updated' }>): void {
    this.#changed.add(ev.session_id);
    if (ev.pending) {
      this.#settled.delete(ev.request_id);
      this.bySession[ev.session_id] = { request_id: ev.request_id, session_id: ev.session_id, prompt: ev.prompt ?? '', name: ev.name };
    } else {
      this.#markSettled(ev.request_id);
      if (this.bySession[ev.session_id]?.request_id === ev.request_id) {
        delete this.bySession[ev.session_id];
      }
    }
  }

  /** Answer with `value`, or decline (`null`). */
  async answer(req: SecretRequest, value: string | null): Promise<void> {
    await api.post(`/secret-requests/${encodeURIComponent(req.request_id)}`, value === null ? { decline: true } : { value });
    this.#markSettled(req.request_id);
    if (this.bySession[req.session_id]?.request_id === req.request_id) delete this.bySession[req.session_id];
  }
}

export const secretRequests = new SecretRequests();

if (typeof window !== 'undefined') appLive.onResync(() => void secretRequests.refresh());
