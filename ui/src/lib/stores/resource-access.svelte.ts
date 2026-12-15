// UI affordances mirror current server decisions. Execution is always checked
// again by the backend; a cached button state is never an authorization token.
import { untrack } from 'svelte';
import { accessApi } from '../api/access';
import { ApiError, getToken } from '../api/client';
import { auth } from './auth.svelte';
import { createLimiter, mapLimit } from '../poll';
import { appLive, liveQuery, LIVE_SAFETY_MS } from '../live';
import type { Capability, EffectiveAccess, Feature, ResourceKind } from '../api/types';

/** A decision stays usable while it can still be corrected: 30 s when the
 *  event socket is down (the old 15 s re-check keeps it fresh), past the
 *  safety net while `resource_access_changed` events keep it honest. */
const OFFLINE_TTL_MS = 30_000;
function ttl(): number {
  return appLive.connected() ? LIVE_SAFETY_MS + 60_000 : OFFLINE_TTL_MS;
}

/** Every capability check of this document shares this gate (r3-04-04): a
 *  DB page with N connections or a k8s view with 300 namespaces used to fire
 *  one unbounded request per resource — each a distinct URL, so each also a
 *  CORS preflight — queued ahead of the user's first click. */
const checkGate = createLimiter(3);

/** Ids per coalesced top-level request — the server's batch bound. */
const TOP_BATCH = 1000;
type TopResult = { value: EffectiveAccess | null; committed: boolean };
type TopWaiter = {
  key: string;
  generation: number;
  resolve: (result: TopResult) => void;
  reject: (error: unknown) => void;
};
type TopSlot = { background: boolean; waiters: TopWaiter[] };

type Entry = {
  value: EffectiveAccess | null;
  expires: number;
  kind: ResourceKind;
  id: string;
  child?: string;
};
export type ResourceAccessChange =
  | { type: 'reset'; identity: boolean }
  | {
      type: 'decision';
      kind: ResourceKind;
      id: string;
      child?: string;
      before: EffectiveAccess | null;
      after: EffectiveAccess | null;
    };
