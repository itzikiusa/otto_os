// Structured runtime sessions in Threads (docs/features/threads-structured-runtime.md):
// the session rows per workspace (status kept live from `agent_runtime_event`)
// and the session actions. An open thread's conversation is runtimeView.svelte.ts,
// loaded with the view.

import { loadErrorText } from '../../../lib/loadError'; import { getCollator } from '../../../lib/intlCache.ts';
import { installRuntimeDraftRecovery } from '../../../lib/stores/runtimeDraftRecovery.svelte';
import { runtimeDrafts, type ComposerFile, type RuntimeComposerDraft } from '../../../lib/stores/runtimeDrafts.svelte';
import { api } from '../../../lib/api/client';
import { appLive, onLive } from '../../../lib/live';
import { router } from '../../../lib/router.svelte';
import { noteRuntimeWaiting, syncRuntimeWaiting } from '../../../lib/stores/runtimeAttention.svelte';
import { uiControl } from '../../../lib/stores/uiControl.svelte';
import type {
  ApprovalDecision, AskChildReq, AskChildResp, PeerInfo, QuestionAnswer, PromptDelivery, ProviderSessionStatus,
  RuntimeInterruptResp, RuntimeEvent, RuntimePromptReq, RuntimePromptResp, RuntimeProvider, RuntimeSession,
  RuntimeSessionStatus, Session, UnqueuePromptResp,
} from '../../../lib/api/types';
import { isRuntimeProvider, RUNTIME_PROVIDERS, sessionProviderSlug } from '../../../lib/providers';
import type { RuntimeThreadStart } from './runtimeThreadStart';
import { threads } from '../threadsStore.svelte';
import { asThreadSession, keepOutcome, turnOutcomeOf } from './runtimeThreadStatus';
import { inWatchedFamily, isEngineThread } from './childThreads';

import { rememberQueuedDraft, releaseQueuedDrafts, restoreQueuedDraft, type QueuedDraft } from './queuedDrafts';
export type { QueuedExecutionSettings } from './queuedDrafts';
export { isEngineThread, isRuntimeProvider, RUNTIME_PROVIDERS, asThreadSession, keepOutcome, turnOutcomeOf };

const THREAD_COLLATOR = getCollator();
const SESSION_STATUS: Record<ProviderSessionStatus, RuntimeSessionStatus> = {
  starting: 'starting', ready: 'idle', running: 'working', waiting: 'awaiting_permission', stopped: 'dormant', error: 'dormant',
};
export function isRuntimeThread(s: Session | null | undefined): boolean {
  return s?.meta?.runtime === 'structured';
}

/** ACP sends a separate configuration RPC. The prompt HTTP acknowledgement
 * alone cannot establish which reasoning level the provider applied. */
export function confirmsEffort(provider?: string): boolean {
  return provider === 'grok' || provider === 'agy' || provider === 'opencode' || provider === 'muse' || provider === 'gemini';
}

function providerPatch(row: Pick<RuntimeSession, 'provider' | 'meta' | 'model'>, provider: RuntimeProvider, slug: string | undefined, model: string | null, accountId: string | null | undefined): Partial<Pick<RuntimeSession, 'provider' | 'meta' | 'model' | 'effort'>> {
  const to = slug || provider, provChanged = row.provider !== provider || sessionProviderSlug(row) !== to;
  const curAcc = typeof row.meta?.account_id === 'string' ? row.meta.account_id : '';
  const nextAcc = accountId !== undefined ? (accountId ?? '') : (provChanged ? '' : curAcc);
  if (!provChanged && nextAcc === curAcc) return {};
  const meta: Record<string, unknown> = { ...(row.meta ?? {}) };
  if (to !== provider) meta.provider_slug = to; else delete meta.provider_slug;
  if (nextAcc) meta.account_id = nextAcc; else delete meta.account_id;
  return { provider, meta, model: model ?? undefined, effort: null };
}

class RuntimeThreads {
  /** Shallow-reactive maps: `liveById` and `closedById` stay isolated so live ticks never re-sort closed threads. */
  private allById = $state.raw<Record<string, RuntimeSession>>({});
  private liveById = $state.raw<Record<string, RuntimeSession>>({});
  private closedById = $state.raw<Record<string, RuntimeSession>>({});
  /** Per-parent index of live child threads (oldest first) so callers avoid
   *  scanning `Object.values(byId)` on every unrelated thread tick. */
  childrenByParentId = $state.raw<Record<string, RuntimeSession[]>>({});
  get byId(): Readonly<Record<string, RuntimeSession>> { return this.allById; }
  set byId(next: Record<string, RuntimeSession>) { this.commitPartitioned(next); }
  /** Threads in Plan mode: every prompt asks for a plan until the person
   *  leaves it (the daemon's `plan` is per prompt). This window only. */
  planIds = $state<Record<string, boolean>>({});
  /** Workspaces whose list has loaded once. */
  loaded = $state<Record<string, boolean>>({});
  loadErrors = $state<Record<string, string>>({});
  /** Threads that finished a turn while nobody was looking (the sidebar's dot). */
  unread = $state<Record<string, true>>({});
  /** Threads shown by an embed outside Threads (a turn ending there is seen). */
  private embedded = new Map<string, number>();
  /** Thread families watched by a host (e.g. workflow run page) so workspace
   *  reloads keep their engine rows and socket reconnects refresh their peers. */
  private watchedGroups = new Map<string, number>();
  /** When `loadOne` last read each row (ms) — see `readRecently`. */
  private readAt = new Map<string, number>();
  /** In-flight `loadOne` / `loadLinked` reads (shared across callers) and when `loadLinked` last succeeded. */
  private reading = new Map<string, Promise<RuntimeSession>>();
  private linking = new Map<string, Promise<void>>();
  private linkedAt = new Map<string, number>();
  private loadAllInFlight: Promise<void> | null = null;
  private loadAllPendingWs = new Set<string>();
  private loadedAllAt = 0;
  private queuedDrafts = new Map<string, QueuedDraft>();
  private seqListeners = new Set<(id: string, seq: number | null | undefined, status?: RuntimeSessionStatus) => void>();
  private liveRefs = 0;
  private stopLive: (() => void) | null = null;

