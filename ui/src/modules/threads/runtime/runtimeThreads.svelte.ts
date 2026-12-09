// Structured runtime sessions in Threads (docs/features/threads-structured-runtime.md):
// the session rows per workspace (status kept live from `agent_runtime_event`)
// and the session actions. An open thread's conversation is runtimeView.svelte.ts,
// loaded with the view.

import { loadErrorText } from '../../../lib/loadError';
import { installRuntimeDraftRecovery } from '../../../lib/stores/runtimeDraftRecovery.svelte';
import { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';
import { api } from '../../../lib/api/client';
import { appLive, onLive } from '../../../lib/live';
import { router } from '../../../lib/router.svelte';
import { noteRuntimeWaiting, syncRuntimeWaiting } from '../../../lib/stores/runtimeAttention.svelte';
import { uiControl } from '../../../lib/stores/uiControl.svelte';
import type {
  ApprovalDecision,
  AskChildReq,
  AskChildResp,
  EmbeddedOrigin,
  EmbeddedThreadSource,
  RuntimeAccessMode,
  PeerInfo,
  QuestionAnswer,
  PromptDelivery,
  ProviderSessionStatus,
  QueuedPrompt,
  RuntimeInterruptResp,
  RuntimeEvent,
  RuntimePromptReq,
  RuntimePromptResp,
  RuntimeProvider,
  RuntimeProviderOrSlug,
  RuntimeSession,
  RuntimeSessionStatus,
  Session,
  UnqueuePromptResp,
} from '../../../lib/api/types';
import { isRuntimeProvider, RUNTIME_PROVIDERS, sessionProviderSlug } from '../../../lib/providers';
import { threads } from '../threadsStore.svelte';
import { childOf, inWatchedFamily, isEngineThread } from './childThreads';

export { isEngineThread, isRuntimeProvider, RUNTIME_PROVIDERS };

type QueuedAttachment = { name: string; mime: string; data_base64: string };
export type QueuedExecutionSettings = Partial<
  Pick<RuntimePromptReq, 'model' | 'effort' | 'access_mode' | 'plan' | 'fresh_context' | 'provider' | 'stop_background'>
>;
const SESSION_STATUS: Record<ProviderSessionStatus, RuntimeSessionStatus> = {
  starting: 'starting', ready: 'idle', running: 'working', waiting: 'awaiting_permission', stopped: 'dormant', error: 'dormant',
};
const ROW_META_KEYS = [
  'source', 'provider_slug', 'personal_agent', 'personal_agent_name', 'personal_agent_chat', 'flow_root', 'flow_preset',
  'trigger', 'routine', 'agent_mode', 'run_id', 'read_only', 'delegated_by', 'delegated_by_agent', 'delegated_by_name', 'last_turn_started_at', 'parent_session_id', 'root_session_id',
] as const;
const threadSessionRowCache = new WeakMap<RuntimeSession, Session>();

export function asThreadSession(r: RuntimeSession): Session {
  const cached = threadSessionRowCache.get(r);
  if (cached) return cached;
  const kept: Record<string, unknown> = {};
  for (const k of ROW_META_KEYS) if (r.meta && r.meta[k] !== undefined) kept[k] = r.meta[k];
  const mapped: Session = {
    id: r.id, workspace_id: r.workspace_id, kind: 'agent', provider: sessionProviderSlug(r), title: r.title,
    status: r.status === 'working' || r.status === 'starting' || r.status === 'awaiting_permission' ? 'working' : r.status !== 'closed' && (r.background_tasks?.length ?? 0) > 0 ? 'running' : 'idle',
    cwd: r.cwd, provider_session_id: r.native_thread_id ?? null, connection_id: null,
    created_by: r.created_by, created_at: r.created_at, last_active_at: r.last_active_at, archived: r.status === 'closed',
    meta: {
      ...kept, surface: 'threads', runtime: 'structured',
      parent_session_id: childOf(r)?.id ?? r.parent_id ?? kept.parent_session_id,
      ...(r.status === 'awaiting_permission' ? { runtime_waiting: true } : {}),
      ...(r.last_turn_status ? { last_turn_status: r.last_turn_status } : {}),
      ...(r.last_error_class ? { last_error_class: r.last_error_class } : {}),
    },
  };
  threadSessionRowCache.set(r, mapped);
  return mapped;
}

export function turnOutcomeOf(status: string, failure?: { class?: string; message?: string } | null): Pick<RuntimeSession, 'last_turn_status' | 'last_error_class'> {
  if (status === 'failed') {
    const cls = failure?.class ?? '';
    const msg = failure?.message ?? '';
    const errorClass = cls === 'usage_limit' || /usage limit|rate.?limit|quota|\b429\b|too many requests/i.test(msg)
      ? 'usage_limit' : cls === 'auth' || /not (?:logged|signed) in|\/login|unauthori[sz]ed|\b401\b|invalid api key/i.test(msg) ? 'auth' : 'provider';
    return { last_turn_status: 'failed', last_error_class: errorClass };
  }
  if (status === 'interrupted' || status === 'cancelled') return { last_turn_status: 'interrupted', last_error_class: null };
  return { last_turn_status: 'completed', last_error_class: null };
}

export function keepOutcome(next: RuntimeSession, prev: RuntimeSession | undefined): RuntimeSession {
  if ('last_turn_status' in next || !prev?.last_turn_status) return next;
  return { ...next, last_turn_status: prev.last_turn_status, last_error_class: prev.last_error_class ?? null };
}

export function isRuntimeThread(s: Session | null | undefined): boolean {
  return s?.meta?.runtime === 'structured';
}

function providerPatch(row: Pick<RuntimeSession, 'provider' | 'meta' | 'model'>, provider: RuntimeProvider, slug: string | undefined, model: string | null): Partial<Pick<RuntimeSession, 'provider' | 'meta' | 'model'>> {
  const to = slug || provider;
  if (row.provider === provider && sessionProviderSlug(row) === to) return {};
  const meta: Record<string, unknown> = { ...(row.meta ?? {}) };
  if (to !== provider) meta.provider_slug = to;
  else delete meta.provider_slug;
  return { provider, meta, model: model ?? undefined };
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
  /** Original composer attachments keyed by `queued_id` so Edit preserves filenames even before server hydration. */
  private queuedAttachments = new Map<string, { name: string; mime: string; data_base64: string }[]>();
  /** Original per-prompt execution settings keyed by `queued_id` so Undo restores them faithfully. */
  private queuedSettings = new Map<string, QueuedExecutionSettings>();
  /** The thread each cached `queued_id` belongs to (to release them per thread). */
  private queuedOwner = new Map<string, string>();
  private seqListeners = new Set<(id: string, seq: number | null | undefined) => void>();
  private liveRefs = 0;
  private stopLive: (() => void) | null = null;

  onSequence(fn: (id: string, seq: number | null | undefined) => void): () => void {
    this.seqListeners.add(fn);
    return () => this.seqListeners.delete(fn);
  }

  private emitSequence(id: string, seq: number | null | undefined): void {
    for (const fn of this.seqListeners) fn(id, seq);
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
    const next = idx >= 0 ? prev.map((c, i) => (i === idx ? r : c)) : [...prev, r].sort((a, b) => (a.created_at ?? '').localeCompare(b.created_at ?? ''));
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
    for (const pid of Object.keys(nextChildren)) nextChildren[pid].sort((a, b) => (a.created_at ?? '').localeCompare(b.created_at ?? ''));
    this.allById = all; this.liveById = nextLive; this.closedById = nextClosed; this.childrenByParentId = nextChildren;
  }
  /** Child threads of `parentId` (oldest first), O(1) indexed lookup. */
  allChildrenOf(parentId: string | null | undefined): RuntimeSession[] { return parentId ? (this.childrenByParentId[parentId] ?? []) : []; }
  childrenOf(parentId: string | null | undefined): RuntimeSession[] { return parentId ? (this.childrenByParentId[parentId] ?? []).filter((s) => s.status !== 'closed') : []; }
  patchUiControl(id: string, grant: RuntimeSession['ui_control']): void { const cur = this.allById[id]; if (cur) this.setRow({ ...cur, ui_control: grant }); }
  patchMeta(id: string, meta: RuntimeSession['meta']): void { const cur = this.allById[id]; if (cur) this.setRow({ ...cur, meta }); }
  constructor() { if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') window.addEventListener('otto:auth-changed', () => this.unreadable.clear()); }
  markGone(id: string): void { this.gone.add(id); this.unreadable.delete(id); this.releaseQueued(id, null); this.markRead(id); noteRuntimeWaiting(id, false); delete this.seen[id]; this.deleteRow(id); }
  markUnreadable(id: string): void { this.unreadable.add(id); }
  clearUnreadable(): void { this.unreadable.clear(); }
  removed(id: string): boolean { return this.gone.has(id); }
  isActiveOrWaiting(id: string): boolean { const s = this.liveById[id]; return !!s && (s.status === 'working' || s.status === 'starting' || s.status === 'awaiting_permission' || (s.background_tasks?.length ?? 0) > 0); }
  get(id: string | null | undefined): RuntimeSession | null { return id ? (this.allById[id] ?? null) : null; }

  /** Memoized live/closed user-facing sessions, newest activity first. */
  private liveList = $derived(Object.values(this.liveById).filter((s) => !isEngineThread(s.meta)).sort((a, b) => (b.last_active_at ?? '').localeCompare(a.last_active_at ?? '')));
  private closedList = $derived(Object.values(this.closedById).filter((s) => !isEngineThread(s.meta)).sort((a, b) => (b.last_active_at ?? '').localeCompare(a.last_active_at ?? '')));
  liveRows: Session[] = $derived(this.liveList.map(asThreadSession));
  closedRows: Session[] = $derived(this.closedList.map(asThreadSession));
  live(closed = false): RuntimeSession[] { return closed ? this.closedList : this.liveList; }
  rows(closed = false): Session[] { return closed ? this.closedRows : this.liveRows; }

  /** (Re)load a workspace's sessions. `loaded` is set even on failure, so
   *  a failed list never holds Threads' pane bookkeeping back. */
  async load(workspaceId: string): Promise<void> {
    try {
      const rows = await api.get<RuntimeSession[]>(`/workspaces/${workspaceId}/runtime-sessions`);
      const prev = this.byId;
      const next = { ...prev };
      const keptRoots = new Set<string>([...this.embedded.keys(), ...this.watchedGroups.keys()]);
      for (const id of Object.keys(next)) {
        const cur = next[id];
        if (cur.workspace_id !== workspaceId) continue;
        // Engine threads aren't returned by `/workspaces/{id}/runtime-sessions`:
        // keep ones actively viewed or belonging to a watched step family.
        if (isEngineThread(cur.meta) && inWatchedFamily(cur, prev, keptRoots)) continue;
        delete next[id];
      }
      for (const r of rows) {
        next[r.id] = keepOutcome(r, this.rawGet(r.id));
        noteRuntimeWaiting(r.id, r.status === 'awaiting_permission', r.title);
        this.emitSequence(r.id, r.last_sequence);
      }
      this.commitPartitioned(next);
      delete this.loadErrors[workspaceId];
    } catch (error) {
      this.loadErrors[workspaceId] = loadErrorText(error);
      throw error;
    } finally {
      this.loaded = { ...this.loaded, [workspaceId]: true };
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
    const run = (async () => {
      try {
        const rows = await api.get<RuntimeSession[]>('/runtime-sessions');
        const next = { ...this.byId };
        const seenWs = new Set<string>(this.loadAllPendingWs);
        this.loadAllPendingWs.clear();
        for (const r of rows) {
          if (this.gone.has(r.id)) continue;
          next[r.id] = keepOutcome(r, this.rawGet(r.id));
          seenWs.add(r.workspace_id);
          this.emitSequence(r.id, r.last_sequence);
        }
        syncRuntimeWaiting(rows.filter((r) => r.status === 'awaiting_permission').map((r) => ({ id: r.id, title: r.title })));
        this.commitPartitioned(next);
        this.loadedAllAt = Date.now();
        if (seenWs.size > 0) {
          const nextLoaded = { ...this.loaded };
          for (const w of seenWs) { nextLoaded[w] = true; delete this.loadErrors[w]; }
          this.loaded = nextLoaded;
        }
      } catch (error) {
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
    const read = this.readOne(id).finally(() => this.reading.delete(id));
    this.reading.set(id, read);
    return read;
  }

  private async readOne(id: string): Promise<RuntimeSession> {
    if (this.gone.has(id)) throw Object.assign(new Error('Thread not found'), { status: 404 });
    if (this.unreadable.has(id)) throw Object.assign(new Error('Thread forbidden'), { status: 403 });
    try {
      const r = keepOutcome(await api.get<RuntimeSession>(`/runtime-sessions/${id}`), this.rawGet(id));
      this.setRow(r); this.readAt.set(r.id, Date.now());
      noteRuntimeWaiting(r.id, r.status === 'awaiting_permission', r.title); this.emitSequence(r.id, r.last_sequence);
      return r;
    } catch (e) {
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
    const refreshOne = (cid: string): Promise<unknown> =>
      this.loadOne(cid).catch((e: unknown) => {
        if ((e as { status?: unknown } | null)?.status !== 404 || !this.rawGet(cid)) return;
        this.deleteRow(cid);
      });
    const read = api
      .get<PeerInfo[]>(`/runtime-sessions/${id}/peers`)
      .then(async (peers) => {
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
    const watched = [...new Set([...this.watchedGroups.keys(), ...this.embedded.keys()])];
    await Promise.allSettled([
      ...loaded.map((w) => this.load(w)),
      this.loadAll({ force: true }),
      ...watched.map((id) =>
        this.loadOne(id)
          .catch(() => undefined)
          .then(() => this.loadLinked(id, 0, true)),
      ),
    ]);
  }

  /** Release cached attachments of `id`'s queued messages that left its
   *  queue (the daemon delivered them), or all of them (`keep` null). */
  private releaseQueued(id: string, keep: readonly QueuedPrompt[] | null): void {
    const still = new Set((keep ?? []).map((q) => q.id));
    for (const [qid, owner] of this.queuedOwner) {
      if (owner !== id || still.has(qid)) continue;
      this.queuedOwner.delete(qid);
      this.queuedAttachments.delete(qid);
      this.queuedSettings.delete(qid);
    }
  }

  /** Ids being fetched because an event named a thread we don't hold yet. */
  private fetching = new Set<string>();

  /** A thread an AGENT opened (`otto.thread_open`) is first seen through its
   *  events: fetch the row once so it appears in the sidebar and the group. */
  private adopt(id: string): void {
    if (this.fetching.has(id) || this.gone.has(id) || this.unreadable.has(id)) return;
    this.fetching.add(id);
    void api
      .get<RuntimeSession>(`/runtime-sessions/${id}`)
      .then((r) => {
        if (this.gone.has(id)) return;
        this.put(r);
        noteRuntimeWaiting(r.id, r.status === 'awaiting_permission', r.title);
        this.emitSequence(r.id, r.last_sequence);
      })
      .catch((e: unknown) => {
        const status = (e as { status?: unknown } | null)?.status;
        if (status === 404) this.markGone(id);
        else if (status === 403) this.unreadable.add(id);
      })
      .finally(() => this.fetching.delete(id));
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
  private seen: Record<string, { status: RuntimeSessionStatus; ts: string; outcome?: Pick<RuntimeSession, 'last_turn_status' | 'last_error_class'> }> = {};

  /** Insert a row from an HTTP response, keeping a newer live status. */
  put(r: RuntimeSession): void {
    const s = this.seen[r.id];
    this.setRow(s && Date.parse(s.ts) > Date.parse(r.last_active_at) ? { ...r, status: s.status, ...s.outcome } : r);
  }

  private onEvent(ev: RuntimeEvent): void {
    if (ev.type === 'session.deleted') {
      this.markGone(ev.session_id);
      if (threads.paneIds.includes(ev.session_id)) threads.closePane(ev.session_id);
      return;
    }
    if (this.gone.has(ev.session_id)) return;
    if (ev.type === 'session.closed') {
      this.seen[ev.session_id] = { status: 'closed', ts: ev.ts, outcome: this.seen[ev.session_id]?.outcome };
      this.markRead(ev.session_id);
      noteRuntimeWaiting(ev.session_id, false);
      const cur = this.rawGet(ev.session_id);
      if (cur && cur.status !== 'closed') {
        this.setRow({ ...cur, status: 'closed', background_tasks: [], last_active_at: ev.ts });
      }
      return;
    }
    if (ev.type === 'provider_session.updated') this.seen[ev.session_id] = { status: SESSION_STATUS[ev.provider_session.status], ts: ev.ts, outcome: this.seen[ev.session_id]?.outcome };
    else if (ev.type === 'turn.terminal') {
      const outcome = turnOutcomeOf(ev.status, ev.failure);
      const prevSeen = this.seen[ev.session_id];
      const nextStatus: RuntimeSessionStatus =
        prevSeen?.status === 'closed' || prevSeen?.status === 'dormant' ? prevSeen.status : 'idle';
      this.seen[ev.session_id] = { status: nextStatus, ts: ev.ts, outcome };
    }
    if (!this.rawGet(ev.session_id)) this.adopt(ev.session_id);
    if (ev.type === 'queue.updated') this.releaseQueued(ev.session_id, ev.queued_prompts ?? []);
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
        // A provider switch moves the row (title glyph, details card) to the new provider.
        const moved = ps.provider ? providerPatch(row, ps.provider, ps.provider_slug, ps.model) : {};
        this.setRow({ ...row, ...fresh, ...moved, status, background_tasks: ps.background_tasks ?? [], capabilities: ps.capabilities ?? row.capabilities, title: ps.title ?? row.title, last_active_at: ev.ts });
      } else this.setRow({ ...row, last_active_at: ev.ts });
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
        last_active_at: ev.ts,
      });
    }
  }

  /** Create a session (the CLI is spawned before this resolves) and send the opening prompt, if any. */
  async start(
    workspaceId: string,
    req: {
      provider: RuntimeProviderOrSlug;
      cwd: string | null;
      title: string;
      /** `title` is a placeholder the agent's own name for it replaces. */
      titleAuto?: boolean;
      model: string | null;
      accountId?: string | null; // a named provider account (`meta.account_id`); null = the default login
      effort?: string;
      /** The opening turn in plan mode (where the agent has one). */
      plan?: boolean;
      prompt: string;
      /** Images / PDFs for the first message. */
      attachments?: readonly { name: string; mime: string; data_base64: string }[];
      /** The thread's access mode from the first turn on. Left out, a new
       *  thread starts in the daemon's default — Full access while Settings ›
       *  Providers skips permission prompts (the same rule terminal sessions
       *  follow), else Approval required. Embeds always name one. */
      accessMode?: RuntimeAccessMode;
      /** An embedded thread's tag and what it is about (`meta.source` /
       *  `meta.origin`, docs/features/threads-structured-runtime.md). */
      source?: EmbeddedThreadSource;
      origin?: EmbeddedOrigin;
    },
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
      ...(req.effort ? { effort: req.effort } : {}),
      ...(req.source ? { source: req.source, ...(req.origin ? { origin: req.origin } : {}) } : {}),
    };
    let created: RuntimeSession;
    try {
      created = await api.post<RuntimeSession>(path, full);
    } catch (e) {
      // An older daemon refuses the newer fields (400 / 422): a plain thread
      // still works — the host remembers its id, the prompt carries the effort.
      const status = (e as { status?: unknown } | null)?.status;
      const extra = !!req.source || !!req.effort;
      const refused = extra && (status === 400 || status === 422) && /source|origin|effort|unknown field/i.test(String((e as Error)?.message ?? ''));
      if (!refused) throw e;
      created = await api.post<RuntimeSession>(path, body);
    }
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
        // Thread already created: seed its draft so the caller opens it and retries on this ID.
        if (typeof runtimeDrafts.for === 'function') {
          const draft = runtimeDrafts.for(created.id);
          draft.text = req.prompt;
          draft.images = (req.attachments ?? []).map((a) => ({ ...a }));
          if (req.effort) draft.effort = req.effort as typeof draft.effort;
          if (req.accessMode) draft.pickedMode = req.accessMode;
          draft.startError = loadErrorText(err);
          draft.flushSave?.();
        }
      }
    }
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
    const q = `source=${encodeURIComponent(source)}&origin_id=${encodeURIComponent(originId)}`;
    const rows = await api.get<RuntimeSession[]>(`/workspaces/${workspaceId}/runtime-sessions?${q}`);
    const originOf = (r: RuntimeSession): string | null => {
      const o = r.meta?.origin as { id?: unknown } | undefined;
      return typeof o?.id === 'string' ? o.id : null;
    };
    const mine = (Array.isArray(rows) ? rows : []).filter(
      (r) => !r.parent_id && (r.id === rememberedId || (r.meta?.source === source && originOf(r) === originId)),
    );
    const closed = (r: RuntimeSession): number => (r.status === 'closed' ? 1 : 0);
    mine.sort((a, b) => closed(a) - closed(b) || (b.last_active_at ?? '').localeCompare(a.last_active_at ?? ''));
    const hit = mine[0] ?? null;
    if (hit) this.setRow(hit);
    return hit;
  }

  /** "Delegate to…" (or several): new threads linked to `parentId`,
   *  each sent `req.prompt`; all or none. Their rows land before this resolves. */
  async askChildren(parentId: string, req: AskChildReq): Promise<RuntimeSession[]> {
    const { children } = await api.post<AskChildResp>(`/runtime-sessions/${parentId}/children`, req);
    for (const c of children) {
      // A fast subagent's turn can end before this answer lands: keep the
      // newer live status its events already brought (`put`), never a stale
      // "working" that would keep "Waiting on …" up until a reload.
      this.put(c);
      this.emitSequence(c.id, c.last_sequence);
    }
    return children;
  }

  async prompt(id: string, req: RuntimePromptReq, localAttachments?: readonly QueuedAttachment[]): Promise<RuntimePromptResp> {
    if (this.planIds[id] && req.plan === undefined) req = { ...req, plan: true };
    const resp = await api.post<RuntimePromptResp>(`/runtime-sessions/${id}/prompt`, req);
    if (resp.queued_id) {
      const cached: QueuedAttachment[] = localAttachments?.length
        ? localAttachments.map((a) => ({ ...a }))
        : [
            ...(req.images ?? []).map((img, i) => ({ name: img.name?.trim() || ((req.images?.length ?? 0) > 1 ? `Screenshot ${i + 1}` : 'Screenshot'), mime: img.mime, data_base64: img.data_base64 })),
            ...(req.files ?? []).map((f) => ({ ...f })),
          ];
      const settings: QueuedExecutionSettings = {
        ...(req.model !== undefined ? { model: req.model } : {}), ...(req.effort !== undefined ? { effort: req.effort } : {}),
        ...(req.access_mode !== undefined ? { access_mode: req.access_mode } : {}), ...(req.plan !== undefined ? { plan: req.plan } : {}),
        ...(req.fresh_context !== undefined ? { fresh_context: req.fresh_context } : {}), ...(req.provider !== undefined ? { provider: req.provider } : {}),
        ...(req.stop_background !== undefined ? { stop_background: req.stop_background } : {}),
      };
      if (this.queuedOwner.size >= 64) {
        const oldest = this.queuedOwner.keys().next().value;
        if (oldest) { this.queuedAttachments.delete(oldest); this.queuedSettings.delete(oldest); this.queuedOwner.delete(oldest); }
      }
      if (cached.length > 0) this.queuedAttachments.set(resp.queued_id, cached);
      if (Object.keys(settings).length > 0) this.queuedSettings.set(resp.queued_id, settings);
      this.queuedOwner.set(resp.queued_id, id);
    }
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
      if (changed) this.setRow(row);
    }
    return resp;
  }

  /** Stop the running turn. `interrupted: false` = no turn ran (background work keeps running). */
  async interrupt(id: string): Promise<RuntimeInterruptResp | undefined> { return api.post<RuntimeInterruptResp | undefined>(`/runtime-sessions/${id}/interrupt`); }
  async respond(id: string, requestId: string, decision: ApprovalDecision): Promise<void> { await api.post(`/runtime-sessions/${id}/requests/${requestId}`, { decision }); }
  async respondQuestion(id: string, requestId: string, answers: QuestionAnswer[]): Promise<void> { await api.post(`/runtime-sessions/${id}/requests/${encodeURIComponent(requestId)}`, { answers }); }
  async dismissQuestion(id: string, requestId: string, action: 'decline' | 'cancel'): Promise<void> { await api.post(`/runtime-sessions/${id}/requests/${encodeURIComponent(requestId)}`, { question_action: action }); }
  async rename(id: string, title: string): Promise<void> { this.setRow(await api.patch<RuntimeSession>(`/runtime-sessions/${id}`, { title })); }
  async close(id: string): Promise<void> { this.setRow(await api.post<RuntimeSession>(`/runtime-sessions/${id}/close`)); }
  /** Revive a closed or dormant thread; a live agent is preserved. */
  async reopen(id: string): Promise<RuntimeSession> { const r = await api.post<RuntimeSession>(`/runtime-sessions/${id}/reopen`); this.setRow(r); this.emitSequence(id, r.last_sequence); return r; }

  /** Stop the agent and remove the thread with its history. */
  async remove(id: string): Promise<void> {
    // Stop its reads first (the draft's live sync, the view's replays): the
    // agent stopping sends turn events while the DELETE is on the wire.
    const settle = runtimeDrafts.forget(id);
    this.gone.add(id);
    try {
      await api.del(`/runtime-sessions/${id}`);
    } catch (e) {
      this.gone.delete(id);
      settle(false);
      throw e;
    }
    settle(true);
    this.releaseQueued(id, null);
    this.markRead(id);
    this.deleteRow(id);
  }

  /** Drop a queued message and return its text, attachments, and execution settings so Edit/Undo can restore them. */
  async unqueue(
    id: string,
    queuedId: string,
  ): Promise<{
    text?: string;
    attachments: { name: string; mime: string; data_base64: string }[];
    settings: QueuedExecutionSettings;
  }> {
    const cached = this.queuedAttachments.get(queuedId);
    const settings = this.queuedSettings.get(queuedId) ?? {};
    const resp = await api.del<UnqueuePromptResp | void>(`/runtime-sessions/${id}/queue/${queuedId}`);
    this.queuedAttachments.delete(queuedId);
    this.queuedSettings.delete(queuedId);
    this.queuedOwner.delete(queuedId);
    if (cached && cached.length > 0) {
      return { text: resp && typeof resp === 'object' ? resp.text : undefined, attachments: cached, settings };
    }
    if (resp && typeof resp === 'object') {
      const imgs = resp.images ?? [];
      const docs = resp.files ?? [];
      const reconstructed = [
        ...imgs.map((img, idx) => ({
          name: img.name?.trim() || (imgs.length > 1 ? `Screenshot ${idx + 1}` : 'Screenshot'),
          mime: img.mime,
          data_base64: img.data_base64,
        })),
        ...docs.map((f) => ({ name: f.name || 'Attachment', mime: f.mime, data_base64: f.data_base64 })),
      ];
      return { text: resp.text, attachments: reconstructed, settings };
    }
    return { attachments: [], settings };
  }

  /** Deliver a queued message now (steer it in, or stop the turn and send it), or retry a failed one (`queue`). */
  async deliverQueued(id: string, queuedId: string, delivery: PromptDelivery): Promise<RuntimePromptResp> {
    // A retry (`queue`) keeps the message queued: its attachments stay cached
    // for Edit until the daemon delivers it (`queue.updated` releases them).
    if (delivery !== 'queue') {
      this.queuedAttachments.delete(queuedId);
      this.queuedSettings.delete(queuedId);
      this.queuedOwner.delete(queuedId);
    }
    return api.post<RuntimePromptResp>(`/runtime-sessions/${id}/queue/${queuedId}`, { delivery });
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