class ResourceAccessStore {
  private listeners = new Set<(change: ResourceAccessChange) => void>();
  private token: string | null = typeof window === 'undefined' ? null : getToken();
  private tokenEpoch = 0;
  subscribe(listener: (change: ResourceAccessChange) => void) {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  private notify(change: ResourceAccessChange) {
    for (const listener of this.listeners) listener(change);
  }
  private identityKey() {
    const token = typeof window === 'undefined' ? null : getToken();
    if (token !== this.token) {
      this.token = token;
      this.tokenEpoch++;
    }
    return this.tokenEpoch;
  }

  private entries: Record<string, Entry> = $state.raw({});
  private loading = new Map<string, Promise<void>>();
  private generation = 0;
  private key(kind: ResourceKind, id: string, child?: string) {
    return JSON.stringify([auth.me?.id, this.identityKey(), kind, id, child ?? null]);
  }
  async load(kind: ResourceKind, id: string, child?: string, force = false, background = false): Promise<void> {
    const key = this.key(kind, id, child);
    const pending = this.loading.get(key);
    if (pending) return pending;
    if (!force && untrack(() => this.entries[key]?.expires) > Date.now()) return;
    if (!force && child !== undefined) {
      const top = untrack(() => this.entries[this.key(kind, id)]);
      if (top?.value?.mode === 'legacy' && top.expires > Date.now()) return;
    }
    const generation = this.generation;
    let task!: Promise<void>;
    task = (async () => {
      try {
        if (child === undefined) {
          const res = await this.top(kind, id, key, generation, background);
          if (res.committed) return;
          if (generation !== this.generation || key !== this.key(kind, id, child)) return;
          const before = this.entries[key]?.value ?? null;
          this.entries = {
            ...this.entries,
            [key]: { value: res.value, expires: Date.now() + (res.value ? ttl() : 3000), kind, id, child },
          };
          if (res.value || before) this.notify({ type: 'decision', kind, id, child, before, after: res.value });
          return;
        }
        const value = await checkGate(() => accessApi.capabilities(kind, id, child, background));
        if (generation !== this.generation || key !== this.key(kind, id, child)) return;
        const before = this.entries[key]?.value ?? null;
        this.entries = { ...this.entries, [key]: { value, expires: Date.now() + ttl(), kind, id, child } };
        this.notify({ type: 'decision', kind, id, child, before, after: value });
      } catch {
        if (generation === this.generation && key === this.key(kind, id, child)) {
          const before = this.entries[key]?.value ?? null;
          this.entries = { ...this.entries, [key]: { value: null, expires: Date.now() + 3000, kind, id, child } };
          if (before) this.notify({ type: 'decision', kind, id, child, before, after: null });
        }
      } finally {
        if (this.loading.get(key) === task) this.loading.delete(key);
      }
    })();
    this.loading.set(key, task);
    return task;
  }
  /** Top-level checks requested in the same task coalesce into ONE
   *  `capabilities/batch` request per kind: the DB page asks for every
   *  connection row and the safety net re-checks every cached one, which used
   *  to be ~100 GETs (each its own CORS preflight) every 5 minutes. */
  private topQueue = new Map<ResourceKind, Map<string, TopSlot>>();
  private topScheduled = false;
  private top(kind: ResourceKind, id: string, key: string, generation: number, background: boolean): Promise<TopResult> {
    return new Promise((resolve, reject) => {
      let byId = this.topQueue.get(kind);
      if (!byId) this.topQueue.set(kind, (byId = new Map()));
      const slot = byId.get(id) ?? { background: true, waiters: [] };
      slot.background &&= background;
      slot.waiters.push({ key, generation, resolve, reject });
      byId.set(id, slot);
      if (!this.topScheduled) {
        this.topScheduled = true;
        queueMicrotask(() => this.flushTop());
      }
    });
  }
  private flushTop() {
    this.topScheduled = false;
    const queue = this.topQueue;
    this.topQueue = new Map();
    for (const [kind, byId] of queue) {
      const ids = [...byId.keys()];
      for (let offset = 0; offset < ids.length; offset += TOP_BATCH) {
        void this.fetchTop(kind, ids.slice(offset, offset + TOP_BATCH), byId);
      }
    }
  }
  private commitTopBatch(kind: ResourceKind, pairs: Array<[string, EffectiveAccess | null]>, byId: Map<string, TopSlot>): void {
    const now = Date.now();
    const validTtl = ttl();
    let next: Record<string, Entry> | null = null;
    const changes: ResourceAccessChange[] = [];
    for (const [id, value] of pairs) {
      const waiters = byId.get(id)?.waiters ?? [];
      for (const w of waiters) {
        if (w.generation === this.generation && w.key === this.key(kind, id)) {
          next ??= { ...this.entries };
          const before = next[w.key]?.value ?? null;
          next[w.key] = { value, expires: now + (value ? validTtl : 3000), kind, id, child: undefined };
          if (value || before) changes.push({ type: 'decision', kind, id, child: undefined, before, after: value });
        }
        w.resolve({ value, committed: true });
      }
    }
    if (next) this.entries = next;
    for (const change of changes) this.notify(change);
  }
  private async fetchTop(kind: ResourceKind, ids: string[], byId: Map<string, TopSlot>) {
    const settleSingle = (id: string, value: EffectiveAccess | null, error?: unknown) => {
      for (const w of byId.get(id)?.waiters ?? []) {
        if (value) w.resolve({ value, committed: false });
        else w.reject(error ?? new Error('resource not visible'));
      }
    };
    const background = ids.every((id) => byId.get(id)?.background !== false);
    const single = async (id: string) => {
      try {
        settleSingle(id, await checkGate(() => accessApi.capabilities(kind, id, undefined, background)));
      } catch (e) {
        settleSingle(id, null, e);
      }
    };
    if (ids.length === 1) return single(ids[0]);
    let values: (EffectiveAccess | null)[];
    try {
      values = await checkGate(() => accessApi.capabilitiesMany(kind, ids, background));
    } catch (e) {
      // A daemon without the batch route answers per resource.
      if (e instanceof ApiError && (e.status === 404 || e.status === 405)) {
        await mapLimit(ids, 2, single);
        return;
      }
      // Batch-apply null fallback in one map copy instead of N copies.
      this.commitTopBatch(kind, ids.map((id) => [id, null]), byId);
      return;
    }
    // Apply the whole batch response in ONE shallow copy instead of O(N²) copies.
    this.commitTopBatch(
      kind,
      ids.map((id, i) => {
        const value = values[i];
        return [id, value && value.resource_id === id ? value : null];
      }),
      byId,
    );
  }
  private batches = new Map<symbol, { kind: ResourceKind; id: string; children: string[]; names: Set<string> }>();
  private batchLoading = new Map<symbol, Promise<void>>();
  /** Mounted catalogue ownership: release removes unused child decisions and
   * their periodic refresh work, including responses still in flight. */
  retainChildren(kind: ResourceKind, id: string, children: string[]): () => void {
    const owner = Symbol();
    this.batches.set(owner, { kind, id, children: [...new Set(children)], names: new Set(children) });
    void this.loadChildren(owner);
    return () => {
      const batch = this.batches.get(owner);
      this.batches.delete(owner);
      if (!batch) return;
      let next: Record<string, Entry> | null = null;
      for (const child of batch.children) {
        if (![...this.batches.values()].some((b) => b.kind === kind && b.id === id && b.names.has(child))) {
          const k = this.key(kind, id, child);
          if (k in (next ?? this.entries)) {
            next ??= { ...this.entries };
            delete next[k];
          }
        }
      }
      if (next) this.entries = next;
    };
  }
  private async loadChildren(owner: symbol, background = false): Promise<void> {
    const pending = this.batchLoading.get(owner);
    if (pending) return pending;
    const batch = this.batches.get(owner);
    if (!batch) return;
    const { kind, id, children } = batch;
    const generation = this.generation;
    const identity = this.key(kind, id);
    const owns = () => this.batches.has(owner) && generation === this.generation && identity === this.key(kind, id);
    const installChunk = (pairs: Array<[string, EffectiveAccess | null]>) => {
      if (!owns() || pairs.length === 0) return;
      const next = { ...this.entries };
      const changes: ResourceAccessChange[] = [];
      const now = Date.now();
      const validTtl = ttl();
      for (const [child, value] of pairs) {
        const key = this.key(kind, id, child);
        const before = next[key]?.value ?? null;
        next[key] = { value, expires: now + (value ? validTtl : 3000), kind, id, child };
        changes.push({ type: 'decision', kind, id, child, before, after: value });
      }
      this.entries = next;
      for (const change of changes) this.notify(change);
    };
    const task = (async () => {
      for (let offset = 0; offset < children.length && owns(); offset += 1000) {
        const chunk = children.slice(offset, offset + 1000);
        try {
          const values = await checkGate(() => accessApi.capabilitiesBatch(kind, id, chunk, background));
          installChunk(chunk.map((child, i) => [child, values[i]?.child === child ? values[i] : null]));
        } catch {
          installChunk(chunk.map((child) => [child, null]));
        }
      }
    })();
    this.batchLoading.set(owner, task);
    try { await task; } finally { if (this.batchLoading.get(owner) === task) this.batchLoading.delete(owner); }
  }
  private isBatched(e: Entry): boolean {
    return e.child !== undefined && [...this.batches.values()].some((b) => b.kind === e.kind && b.id === e.id && b.names.has(e.child!));
  }
  can(
    kind: ResourceKind,
    id: string,
    operation: string,
    legacyFeature: Feature,
    legacyCapability: Capability,
    child?: string,
  ): boolean {
    let entry = this.entries[this.key(kind, id, child)];
    if ((!entry?.value || entry.expires <= Date.now()) && child !== undefined) {
      const top = this.entries[this.key(kind, id)];
      if (top?.value?.mode === 'legacy' && top.expires > Date.now()) entry = top;
    }
    if (!entry?.value || entry.expires <= Date.now()) return false;
    if (entry.value.mode === 'legacy') return auth.can(legacyFeature, legacyCapability);
    return auth.can(legacyFeature, 'view') && entry.value.operations[operation]?.allowed === true;
  }
  get(kind: ResourceKind, id: string, child?: string): EffectiveAccess | null {
    return this.entries[this.key(kind, id, child)]?.value ?? null;
  }
  invalidate(identity = false) {
    this.generation++;
    this.entries = {};
    this.loading.clear();
    this.batchLoading.clear();
    if (identity) for (const owner of this.batches.keys()) void this.loadChildren(owner);
    this.notify({ type: 'reset', identity });
  }
  /** Re-check every cached decision, at most 2 requests at a time: the cache
   *  holds one entry per resource ever shown (every connection row), and an
   *  unbounded fan-out took every webview socket each 15 s tick. */
  async refresh(match?: { kind?: string; resource_id?: string }) {
    await mapLimit([...this.batches.entries()].filter(([, b]) => !match?.kind || (b.kind === match.kind && (!match.resource_id || b.id === match.resource_id))), 2,
      ([owner]) => this.loadChildren(owner, true));
    const entries = Object.values(this.entries).filter(
      (e) => !this.isBatched(e) && (!match?.kind || (e.kind === match.kind && (!match.resource_id || e.id === match.resource_id))),
    );
    await this.recheck(entries);
  }
  /** Top-level entries go out together (they coalesce into one request per
   *  kind); child decisions keep the 2-at-a-time fan-out. */
  private async recheck(entries: Entry[]) {
    const reload = (e: Entry) => this.load(e.kind, e.id, e.child, true, true).catch(() => {});
    await Promise.all([
      Promise.all(entries.filter((e) => e.child === undefined).map(reload)),
      mapLimit(entries.filter((e) => e.child !== undefined), 2, reload),
    ]);
  }
  /** Re-check only the decisions whose TTL ran out (window focus). While the
   *  event socket is up that is ~none — `resource_access_changed` keeps them
   *  honest — so a Cmd-Tab back no longer re-checks every connection and
   *  namespace seen this session. */
  async refreshStale() {
    const now = Date.now();
    await mapLimit([...this.batches.entries()].filter(([, b]) => b.children.some((child) => (this.entries[this.key(b.kind, b.id, child)]?.expires ?? 0) <= now)), 2,
      ([owner]) => this.loadChildren(owner, true));
    const stale = Object.values(this.entries).filter((e) => !this.isBatched(e) && e.expires <= now);
    await this.recheck(stale);
  }
}
export const resourceAccess = new ResourceAccessStore();
if (typeof window !== 'undefined') {
  // Event-fed (TRANSPORT_PLAN stage 2): an access write broadcasts
  // `resource_access_changed` — re-check just that resource (or everything
  // for a group/role/grant/membership change). The 15 s re-check of EVERY
  // cached resource now runs only while the event socket is down; otherwise a
  // 5-min safety net + a refresh after reconnects. Same chain rules as before
  // (no overlap, paused while hidden, jittered).
  liveQuery({ run: () => resourceAccess.refresh(), on: [], fallbackMs: 15_000, immediate: false });
  appLive.on(['resource_access_changed'], (ev) => {
    const kind = typeof ev.kind === 'string' ? ev.kind : undefined;
    const resource_id = typeof ev.resource_id === 'string' ? ev.resource_id : undefined;
    void resourceAccess.refresh(kind ? { kind, resource_id } : undefined);
  });
  window.addEventListener('focus', () => void resourceAccess.refreshStale());
  window.addEventListener('otto:auth-changed', () => resourceAccess.invalidate(true));
  window.addEventListener('storage', (event) => {
    if (event.key === 'otto_token') resourceAccess.invalidate(true);
  });
}