  onSequence(fn: (id: string, seq: number | null | undefined, status?: RuntimeSessionStatus) => void): () => void {
    this.seqListeners.add(fn);
    return () => this.seqListeners.delete(fn);
  }

  private emitSequence(id: string, seq: number | null | undefined, status?: RuntimeSessionStatus): void {
    for (const fn of this.seqListeners) fn(id, seq, status);
  }

  /** Threads being deleted, deleted, or confirmed 404 in this window: never read again. */
  private gone = new Set<string>();
  /** Threads that returned 403 for the current identity; cleared on auth change/reset. */
  private unreadable = new Set<string>();

  private rawGet(id: string): RuntimeSession | undefined { return this.allById[id]; }
  private removeFromParentIndex(parentId: string | null | undefined, childId: string): void {
    if (!parentId) return;
    const prev = this.childrenByParentId[parentId];
    if (!prev || !prev.some((c) => c.id === childId)) return;
    const filtered = prev.filter((c) => c.id !== childId);
    if (filtered.length === 0) {
      const { [parentId]: _gone, ...rest } = this.childrenByParentId;
      this.childrenByParentId = rest;
    } else {
      this.childrenByParentId = { ...this.childrenByParentId, [parentId]: filtered };
    }
  }
  private upsertParentIndex(r: RuntimeSession): void {
    const pid = r.parent_id;
    if (!pid) return;
    const prev = this.childrenByParentId[pid] ?? [];
    const idx = prev.findIndex((c) => c.id === r.id);
    const next = idx >= 0 ? prev.map((c, i) => (i === idx ? r : c)) : [...prev, r].sort((a, b) => THREAD_COLLATOR.compare(a.created_at ?? '', b.created_at ?? ''));
    this.childrenByParentId = { ...this.childrenByParentId, [pid]: next };
  }
  private setRow(r: RuntimeSession): void {
    const prev = this.allById[r.id];
    this.allById = { ...this.allById, [r.id]: r };
    if (prev?.parent_id && prev.parent_id !== r.parent_id) this.removeFromParentIndex(prev.parent_id, r.id);
    if (r.parent_id) this.upsertParentIndex(r);
    if (r.status === 'closed') {
      if (r.id in this.liveById) { const { [r.id]: _, ...rest } = this.liveById; this.liveById = rest; }
      this.closedById = { ...this.closedById, [r.id]: r };
    } else {
      if (r.id in this.closedById) { const { [r.id]: _, ...rest } = this.closedById; this.closedById = rest; }
      this.liveById = { ...this.liveById, [r.id]: r };
    }
  }
  private deleteRow(id: string): void {
    const prev = this.allById[id];
    if (prev?.parent_id) this.removeFromParentIndex(prev.parent_id, id);
    if (id in this.allById) { const { [id]: _, ...rest } = this.allById; this.allById = rest; }
    if (id in this.liveById) { const { [id]: _, ...rest } = this.liveById; this.liveById = rest; }
    if (id in this.closedById) { const { [id]: _, ...rest } = this.closedById; this.closedById = rest; }
  }
  private commitPartitioned(all: Record<string, RuntimeSession>): void {
    const nextLive: Record<string, RuntimeSession> = {}, nextClosed: Record<string, RuntimeSession> = {}, nextChildren: Record<string, RuntimeSession[]> = {};
    for (const id of Object.keys(all)) {
      const row = all[id];
      if (row.parent_id) (nextChildren[row.parent_id] ??= []).push(row);
      if (row.status === 'closed') nextClosed[id] = row; else nextLive[id] = row;
    }
    for (const pid of Object.keys(nextChildren)) nextChildren[pid].sort((a, b) => THREAD_COLLATOR.compare(a.created_at ?? '', b.created_at ?? ''));
    this.allById = all; this.liveById = nextLive; this.closedById = nextClosed; this.childrenByParentId = nextChildren;
  }
  /** Child threads of `parentId` (oldest first), O(1) indexed lookup. */
  allChildrenOf(parentId: string | null | undefined): RuntimeSession[] { return parentId ? (this.childrenByParentId[parentId] ?? []) : []; }
  childrenOf(parentId: string | null | undefined): RuntimeSession[] { return parentId ? (this.childrenByParentId[parentId] ?? []).filter((s) => s.status !== 'closed') : []; }
  patchUiControl(id: string, grant: RuntimeSession['ui_control']): void { const cur = this.allById[id]; if (cur) this.setRow({ ...cur, ui_control: grant }); }
  patchMeta(id: string, meta: RuntimeSession['meta']): void { const cur = this.allById[id]; if (cur) this.setRow({ ...cur, meta }); }
  private identity = 0;
  private checkIdentity(id: number): void {
    if (id !== this.identity) throw new Error('The active account changed.');
  }

