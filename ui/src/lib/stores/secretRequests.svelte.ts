// Private secret requests (`otto.request_secret`, T3 Code #15907): a thread's
// agent asks its owner for a token or password. The card lives here by thread
// id; the value is typed into the card and posted straight to the daemon — it
// is never kept in a store, a draft or the timeline.
import { api } from '../api/client';
import type { Id, OttoEvent } from '../api/types';
import type { PrivateSecretRequest } from '../api/types/secret-leases';

export type SecretRequest = PrivateSecretRequest;

class SecretRequests {
  /** Pending requests by thread (one at a time per thread: the newest). */
  bySession: Record<Id, SecretRequest> = $state({});
  #loaded = false;
  /** Request ids already answered/declined/resolved so an in-flight `load()` cannot resurrect them. */
  #settled = new Set<Id>();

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
      const r = await api.bg.get<{ items: SecretRequest[] }>('/secret-requests');
      for (const it of r.items) {
        if (this.#settled.has(it.request_id) || this.bySession[it.session_id]) continue;
        this.bySession[it.session_id] = it;
      }
    } catch {
      this.#loaded = false;
    }
  }

  // The event prompt may include free-form agent text. Only rely on delivery
  // from the matching host card, never on markers embedded in that prompt.
  async #refreshDelivery(session: Id, id: Id): Promise<void> {
    try {
      const r = await api.bg.get<{ items: SecretRequest[] }>('/secret-requests');
      const card = r.items.find((item) => item.session_id === session && item.request_id === id);
      if (card && this.bySession[session]?.request_id === id && !this.#settled.has(id)) {
        this.bySession[session] = card;
      }
    } catch {
      // Leave the conservative warning in place when the read fails.
    }
  }

  applyEvent(ev: Extract<OttoEvent, { type: 'secret_request_updated' }>): void {
    if (ev.pending) {
      this.#settled.delete(ev.request_id);
      this.bySession[ev.session_id] = { request_id: ev.request_id, session_id: ev.session_id, prompt: ev.prompt ?? '', name: ev.name };
      void this.#refreshDelivery(ev.session_id, ev.request_id);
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