  // The cross-workspace list merges a page into cached rows. It cannot infer
  // which omitted rows belonged to a previous user. Clear before remounting.
  resetIdentity(): void {
    this.identity++;
    this.commitPartitioned({});
    this.loaded = {}; this.loadErrors = {}; this.unread = {}; this.planIds = {}; this.seen = {};
    this.loadedAllAt = 0; this.loadAllInFlight = null; this.loadAllPendingWs.clear();
    this.readAt.clear(); this.linkedAt.clear(); this.reading.clear(); this.linking.clear();
    this.fetching.clear(); this.gone.clear(); this.unreadable.clear(); this.queuedDrafts.clear();
    this.embedded.clear(); this.watchedGroups.clear();
    syncRuntimeWaiting([]);
  }
  constructor() {
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('otto:auth-changed', () => this.resetIdentity());
    }
  }
  markGone(id: string): void { this.gone.add(id); this.unreadable.delete(id); releaseQueuedDrafts(this.queuedDrafts, id); this.markRead(id); noteRuntimeWaiting(id, false); delete this.seen[id]; this.deleteRow(id); }
  markUnreadable(id: string): void { this.unreadable.add(id); }
  clearUnreadable(): void { this.unreadable.clear(); }
  removed(id: string): boolean { return this.gone.has(id); }
  isActiveOrWaiting(id: string): boolean { const s = this.liveById[id]; return !!s && (s.status === 'working' || s.status === 'starting' || s.status === 'awaiting_permission' || (s.background_tasks?.length ?? 0) > 0); }
  get(id: string | null | undefined): RuntimeSession | null { return id ? (this.allById[id] ?? null) : null; }

  /** Memoized live/closed user-facing sessions, newest activity first. */
  private liveList = $derived(Object.values(this.liveById).filter((s) => !isEngineThread(s.meta)).sort((a, b) => THREAD_COLLATOR.compare(b.last_active_at ?? '', a.last_active_at ?? '')));
  private closedList = $derived(Object.values(this.closedById).filter((s) => !isEngineThread(s.meta)).sort((a, b) => THREAD_COLLATOR.compare(b.last_active_at ?? '', a.last_active_at ?? '')));
  liveRows: Session[] = $derived(this.liveList.map(asThreadSession));
  closedRows: Session[] = $derived(this.closedList.map(asThreadSession));
  live(closed = false): RuntimeSession[] { return closed ? this.closedList : this.liveList; }
  rows(closed = false): Session[] { return closed ? this.closedRows : this.liveRows; }

  /** (Re)load a workspace's sessions. `loaded` is set even on failure, so
   *  a failed list never holds Threads' pane bookkeeping back. */
  async load(workspaceId: string): Promise<void> {
    const identity = this.identity, before = this.byId;
    try {
      const rows = await api.get<RuntimeSession[]>(`/workspaces/${encodeURIComponent(workspaceId)}/runtime-sessions`);
      if (identity !== this.identity) return;
      const prev = this.byId;
      const next = { ...prev };
      const keptRoots = new Set<string>([...this.embedded.keys(), ...this.watchedGroups.keys()]);
      const paneIdSet = rows.length === 500 ? new Set(threads.paneIds) : null;
      for (const id of Object.keys(next)) {
        const cur = next[id];
        if (cur.workspace_id !== workspaceId || cur !== before[id]) continue;
        // Engine threads aren't returned by `/workspaces/{id}/runtime-sessions`:
        // keep ones actively viewed or belonging to a watched step family.
        if (isEngineThread(cur.meta) && inWatchedFamily(cur, prev, keptRoots)) continue;
        // A full page can omit an older deep link that's open in a pane.
        if (paneIdSet && (paneIdSet.has(id) || (router.module === 'threads' && router.parts[1] === id))) continue;
        delete next[id];
      }
      for (const incoming of rows) {
        if (this.gone.has(incoming.id)) continue;
        const r = this.acceptRow(incoming);
        next[r.id] = r;
        noteRuntimeWaiting(r.id, r.status === 'awaiting_permission', r.title);
        this.emitSequence(r.id, r.last_sequence, r.status);
      }
      this.commitPartitioned(next);
      delete this.loadErrors[workspaceId];
    } catch (error) {
      if (identity !== this.identity) return;
      this.loadErrors[workspaceId] = loadErrorText(error);
      throw error;
    } finally {
      if (identity === this.identity) this.loaded = { ...this.loaded, [workspaceId]: true };
    }
  }

  /** Load the caller's threads across every workspace (`GET /runtime-sessions`),
   *  single-flight with an optional freshness TTL. Marks requested workspaces loaded. */
  loadAll(opts?: { force?: boolean; ttlMs?: number; workspaces?: readonly (string | null | undefined)[] }): Promise<void> {
    const wids = (opts?.workspaces ?? []).filter((w): w is string => !!w);
    if (!opts?.force && opts?.ttlMs && this.loadedAllAt > 0 && Date.now() - this.loadedAllAt < opts.ttlMs) {
      if (wids.some((w) => !this.loaded[w])) {
        const nextLoaded = { ...this.loaded };
        for (const w of wids) nextLoaded[w] = true;
        this.loaded = nextLoaded;
      }
      return Promise.resolve();
    }
    for (const w of wids) this.loadAllPendingWs.add(w);
    if (this.loadAllInFlight) return this.loadAllInFlight;
    const identity = this.identity;
    const run = (async () => {
      try {
        const before = this.byId;
        const rows = await api.get<RuntimeSession[]>('/runtime-sessions');
        if (identity !== this.identity) return;
        const next = { ...this.byId };
        const seenWs = new Set<string>(this.loadAllPendingWs);
        this.loadAllPendingWs.clear();
        const listed = new Set<string>();
        for (const incoming of rows) {
          if (this.gone.has(incoming.id)) continue;
          const r = this.acceptRow(incoming);
          next[r.id] = r;
          listed.add(r.id);
          seenWs.add(r.workspace_id);
          this.emitSequence(r.id, r.last_sequence, r.status);
        }
        // Include a new wait that arrived while this request was in flight,
        // but drop old waiting flags for sessions omitted by the server.
        syncRuntimeWaiting(Object.values(next)
          .filter((r) => r.status === 'awaiting_permission' && (listed.has(r.id) || r !== before[r.id]))
          .map(({ id, title }) => ({ id, title })));
        this.commitPartitioned(next);
        this.loadedAllAt = Date.now();
        if (seenWs.size > 0) {
          const nextLoaded = { ...this.loaded };
          for (const w of seenWs) { nextLoaded[w] = true; delete this.loadErrors[w]; }
          this.loaded = nextLoaded;
        }
      } catch (error) {
        if (identity !== this.identity) return;
        const failedWs = [...this.loadAllPendingWs];
        this.loadAllPendingWs.clear();
        if (failedWs.length > 0) {
          const nextLoaded = { ...this.loaded };
          for (const w of failedWs) { nextLoaded[w] = true; this.loadErrors[w] = loadErrorText(error); }
          this.loaded = nextLoaded;
        }
        throw error;
      }
    })().finally(() => { if (this.loadAllInFlight === run) this.loadAllInFlight = null; });
    this.loadAllInFlight = run;
    return run;
  }

  /** Read one thread's row: an embed needs only its own, never the
   *  workspace's whole list. */
  loadOne(id: string): Promise<RuntimeSession> {
    const busy = this.reading.get(id);
    if (busy) return busy;
    const read = this.readOne(id).finally(() => { if (this.reading.get(id) === read) this.reading.delete(id); });
    this.reading.set(id, read);
    return read;
  }

  private async readOne(id: string): Promise<RuntimeSession> {
    const identity = this.identity;
    if (this.gone.has(id)) throw Object.assign(new Error('Thread not found'), { status: 404 });
    if (this.unreadable.has(id)) throw Object.assign(new Error('Thread forbidden'), { status: 403 });
    try {
      const incoming = await api.get<RuntimeSession>(`/runtime-sessions/${encodeURIComponent(id)}`);
      this.checkIdentity(identity);
      if (this.gone.has(id)) throw Object.assign(new Error('Thread not found'), { status: 404 });
      const r = this.acceptRow(incoming);
      this.setRow(r); this.readAt.set(r.id, Date.now());
      noteRuntimeWaiting(r.id, r.status === 'awaiting_permission', r.title); this.emitSequence(r.id, r.last_sequence, r.status);
      return r;
    } catch (e) {
      this.checkIdentity(identity);
      const st = (e as { status?: unknown } | null)?.status;
      if (st === 404) this.markGone(id); else if (st === 403) this.unreadable.add(id);
      throw e;
    }
  }

  /** `id`'s row is held and `loadOne` read it in the last `ms` (events keep it live since). */
  readRecently(id: string, ms = 2000): boolean {
    const at = this.readAt.get(id);
    return !!this.rawGet(id) && at !== undefined && Date.now() - at < ms;
  }

  /** Fetch the rows of `id`'s linked group not held yet; none when succeeded in
   *  the last `ms`. With `refresh`, re-reads held engine peers AND cached family
   *  members omitted from open `/peers` (preserving closed rows, pruning 404s). */
  loadLinked(id: string, ms = 0, refresh = false): Promise<void> {
    if (!refresh && ms > 0 && Date.now() - (this.linkedAt.get(id) ?? -Infinity) < ms) return Promise.resolve();
    const busy = !refresh ? this.linking.get(id) : undefined;
    if (busy) return busy;
    const identity = this.identity;
    const refreshOne = (cid: string): Promise<unknown> =>
      this.loadOne(cid).catch((e: unknown) => {
        if ((e as { status?: unknown } | null)?.status !== 404 || !this.rawGet(cid)) return;
        this.deleteRow(cid);
      });
    const read = api
      .get<PeerInfo[]>(`/runtime-sessions/${id}/peers`)
      .then(async (peers) => {
        if (identity !== this.identity) return;
        this.linkedAt.set(id, Date.now());
        const seen = new Set(peers.map((p) => p.id));
        const pending: Promise<unknown>[] = [];
        for (const peer of peers) {
          const held = this.rawGet(peer.id);
          if (!held) this.adopt(peer.id);
          else if (refresh && isEngineThread(held.meta)) pending.push(refreshOne(peer.id));
        }
        if (refresh) {
          const root = new Set([id]);
          const snap = this.byId;
          for (const cur of Object.values(snap)) {
            if (cur.id !== id && !seen.has(cur.id) && isEngineThread(cur.meta) && inWatchedFamily(cur, snap, root)) pending.push(refreshOne(cur.id));
          }
          if (pending.length) await Promise.allSettled(pending);
        }
      })
      .finally(() => { if (this.linking.get(id) === read) this.linking.delete(id); });
    this.linking.set(id, read);
    return read;
  }

  /** An embed shows `id` while mounted (its finished turns are seen); returns the release. */
  watch(id: string): () => void {
    this.embedded.set(id, (this.embedded.get(id) ?? 0) + 1);
    this.markRead(id);
    return () => { const n = (this.embedded.get(id) ?? 1) - 1; if (n > 0) this.embedded.set(id, n); else this.embedded.delete(id); };
  }

  /** A host watches `id`'s thread family so reloads keep its engine rows and reconnects refresh its peers. */
  watchGroup(id: string): () => void {
    this.watchedGroups.set(id, (this.watchedGroups.get(id) ?? 0) + 1);
    return () => { const n = (this.watchedGroups.get(id) ?? 1) - 1; if (n > 0) this.watchedGroups.set(id, n); else this.watchedGroups.delete(id); };
  }

  markRead(id: string): void {
    if (!this.unread[id]) return;
    const { [id]: _read, ...rest } = this.unread;
    this.unread = rest;
  }

  private onScreen(id: string): boolean {
    return this.embedded.has(id) || (router.module === 'threads' && threads.focusedSessionId === id);
  }

  /** Listen while Threads is mounted; returns the unsubscribe. */
  mount(): () => void {
    if (this.liveRefs++ === 0) {
      const offEvent = onLive(['agent_runtime_event'], (ev) => this.onEvent(ev.event as RuntimeEvent));
      // Events were lost (socket reconnect, lag, a daemon restart): re-read
      // the rows, or one stays "working" until Threads is re-entered.
      const offResync = appLive.onResync(() => void this.resync());
      this.stopLive = () => {
        offEvent();
        offResync();
      };
    }
    return () => {
      if (--this.liveRefs === 0) {
        this.stopLive?.();
        this.stopLive = null;
      }
    };
  }

  /** Re-read every loaded workspace's rows, the cross-workspace list, and any
   *  watched/embedded engine families whose rows are omitted from workspace lists. */
  async resync(): Promise<void> {
    const loaded = Object.keys(this.loaded).filter((w) => this.loaded[w]);
    const identity = this.identity;
    const watched = [...new Set([...this.watchedGroups.keys(), ...this.embedded.keys()])];
    await Promise.allSettled([
      ...loaded.map((w) => this.load(w)),
      this.loadAll({ force: true }),
      ...watched.map((id) =>
        this.loadOne(id)
          .catch(() => undefined)
          .then(() => identity === this.identity ? this.loadLinked(id, 0, true) : undefined),
      ),
    ]);
  }

  /** Ids being fetched because an event named a thread we don't hold yet. */
  private fetching = new Set<string>();

  /** A thread an AGENT opened (`otto.thread_open`) is first seen through its
   *  events: fetch the row once so it appears in the sidebar and the group. */
  private adopt(id: string): void {
    if (this.fetching.has(id) || this.gone.has(id) || this.unreadable.has(id)) return;
    const identity = this.identity;
    this.fetching.add(id);
    void api
      .get<RuntimeSession>(`/runtime-sessions/${id}`)
      .then((incoming) => {
        if (identity !== this.identity || this.gone.has(id)) return;
        const r = this.acceptRow(incoming);
        this.setRow(r);
        noteRuntimeWaiting(r.id, r.status === 'awaiting_permission', r.title);
        this.emitSequence(r.id, r.last_sequence, r.status);
      })
      .catch((e: unknown) => {
        if (identity !== this.identity) return;
        const status = (e as { status?: unknown } | null)?.status;
        if (status === 404) this.markGone(id);
        else if (status === 403) this.unreadable.add(id);
      })
      .finally(() => { if (identity === this.identity) this.fetching.delete(id); });
  }

  /** `id`'s linked group — its root first, then the threads opened in it
   *  (oldest first). Just `[id]` for an unlinked thread. */
  group(id: string | null | undefined): RuntimeSession[] {
    const s = this.get(id);
    if (!s) return [];
    const rootId = s.parent_id ?? s.id;
    const root = this.liveById[rootId];
    const kids = this.childrenByParentId[rootId] ?? [];
    if (!root) return kids;
    return kids.length > 0 ? [root, ...kids] : [root];
  }

  /** The newest status an event carried per thread, kept even while its row
   *  is not here yet: a fast turn can end before the HTTP response that
   *  creates the row lands (a council's judge), and that response must not
   *  bring back a stale "working" (`put`). One small entry per thread. */
  private seen: Record<string, { status: RuntimeSessionStatus; ts: string; seq: number; outcome?: Pick<RuntimeSession, 'last_turn_status' | 'last_error_class'> }> = {};

  /** Both list endpoints and point reads can finish after a live event.
   * Prefer sequence over wall time, including on first adoption of a row. */
  private acceptRow(r: RuntimeSession): RuntimeSession {
    const prev = this.rawGet(r.id);
    if (prev && prev.last_sequence > r.last_sequence) return prev;
    const s = this.seen[r.id];
    if (s && (s.seq > r.last_sequence || (!Number.isFinite(r.last_sequence) && Date.parse(s.ts) > Date.parse(r.last_active_at)))) {
      return { ...r, status: s.status, ...s.outcome, last_sequence: s.seq, last_active_at: s.ts };
    }
    return keepOutcome(r, prev);
  }

  put(r: RuntimeSession): void {
    if (!this.gone.has(r.id)) this.setRow(this.acceptRow(r));
  }

  private onEvent(ev: RuntimeEvent): void {
    if (ev.type === 'session.deleted') {
      this.markGone(ev.session_id);
      if (threads.paneIds.includes(ev.session_id)) threads.closePane(ev.session_id);
      return;
    }
    if (this.gone.has(ev.session_id)) return;
    const held = this.rawGet(ev.session_id);
    if (held && ev.sequence < held.last_sequence) return;
    if (ev.type === 'session.closed') {
      this.seen[ev.session_id] = { status: 'closed', ts: ev.ts, seq: ev.sequence, outcome: this.seen[ev.session_id]?.outcome };
      this.markRead(ev.session_id);
      noteRuntimeWaiting(ev.session_id, false);
      const cur = this.rawGet(ev.session_id);
      if (cur && cur.status !== 'closed') {
        this.setRow({ ...cur, status: 'closed', background_tasks: [], last_active_at: ev.ts, last_sequence: ev.sequence });
      }
      return;
    }
    if (ev.type === 'provider_session.updated') this.seen[ev.session_id] = { status: SESSION_STATUS[ev.provider_session.status], ts: ev.ts, seq: ev.sequence, outcome: this.seen[ev.session_id]?.outcome };
    else if (ev.type === 'turn.terminal') {
      noteRuntimeWaiting(ev.session_id, false);
      const outcome = turnOutcomeOf(ev.status, ev.failure);
      const prevSeen = this.seen[ev.session_id];
      const nextStatus: RuntimeSessionStatus =
        prevSeen?.status === 'closed' || prevSeen?.status === 'dormant' ? prevSeen.status : 'idle';
      this.seen[ev.session_id] = { status: nextStatus, ts: ev.ts, seq: ev.sequence, outcome };
    }
    if (!this.rawGet(ev.session_id)) this.adopt(ev.session_id);
    if (ev.type === 'queue.updated') releaseQueuedDrafts(this.queuedDrafts, ev.session_id, ev.queued_prompts ?? []);
    // A model / access switch was recorded — the agent's own too (ACP
    // `current_mode_update`): the row, and so the chips, re-read it.
    // (`selection:` notices — the shape settingsChange.ts reads.)
    if (ev.type === 'turn_item.updated' && ev.turn_item.type === 'system_notice' && ev.turn_item.id.startsWith('selection:')) this.adopt(ev.session_id);
    // A turn that ended (done or failed) off screen leaves an unread dot.
    if (ev.type === 'turn.terminal' && (ev.status === 'completed' || ev.status === 'failed') && !this.onScreen(ev.session_id)) {
      this.unread = { ...this.unread, [ev.session_id]: true };
    }
    // The row follows status / turn changes only — not every streamed chunk.
    const row = this.liveById[ev.session_id];
    if (row && (ev.type === 'provider_session.updated' || ev.type === 'provider_turn.updated')) {
      if (ev.type === 'provider_session.updated') {
        const ps = ev.provider_session;
        const status = SESSION_STATUS[ps.status];
        // A new turn clears how the last one ended (the daemon's rule for `last_turn_status`).
        const fresh = status === 'working' || status === 'starting' ? { last_turn_status: null, last_error_class: null } : {};
        // A provider or account switch moves the row (title glyph, account chip, details card).
        const moved = ps.provider ? providerPatch(row, ps.provider, ps.provider_slug, ps.model, ps.account_id) : {};
        this.setRow({ ...row, ...fresh, ...moved, ...(ps.effort !== undefined ? { effort: ps.effort } : {}), status, background_tasks: ps.background_tasks ?? [], capabilities: ps.capabilities ?? row.capabilities, title: ps.title ?? row.title, last_active_at: ev.ts, last_sequence: ev.sequence });
      } else this.setRow({ ...row, last_active_at: ev.ts, last_sequence: ev.sequence });
    }
    // How the turn ended stays on the row until the next one starts — live,
    // so an older daemon (no `last_turn_status` on the row) still shows it
    // until a reload. Also clear stale working/starting/awaiting status so
    // stopped or completed subagents immediately leave "Working" in the list.
    if (row && ev.type === 'turn.terminal') {
      const cur = this.liveById[ev.session_id] ?? row;
      const stoppedWorking = cur.status === 'working' || cur.status === 'starting' || cur.status === 'awaiting_permission';
      this.setRow({
        ...cur,
        ...(stoppedWorking ? { status: 'idle' as const } : {}),
        ...turnOutcomeOf(ev.status, ev.failure),
        last_active_at: ev.ts, last_sequence: ev.sequence,
      });
    }
  }

  /** Create a session (the CLI is spawned before this resolves) and send the opening prompt, if any. */
  async start(
    workspaceId: string,
    req: RuntimeThreadStart,
  ): Promise<RuntimeSession> {
    const path = `/workspaces/${workspaceId}/runtime-sessions`;
    const body = {
      provider: req.provider,
      cwd: req.cwd,
      title: req.title,
      ...(req.titleAuto ? { title_auto: true } : {}),
      model: req.model,
      ...(req.accessMode ? { access_mode: req.accessMode } : {}), ...(req.accountId ? { account_id: req.accountId } : {}),
    };
    // The thread keeps its effort for later turns (the first prompt still
    // names it), and an embed its tag.
    const full = {
      ...body,
      ...(req.usageSurface ? { usage_surface: req.usageSurface } : {}),
      ...(req.effort ? { effort: req.effort } : {}),
      ...(req.source ? { source: req.source, ...(req.origin ? { origin: req.origin } : {}) } : {}),
    };
    const identity = this.identity;
    let created: RuntimeSession;
    try {
      created = await api.post<RuntimeSession>(path, full);
    } catch (e) {
      // An older daemon refuses the newer fields (400 / 422): a plain thread
      // still works — the host remembers its id, the prompt carries the effort.
      const status = (e as { status?: unknown } | null)?.status;
      // A validation failure (especially a rejected reasoning level) must
      // never start a second thread without the user's selection.
      const unknown = /unknown field\s+[`'"]?(source|origin|effort)\b/i.exec(String((e as Error)?.message ?? ''))?.[1];
      const refused = (status === 400 || status === 422) && unknown &&
        (unknown === 'effort' ? !!req.effort : !!req.source) &&
        (!req.effort || !!req.prompt || !!req.attachments?.length);
      this.checkIdentity(identity);
      if (!refused) throw e;
      created = await api.post<RuntimeSession>(path, body);
    }
    this.checkIdentity(identity);
    this.put(created);
    if (req.plan) this.planIds[created.id] = true;
    this.emitSequence(created.id, created.last_sequence);
    const pics = (req.attachments ?? []).filter((f) => f.mime.startsWith('image/'));
    const docs = (req.attachments ?? []).filter((f) => !f.mime.startsWith('image/'));
    if (req.prompt || pics.length || docs.length) {
      try {
        await this.prompt(created.id, {
          text: req.prompt,
          ...(req.effort ? { effort: req.effort } : {}),
          ...(pics.length ? { images: pics.map(({ name, mime, data_base64 }) => ({ ...(name ? { name } : {}), mime, data_base64 })) } : {}),
          ...(docs.length ? { files: docs.map((d) => ({ ...d })) } : {}),
        }, req.attachments);
      } catch (err) {
        this.checkIdentity(identity);
        // The new row is visible before the prompt resolves. Keep any edits
        // already made in that thread while restoring the opening message.
        if (typeof runtimeDrafts.for === 'function') {
          const draft = runtimeDrafts.for(created.id);
          if (req.prompt) draft.text = draft.text ? `${req.prompt}\n${draft.text}` : req.prompt;
          if (req.attachments?.length) draft.images = [...req.attachments.map(a => ({ ...a })), ...draft.images];
          if (req.effort && !draft.provider) draft.effort ??= req.effort as RuntimeComposerDraft['effort'];
          if (req.accessMode) draft.pickedMode ??= req.accessMode;
          draft.startError = loadErrorText(err);
          draft.flushSave?.();
        }
      }
    }
    this.checkIdentity(identity);
    return created;
  }

  /** The embedded thread a host started for `originId` (a PR, a connection):
   *  `GET …/runtime-sessions?source=&origin_id=`, never a linked thread its
   *  agent opened (those inherit the origin), an OPEN one before a closed
   *  one, then the newest activity. `rememberedId` is the id the host kept
   *  for a daemon that stores no origin. The pick lands in `byId`. */
  async findByOrigin(
    workspaceId: string,
    source: string,
    originId: string,
    rememberedId: string | null = null,
  ): Promise<RuntimeSession | null> {
    const identity = this.identity;
    const q = `source=${encodeURIComponent(source)}&origin_id=${encodeURIComponent(originId)}`;
    const rows = await api.get<RuntimeSession[]>(`/workspaces/${encodeURIComponent(workspaceId)}/runtime-sessions?${q}`);
    this.checkIdentity(identity);
    const originOf = (r: RuntimeSession): string | null => {
      const o = r.meta?.origin as { id?: unknown } | undefined;
      return typeof o?.id === 'string' ? o.id : null;
    };
    const mine = (Array.isArray(rows) ? rows : []).filter(r => !this.gone.has(r.id)).map(r => this.acceptRow(r)).filter(
      (r) => !r.parent_id && (r.id === rememberedId || (r.meta?.source === source && originOf(r) === originId)),
    );
    const closed = (r: RuntimeSession): number => (r.status === 'closed' ? 1 : 0);
    mine.sort((a, b) => { const d = closed(a) - closed(b); if (d !== 0) return d; const av = a.last_active_at ?? '', bv = b.last_active_at ?? ''; return bv > av ? 1 : bv < av ? -1 : 0; });
    const hit = mine[0] ?? null;
    if (hit) this.setRow(hit);
    return hit;
  }

  /** "Delegate to…" (or several): new threads linked to `parentId`,
   *  each sent `req.prompt`; all or none. Their rows land before this resolves. */
  async askChildren(parentId: string, req: AskChildReq): Promise<RuntimeSession[]> {
    const identity = this.identity;
    const { children } = await api.post<AskChildResp>(`/runtime-sessions/${encodeURIComponent(parentId)}/children`, req);
    this.checkIdentity(identity);
    for (const c of children) {
      // A fast subagent's turn can end before this answer lands: keep the
      // newer live status its events already brought (`put`), never a stale
      // "working" that would keep "Waiting on …" up until a reload.
      this.put(c);
      this.emitSequence(c.id, c.last_sequence);
    }
    return children;
  }

  async prompt(id: string, req: RuntimePromptReq, localAttachments?: readonly ComposerFile[]): Promise<RuntimePromptResp> {
    if (this.planIds[id] && req.plan === undefined) req = { ...req, plan: true };
    const epoch = runtimeDrafts.epoch;
    const resp = await api.post<RuntimePromptResp>(`/runtime-sessions/${encodeURIComponent(id)}/prompt`, req).catch((e) => {
      // A failed handoff restores the previous login and reasoning level.
      // Both belong to the HTTP row, outside provider_session events.
      if (req.provider && epoch === runtimeDrafts.epoch) void this.loadOne(id).catch(() => {});
      throw e;
    });
    if (epoch !== runtimeDrafts.epoch) return resp;
    if (resp.queued_id) rememberQueuedDraft(this.queuedDrafts, id, resp.queued_id, req, localAttachments);
    this.emitSequence(id, resp.sequence);
    let row = resp.queued_id ? undefined : this.rawGet(id);
    if (row) {
      let changed = false;
      if (req.access_mode && row.access_mode !== req.access_mode) {
        row = { ...row, access_mode: req.access_mode };
        changed = true;
      }
      if (req.model !== undefined) {
        const nextModel = req.model.trim() || undefined;
        if (row.model !== nextModel) {
          row = { ...row, model: nextModel };
          changed = true;
        }
      }
      if (!confirmsEffort(row.provider) && req.effort !== undefined && (!req.effort || row.capabilities?.efforts?.includes(req.effort))) {
        const nextEffort = req.effort || null;
        if (row.effort !== nextEffort) {
          row = { ...row, effort: nextEffort };
          changed = true;
        }
      }
      if (changed) this.setRow(row);
    }
    return resp;
  }

  /** Stop the running turn. `interrupted: false` = no turn ran (background work keeps running). */
  async interrupt(id: string): Promise<RuntimeInterruptResp | undefined> { return api.post<RuntimeInterruptResp | undefined>(`/runtime-sessions/${encodeURIComponent(id)}/interrupt`); }
  async respond(id: string, requestId: string, decision: ApprovalDecision): Promise<void> { await api.post(`/runtime-sessions/${encodeURIComponent(id)}/requests/${encodeURIComponent(requestId)}`, { decision }); }
  async respondQuestion(id: string, requestId: string, answers: QuestionAnswer[]): Promise<void> { await api.post(`/runtime-sessions/${encodeURIComponent(id)}/requests/${encodeURIComponent(requestId)}`, { answers }); }
  async dismissQuestion(id: string, requestId: string, action: 'decline' | 'cancel'): Promise<void> { await api.post(`/runtime-sessions/${encodeURIComponent(id)}/requests/${encodeURIComponent(requestId)}`, { question_action: action }); }
  private async updateRow(request: Promise<RuntimeSession>): Promise<RuntimeSession> {
    const identity = this.identity;
    const row = await request;
    this.checkIdentity(identity);
    this.put(row);
    return this.rawGet(row.id) ?? row;
  }
  async rename(id: string, title: string): Promise<void> { await this.updateRow(api.patch<RuntimeSession>(`/runtime-sessions/${encodeURIComponent(id)}`, { title })); }
  async close(id: string): Promise<void> { await this.updateRow(api.post<RuntimeSession>(`/runtime-sessions/${encodeURIComponent(id)}/close`)); }
  /** Revive a closed or dormant thread; a live agent is preserved. */
  async reopen(id: string): Promise<RuntimeSession> { const r = await this.updateRow(api.post<RuntimeSession>(`/runtime-sessions/${encodeURIComponent(id)}/reopen`)); this.emitSequence(id, r.last_sequence); return r; }

  /** Stop the agent and remove the thread with its history. */
  async remove(id: string): Promise<void> {
    // Stop its reads first (the draft's live sync, the view's replays): the
    // agent stopping sends turn events while the DELETE is on the wire.
    const settle = runtimeDrafts.forget(id);
    this.gone.add(id);
    try {
      await api.del(`/runtime-sessions/${encodeURIComponent(id)}`);
    } catch (e) {
      this.gone.delete(id);
      settle(false);
      throw e;
    }
    settle(true);
    releaseQueuedDrafts(this.queuedDrafts, id);
    this.markRead(id);
    this.deleteRow(id);
  }

  /** Drop a queued message and return its text, attachments, and execution settings so Edit/Undo can restore them. */
  async unqueue(id: string, queuedId: string) {
    const epoch = runtimeDrafts.epoch;
    const cached = this.queuedDrafts.get(queuedId);
    const resp = await api.del<UnqueuePromptResp | void>(`/runtime-sessions/${encodeURIComponent(id)}/queue/${encodeURIComponent(queuedId)}`);
    if (epoch !== runtimeDrafts.epoch) throw new Error('The active account changed during the edit.');
    this.queuedDrafts.delete(queuedId);
    return restoreQueuedDraft(id, resp, cached);
  }

  /** Deliver a queued message now (steer it in, or stop the turn and send it), or retry a failed one (`queue`). */
  async deliverQueued(id: string, queuedId: string, delivery: PromptDelivery): Promise<RuntimePromptResp> {
    // A retry (`queue`) keeps the message queued: its attachments stay cached
    // for Edit until the daemon delivers it (`queue.updated` releases them).
    const epoch = runtimeDrafts.epoch;
    const resp = await api.post<RuntimePromptResp>(`/runtime-sessions/${encodeURIComponent(id)}/queue/${encodeURIComponent(queuedId)}`, { delivery });
    if (epoch === runtimeDrafts.epoch && delivery !== 'queue' && !resp.queued_id) this.queuedDrafts.delete(queuedId);
    return resp;
  }
}

// Install persistence when the runtime surface loads (Threads and embedded chats).
// Its dependency graph ends at the API/draft store, never back at this module.
installRuntimeDraftRecovery();
export const runtimeThreads = new RuntimeThreads();

// Agent UI control (otto.ui_* — the agent drives Otto beside the thread): a
// thread's grant lives on its runtime row, so tell the UI-control store
// where to read and patch it, and how to bring the thread up.
uiControl.addSource({
  get: (id) => {
    const r = runtimeThreads.get(id);
    return r
      ? { id: r.id, provider: sessionProviderSlug(r), title: r.title, meta: r.ui_control ? { ui_control: r.ui_control } : {} }
      : null;
  },
  patch: (id, grant) => {
    runtimeThreads.patchUiControl(id, grant);
  },
  onScreen: (id) => router.module === 'threads' && threads.paneIds.includes(id),
  reveal: (id) => {
    if (router.module !== 'threads') router.go(`threads/${id}`);
    threads.selectThread(id);
  },
});
