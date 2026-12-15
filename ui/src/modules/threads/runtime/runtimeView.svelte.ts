// An open runtime thread's conversation: its folded projection (projection.ts)
// kept live from `agent_runtime_event` while a view holds it. Loaded with the
// view (RuntimeThread), not with the Threads page.
//
// Sync follows T3 Code's thread subscription (MIT, Copyright (c) 2026 T3
// Tools Inc.; packages/client-runtime/src/state/threads.ts): load, then fold
// live events above the applied sequence; after a reconnect or a sequence
// gap, replay `after_sequence=<applied>` (events, or a snapshot when the
// daemon's ring no longer covers it). Live events that land while a replay
// is in flight are held and folded after it.

import { loadedEdits } from '../../../lib/stores/loadedEdits.svelte';
import { initialPosition } from '../../../lib/conversationPosition';
import type { ReadingAnchor } from '../../../lib/readingAnchor';
import { SvelteMap } from 'svelte/reactivity';
import { api } from '../../../lib/api/client';
const isAborted = (e: unknown): boolean => Boolean(e && typeof e === 'object' && (e as { name?: unknown }).name === 'AbortError');
import { perfCount } from '../../../lib/perfCount';
import { inLane } from '../../../lib/api/lane';
import { appLive, onLive } from '../../../lib/live';
import { loadErrorText } from '../../../lib/loadError';
import { pollWhileVisible } from '../../../lib/poll';
import { startMeasurement } from '../../../lib/telemetry';
import type {
  RuntimeEvent,
  RuntimeReplay,
  RuntimeTurnItemDetailResponse,
  TurnItem,
} from '../../../lib/api/types';
import {
  applyEvents,
  applyOverlayEvents,
  applyReplay,
  emptyProjection,
  isCoalesceableStreamEvent,
  isStreamingMessageOverlay,
  mergeHistoryPage,
  replaceHydratedItem,
  trimProjectionToTail,
  type RuntimeProjection,
} from './projection';
import { estimateProjectionBytes, ReplayBuffer, type View } from './runtimeBuffer';
import { evictSharedAgentTasks } from './agentTasks';
import { runtimeThreads } from './runtimeThreads.svelte';
import { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';

export const TAIL_TURNS = 40;
export const MOBILE_TAIL_TURNS = 12;
export const TAIL_MAX_LINES = 10_000;
/** Number of closed/background thread projections retained in LRU memory so
 *  switching threads or modules renders instantaneously and catches up incrementally. */
export const MAX_CACHED_PROJECTIONS = 10;
/** Hard byte ceiling across all parked projections so heavy conversations
 *  cannot pin tens of megabytes of WebView RAM while off-screen. */
export const MAX_PARKED_PROJECTION_BYTES = 24 * 1024 * 1024;
/** Count cap once parked projections hold substantial real payload (>256 KiB). */
const HEAVY_PARKED_CAP = 5;
const HEAVY_PARKED_THRESHOLD_BYTES = 256 * 1024;

function defaultTailTurns(): number {
  return typeof window !== 'undefined' && typeof window.innerWidth === 'number' && window.innerWidth > 0 && window.innerWidth < 768
    ? MOBILE_TAIL_TURNS
    : TAIL_TURNS;
}

const RETRY_STEPS_MS = [1_500, 3_000, 6_000, 15_000] as const;
const ACTIVE_LIVENESS_MS = 4_000;
const CONNECTED_ACTIVE_LIVENESS_MS = 20_000;
const IDLE_LIVENESS_MS = 15_000;
const CONNECTED_IDLE_LIVENESS_MS = 90_000;
const LIVE_WS_FRESH_MS = 2_500;
const STREAM_BATCH_MS = 32;
const CHASE_BASE_MS = 250;
const CHASE_MAX_MS = 4_000;
export const CHASE_MAX_ATTEMPTS = 5;

class ProjectionBox {
  v = $state.raw<RuntimeProjection | undefined>(undefined);
}

/** `Record<id, projection>` over one raw signal per thread. */
function projectionRecord(): Record<string, RuntimeProjection> {
  const boxes = new Map<string, ProjectionBox>();
  // A thread's box is made by the first write, never by a read: a signal made
  // inside a reader (a $derived) would not be one of its dependencies. A
  // reader of a thread with no box yet waits on `added` instead.
  const added = new ProjectionBox();
  let n = 0;
  const box = (id: string): ProjectionBox => {
    let b = boxes.get(id);
    if (!b) {
      boxes.set(id, (b = new ProjectionBox()));
      added.v = { n: ++n } as unknown as RuntimeProjection;
    }
    return b;
  };
  const live = (k: string | symbol): k is string => typeof k === 'string' && boxes.get(k)?.v !== undefined;
  return new Proxy({} as Record<string, RuntimeProjection>, {
    get: (_t, k) => {
      if (typeof k !== 'string') return undefined;
      const b = boxes.get(k);
      if (!b) {
        perfCount('projectionMissingRead');
        void added.v;
        return undefined;
      }
      return b.v;
    },
    set: (_t, k, v: RuntimeProjection | undefined) => {
      if (typeof k === 'string') box(k).v = v;
      return true;
    },
    deleteProperty: (_t, k) => {
      if (typeof k === 'string') {
        const b = boxes.get(k);
        if (b) {
          b.v = undefined;
          boxes.delete(k);
        }
      }
      return true;
    },
    has: (_t, k) => live(k),
    ownKeys: () => [...boxes.keys()].filter(live),
    getOwnPropertyDescriptor: (_t, k) => (live(k) ? { enumerable: true, configurable: true, writable: true, value: boxes.get(k)!.v } : undefined),
  });
}

interface SavedScroll {
  scrollTop: number;
  atBottom: boolean;
  anchor: ReadingAnchor | null;
}

type ReadingPane = { scroll: SavedScroll | null; choices: SvelteMap<string, boolean> };

export class RuntimeViews {
  /** Open threads' projections, by session id. Each thread's projection is
   *  its own raw signal (ProjectionBox): a streamed chunk wakes only what
   *  reads THAT thread, and no deep proxy wraps every item a reader touches
   *  (projections are replaced, never mutated in place — projection.ts). */
  projections: Record<string, RuntimeProjection> = projectionRecord();
  /** Keyed live streaming overlay (`sessionId -> itemId -> TurnItem`) so prose
   *  deltas update the single streaming row without copying `p.items`. */
  liveItems = new SvelteMap<string, Record<string, TurnItem>>();
  liveSeq = new SvelteMap<string, number>();
  /** A failed first load of an open thread, by session id. */
  loadError = $state<Record<string, string>>({});
  /** Threads that answered 404 (deleted) or 403 (not readable by this person), by session id. */
  unavailable = $state<Record<string, 'deleted' | 'forbidden'>>({});
  /** A failed later resync (after a reconnect or a gap): the projection
   *  shown may be out of date, by session id. */
  staleError = $state<Record<string, string>>({});
  /** In-flight older-history pagination requests, by session id. */
  loadingOlder = $state<Record<string, boolean>>({});
  /** Failed older-history pagination error text, by session id. */
  olderError = $state<Record<string, string>>({});
  /** In-flight single-item detail hydration (`${sessionId}:${itemId}`). */
  loadingItem = $state<Record<string, boolean>>({});
  /** Failed single-item detail hydration error text (`${sessionId}:${itemId}`). */
  itemError = $state<Record<string, string>>({});

  private views = new Map<string, View & { identity: number }>();
  private identity = 0;

  /** Never carry cached turns across accounts. A departing pane may release
   * its previous projection after the sign-in event has already fired. */
  resetParked(): void {
    this.identity++;
    for (const id of this.parked.keys()) this.evict(id);
  }
  /** LRU cache of recently closed views: retains projection + scroll state while
   *  timers/pollers are stopped; evicted by count and MAX_PARKED_PROJECTION_BYTES. */
  private parked = new Map<string, { projection: RuntimeProjection; bytes: number }>();
  private parkedBytes = 0;
  private panes = new Map<string, Map<string, ReadingPane>>();
  private inFlightItems = new Map<string, Promise<TurnItem | null>>();
  private stopLive: (() => void) | null = null;
  private activeProbe: ((id: string) => boolean) | null = null;
  private hiddenRefs = new Map<string, number>();
  private isHidden(id: string, view: View | undefined = this.views.get(id)): boolean { return !!view && (this.hiddenRefs.get(id) ?? 0) >= view.refs; }
  /** Pause liveness/retry HTTP polls while a viewer is parked in a hidden keep-alive slot. */
  holdHidden(id: string): () => void {
    this.hiddenRefs.set(id, (this.hiddenRefs.get(id) ?? 0) + 1);
    let released = false;
    return () => {
      if (released) return;
      released = true;
      const next = (this.hiddenRefs.get(id) ?? 1) - 1;
      if (next <= 0) this.hiddenRefs.delete(id); else this.hiddenRefs.set(id, next);
      const view = this.views.get(id);
      if (view && !this.isHidden(id, view) && !view.held && (view.dirty || view.failures > 0 || view.knownSequence > (this.projections[id]?.lastSequence ?? 0))) void this.replay(id, true);
    };
  }

  /** Independent reading positions for the same thread in different panes.
   *  Eviction follows the projection, including when a pane closes during IO. */
  private readingPane(id: string, scope: string): ReadingPane {
    const group = this.panes.get(id) ?? new Map<string, ReadingPane>();
    const pane = group.get(scope) ?? { scroll: null, choices: new SvelteMap<string, boolean>() };
    group.delete(scope);
    group.set(scope, pane);
    if (group.size > 8) group.delete(group.keys().next().value!);
    if (this.views.has(id) || this.parked.has(id)) this.panes.set(id, group);
    return pane;
  }

  rowChoices(id: string, scope: string): SvelteMap<string, boolean> {
    return this.readingPane(id, scope).choices;
  }

  saveScroll(id: string, top: number, atBottom?: boolean, scope = '', anchor: ReadingAnchor | null = null): void {
    const pane = this.readingPane(id, scope);
    // Explicit toggles can outlive the 200 mounted rows when paging.
    while (pane.choices.size > 256) pane.choices.delete(pane.choices.keys().next().value!);
    const pinned = atBottom ?? pane.scroll?.atBottom ?? false;
    pane.scroll = { scrollTop: Math.max(0, Math.round(top)), atBottom: pinned, anchor: pinned ? null : anchor };
  }

  getSavedScroll(id: string): number | null {
    return this.getSavedScrollState(id)?.scrollTop ?? null;
  }

  getSavedScrollState(id: string, scope = ''): SavedScroll | null {
    const group = this.panes.get(id);
    return group?.get(scope)?.scroll ?? initialPosition(group, scope, p => p.scroll ?? undefined);
  }

  /** Number of parked projections currently held in the LRU cache (tests/diagnostics). */
  get parkedCount(): number {
    return this.parked.size;
  }

  /** Drop a projection from the LRU cache (e.g. when a thread is deleted). */
  evict(id: string): void {
    const old = this.parked.get(id);
    if (old) {
      this.parkedBytes = Math.max(0, this.parkedBytes - old.bytes);
      this.parked.delete(id);
    }
    this.panes.delete(id);
    if (!this.views.has(id)) {
      delete this.projections[id];
      evictSharedAgentTasks(id);
    }
  }

  /** Trim loaded older pages when returning to the live tail so long-lived views stay bounded. */
  trimHistoryToLiveTail(id: string, selectedItemId?: string, scope = ''): void {
    const p = this.projections[id];
    const view = this.views.get(id);
    if (view?.older) {
      view.older.abort();
      view.older = undefined;
      const { [id]: _old, ...remaining } = this.loadingOlder;
      this.loadingOlder = remaining;
    }
    if (this.olderError[id]) {
      const { [id]: _oldError, ...remaining } = this.olderError;
      this.olderError = remaining;
    }
    const keep = defaultTailTurns() * 2;
    if (!p || p.turns.length <= keep) return;
    const anchors = new Set<string>();
    for (const [key, pane] of this.panes.get(id) ?? []) {
      if (key !== scope && pane.scroll?.anchor) anchors.add(pane.scroll.anchor.id);
    }
    const trimmed = trimProjectionToTail(p, keep, selectedItemId, anchors);
    if (trimmed !== p) this.projections[id] = trimmed;
  }

  /** Optional hook from runtimeThreads so active/background-waiting sessions
   *  get 4 s liveness catch-up without introducing a module cycle. */
  setSessionActiveProbe(probe: (id: string) => boolean): void {
    this.activeProbe = probe;
  }

  /** Cross-check `session.last_sequence` whenever session rows load or update:
   *  any unapplied sequence immediately triggers a catch-up replay. */
  noteSessionSequence(id: string, lastSequence: number | null | undefined): void {
    if (typeof lastSequence !== 'number' || lastSequence <= 0) return;
    const view = this.views.get(id);
    if (!view) return;
    if (lastSequence > view.knownSequence) view.knownSequence = lastSequence;
    if (view.held) return; // the replay in flight checks knownSequence when it lands
    this.flushPendingLive(id, view);
    const applied = this.projections[id]?.lastSequence ?? 0;
    if (lastSequence > applied) void this.replay(id, true);
  }

  /** Keep `id`'s projection live while open; returns the release. The
   *  thread's composer draft syncs only while a view holds it too. */
  open(id: string, opts?: { measure?: boolean }): () => void {
    if (this.unavailable[id] || runtimeThreads.removed(id)) return () => {};
    if (!this.stopLive) this.startListeners();
    const releaseDraft = runtimeDrafts.hold(id);
    const view = this.views.get(id);
    if (view) view.refs++;
    else {
      const cached = this.parked.get(id);
      if (cached) {
        this.parkedBytes = Math.max(0, this.parkedBytes - cached.bytes);
        this.parked.delete(id);
        if (!this.projections[id]) this.projections[id] = cached.projection;
      }
      this.views.set(id, {
        identity: this.identity,
        refs: 1,
        held: null,
        dirty: false,
        knownSequence: cached ? cached.projection.lastSequence : (this.projections[id]?.lastSequence ?? 0),
        lastLiveAt: Date.now(),
        lastWsEventAt: 0,
        lastLiveFlushAt: 0,
        pendingLive: [],
        liveFlushTimer: null,
        failures: 0,
        retryTimer: null,
        chase: 0,
        chaseTimer: null,
        forceSnapshot: false,
        openSpan: opts?.measure ? startMeasurement('ui.thread.open', 'threads') : null,
        abortCtrl: new AbortController(),
        overlayEvents: new Map(),
        overlaySeq: cached ? cached.projection.lastSequence : (this.projections[id]?.lastSequence ?? 0),
      });
      void this.replay(id, false);
    }
    return () => {
      releaseDraft();
      const v = this.views.get(id);
      if (!v || --v.refs > 0) return;
      this.flushLiveOverlay(id, v);
      v.older?.abort();
      v.abortCtrl.abort();
      if (v.openSpan) {
        v.openSpan.finish('canceled');
        v.openSpan = null;
      }
      if (v.retryTimer) clearTimeout(v.retryTimer);
      if (v.chaseTimer) clearTimeout(v.chaseTimer);
      if (v.liveFlushTimer) clearTimeout(v.liveFlushTimer);
      v.pendingLive.length = 0;
      this.views.delete(id);
      const proj = this.projections[id];
      if (proj && v.identity === this.identity && !runtimeThreads.removed(id) && !this.unavailable[id]) {
        const bytes = estimateProjectionBytes(proj);
        if (bytes > MAX_PARKED_PROJECTION_BYTES) this.evict(id);
        else {
          this.parked.set(id, { projection: proj, bytes });
          this.parkedBytes += bytes;
          while (
            this.parked.size > MAX_CACHED_PROJECTIONS ||
            this.parkedBytes > MAX_PARKED_PROJECTION_BYTES ||
            (this.parked.size > HEAVY_PARKED_CAP && this.parkedBytes > HEAVY_PARKED_THRESHOLD_BYTES)
          ) {
            const oldest = this.parked.keys().next().value;
            if (!oldest || oldest === id) break;
            this.evict(oldest);
          }
        }
      } else this.evict(id);
      if (this.loadError[id]) {
        const { [id]: _err, ...errs } = this.loadError;
        this.loadError = errs;
      }
      if (this.staleError[id]) {
        const { [id]: _gone, ...stale } = this.staleError;
        this.staleError = stale;
      }
      if (this.unavailable[id]) {
        const { [id]: _lost, ...rest } = this.unavailable;
        this.unavailable = rest;
      }
      if (this.loadingOlder[id]) {
        const { [id]: _old, ...older } = this.loadingOlder;
        this.loadingOlder = older;
      }
      if (this.olderError[id]) {
        const { [id]: _oerr, ...olderErrs } = this.olderError;
        this.olderError = olderErrs;
      }
      const prefix = `${id}:`;
      for (const k of this.inFlightItems.keys()) {
        if (k.startsWith(prefix)) this.inFlightItems.delete(k);
      }
      if (Object.keys(this.loadingItem).some((k) => k.startsWith(prefix))) {
        const next: Record<string, boolean> = {};
        for (const [k, val] of Object.entries(this.loadingItem)) {
          if (!k.startsWith(prefix)) next[k] = val;
        }
        this.loadingItem = next;
      }
      if (Object.keys(this.itemError).some((k) => k.startsWith(prefix))) {
        const nextErr: Record<string, string> = {};
        for (const [k, val] of Object.entries(this.itemError)) {
          if (!k.startsWith(prefix)) nextErr[k] = val;
        }
        this.itemError = nextErr;
      }
      if (this.views.size === 0) {
        this.stopLive?.();
        this.stopLive = null;
      }
    };
  }

  private startListeners(): void {
    let wakeTimer: ReturnType<typeof setTimeout> | null = null;
    const scheduleSoftWake = () => {
      if (wakeTimer !== null) return;
      wakeTimer = setTimeout(() => {
        wakeTimer = null;
        this.replayWake(false);
      }, 120);
    };
    const triggerReconnect = () => {
      if (wakeTimer !== null) { clearTimeout(wakeTimer); wakeTimer = null; }
      this.replayWake(true);
    };
    const offEvent = onLive(['agent_runtime_event'], (ev) => this.onEvent(ev.event as RuntimeEvent));
    const offResync = appLive.onResync(triggerReconnect);
    const offConn = appLive.onConnection((up) => { if (up) triggerReconnect(); });
    const onVisible = () => { if (typeof document === 'undefined' || !document.hidden) scheduleSoftWake(); };
    let lastInputWakeAt = 0;
    const onFocus = () => scheduleSoftWake(), onOnline = () => triggerReconnect();
    const onInputWake = () => {
      if (appLive.connected?.()) return;
      const now = Date.now();
      if (now - lastInputWakeAt < ACTIVE_LIVENESS_MS) return;
      lastInputWakeAt = now;
      for (const [id, view] of this.views.entries()) {
        if (!this.isHidden(id, view) && !view.held && !view.failures && now - view.lastLiveAt >= ACTIVE_LIVENESS_MS) void this.replay(id, true);
      }
    };
    if (typeof document !== 'undefined') document.addEventListener('visibilitychange', onVisible);
    if (typeof window !== 'undefined') {
      window.addEventListener('focus', onFocus); window.addEventListener('online', onOnline);
      window.addEventListener('pointerdown', onInputWake, { passive: true });
    }
    const liveness = pollWhileVisible(() => this.livenessTick(), { ms: ACTIVE_LIVENESS_MS, immediate: false, jitter: 0, lane: 'bg' });
    this.stopLive = () => {
      if (wakeTimer !== null) { clearTimeout(wakeTimer); wakeTimer = null; }
      offEvent(); offResync(); offConn(); liveness.stop();
      if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', onVisible);
      if (typeof window !== 'undefined') {
        window.removeEventListener('focus', onFocus); window.removeEventListener('online', onOnline); window.removeEventListener('pointerdown', onInputWake);
      }
    };
  }

  private replayWake(force: boolean): void {
    const now = Date.now(), connected = Boolean(appLive.connected?.());
    for (const [id, view] of this.views.entries()) {
      if (this.isHidden(id, view)) continue;
      if (!force && connected && view.failures === 0 && !view.dirty && now - view.lastLiveAt < LIVE_WS_FRESH_MS) continue;
      void this.replay(id, true);
    }
  }

  private isViewActive(id: string): boolean {
    if (this.activeProbe?.(id)) return true;
    const p = this.projections[id];
    if (!p) return true;
    const running = p.turns.some((t) => t.status === 'pending' || t.status === 'running');
    return running || (p.session?.background_tasks?.length ?? 0) > 0;
  }

  private livenessTick(): void {
    if (this.views.size === 0) return;
    if (typeof document !== 'undefined' && document.hidden) return;
    const now = Date.now();
    const connected = Boolean(appLive.connected?.());
    const activeMs = connected ? CONNECTED_ACTIVE_LIVENESS_MS : LIVE_WS_FRESH_MS;
    const idleMs = connected ? CONNECTED_IDLE_LIVENESS_MS : IDLE_LIVENESS_MS;
    for (const [id, view] of this.views.entries()) {
      if (this.isHidden(id, view) || view.held || view.failures) continue; // a failed read retries on its own backoff
      if (this.isViewActive(id)) {
        const lastActivity = connected ? Math.max(view.lastWsEventAt, view.lastLiveAt) : view.lastWsEventAt;
        if (now - lastActivity >= activeMs) {
          if (connected) view.lastLiveAt = now;
          void this.replay(id, true);
        }
      } else if (now - view.lastLiveAt >= idleMs) {
        view.lastLiveAt = now;
        void this.replay(id, true);
      }
    }
  }

  private flushLiveOverlay(id: string, view: View): void {
    if (view.overlayEvents.size === 0) return;
    const evs = [...view.overlayEvents.values()];
    view.overlayEvents.clear();
    const prev = this.projections[id];
    if (prev) {
      const projection = applyOverlayEvents(prev, evs, view.overlaySeq);
      if (projection !== prev) this.projections[id] = projection;
    }
    this.liveItems.delete(id);
    this.liveSeq.delete(id);
  }

  private applyOverlayOrBatch(id: string, view: View, batch: RuntimeEvent[]): void {
    const prev = this.projections[id];
    let seqFloor = Math.max(prev?.lastSequence ?? 0, view.overlaySeq);
    if (prev && batch.every((ev) => {
      if (isStreamingMessageOverlay(prev, ev, seqFloor)) { seqFloor = ev.sequence; return true; }
      return false;
    })) {
      // Only the streaming items live in this per-thread record (it is dropped on
      // flush), so the copy is tiny; the outer map re-notifies just this thread.
      const nextMap = { ...this.liveItems.get(id) };
      for (const ev of batch) {
        if (ev.type === 'turn_item.updated') {
          nextMap[ev.turn_item.id] = ev.turn_item;
          view.overlayEvents.set(ev.turn_item.id, ev);
          view.overlaySeq = ev.sequence;
        }
      }
      this.liveItems.set(id, nextMap);
      this.liveSeq.set(id, view.overlaySeq);
      view.lastLiveFlushAt = Date.now();
      return;
    }
    this.flushLiveOverlay(id, view);
    const cur = this.projections[id];
    const { projection, gap } = applyEvents(cur ?? emptyProjection(), batch);
    view.overlaySeq = projection.lastSequence;
    view.lastLiveFlushAt = Date.now();
    if (!cur || projection !== cur) this.projections[id] = projection;
    if (gap) void this.replay(id, true);
  }

  private flushPendingLive(id: string, view: View): void {
    if (view.liveFlushTimer) { clearTimeout(view.liveFlushTimer); view.liveFlushTimer = null; }
    if (view.pendingLive.length === 0) { this.flushLiveOverlay(id, view); return; }
    const batch = view.pendingLive.splice(0, view.pendingLive.length);
    if (view.held) {
      this.flushLiveOverlay(id, view);
      for (const ev of batch) view.held.push(ev);
      return;
    }
    this.applyOverlayOrBatch(id, view, batch);
  }

  private onEvent(ev: RuntimeEvent): void {
    const view = this.views.get(ev.session_id);
    if (!view) return;
    const now = Date.now();
    view.lastLiveAt = now;
    view.lastWsEventAt = now;
    if (ev.sequence > view.knownSequence) view.knownSequence = ev.sequence;
    if (view.held) { view.held.push(ev); return; }
    if (typeof requestAnimationFrame === 'function' && isCoalesceableStreamEvent(ev)) {
      if (view.pendingLive.length === 0 && now - view.lastLiveFlushAt >= STREAM_BATCH_MS) {
        this.applyOverlayOrBatch(ev.session_id, view, [ev]);
        return;
      }
      view.pendingLive.push(ev);
      if (!view.liveFlushTimer) {
        const waitMs = Math.max(8, STREAM_BATCH_MS - (now - view.lastLiveFlushAt));
        view.liveFlushTimer = setTimeout(() => {
          view.liveFlushTimer = null;
          if (this.views.get(ev.session_id) === view) this.flushPendingLive(ev.session_id, view);
        }, waitMs);
      }
      return;
    }
    this.flushPendingLive(ev.session_id, view);
    this.applyOverlayOrBatch(ev.session_id, view, [ev]);
  }

  private scheduleRetry(id: string, view: View): void {
    if (view.retryTimer || this.views.get(id) !== view) return;
    const delay = RETRY_STEPS_MS[Math.min(Math.max(view.failures - 1, 0), RETRY_STEPS_MS.length - 1)];
    view.retryTimer = setTimeout(() => {
      view.retryTimer = null;
      if (this.views.get(id) === view && !this.isHidden(id, view)) void this.replay(id, true);
    }, delay);
  }

  /** Still behind `knownSequence` after a replay that applied nothing:
   *  retry with backoff, then once as a snapshot. */
  private scheduleChase(id: string, view: View): void {
    if (view.chaseTimer || this.views.get(id) !== view) return;
    view.chase += 1;
    if (view.chase > CHASE_MAX_ATTEMPTS) view.forceSnapshot = true;
    const n = Math.min(view.chase, CHASE_MAX_ATTEMPTS);
    const delay = Math.min(CHASE_BASE_MS * 2 ** (n - 1), CHASE_MAX_MS);
    view.chaseTimer = setTimeout(() => {
      view.chaseTimer = null;
      if (this.views.get(id) === view && !this.isHidden(id, view)) void this.replay(id, true);
    }, delay);
  }

  private async replay(id: string, bg = false): Promise<void> {
    const view = this.views.get(id);
    if (!view || this.unavailable[id] || runtimeThreads.removed(id)) return;
    if (view.retryTimer) {
      clearTimeout(view.retryTimer);
      view.retryTimer = null;
    }
    if (view.chaseTimer && !view.held) {
      clearTimeout(view.chaseTimer);
      view.chaseTimer = null;
    }
    if (view.held) {
      view.dirty = true;
      return;
    }
    this.flushPendingLive(id, view);
    view.held = new ReplayBuffer();
    view.dirty = false;
    const applied = this.projections[id]?.lastSequence ?? 0;
    const snapshotReload = view.forceSnapshot;
    view.forceSnapshot = false;
    const after = snapshotReload ? 0 : applied;
    const path = `/runtime-sessions/${id}/events?after_sequence=${after}&tail_turns=${defaultTailTurns()}&max_lines=${TAIL_MAX_LINES}&compact=true`;
    const signal = view.abortCtrl.signal;
    try {
      const replay = await (bg ? inLane('bg', () => api.get<RuntimeReplay>(path, signal)) : api.get<RuntimeReplay>(path, signal));
      if (this.views.get(id) !== view) return;
      const prev = this.projections[id];
      const base = applyReplay(prev ?? emptyProjection(), replay);
      const { projection, gap } = view.held.fold(base);
      view.overlaySeq = projection.lastSequence;
      if (!prev || projection !== prev) this.projections[id] = projection;
      if (view.openSpan) {
        const span = view.openSpan;
        view.openSpan = null;
        if (typeof requestAnimationFrame === 'function') requestAnimationFrame(() => span.finish('ok'));
        else span.finish('ok');
      }
      if (projection.lastSequence > view.knownSequence) view.knownSequence = projection.lastSequence;
      view.lastLiveAt = Date.now();
      view.failures = 0;
      if (this.loadError[id]) {
        const { [id]: _ok, ...rest } = this.loadError;
        this.loadError = rest;
      }
      if (this.staleError[id]) {
        const { [id]: _fresh, ...stale } = this.staleError;
        this.staleError = stale;
      }
      if (this.unavailable[id]) {
        const { [id]: _back, ...rest } = this.unavailable;
        this.unavailable = rest;
      }
      if (snapshotReload) {
        // Drop stale pre-reload hints, but keep the watermark for events
        // delivered during this snapshot, including a buffer overflow.
        view.knownSequence = Math.max(projection.lastSequence, view.held.latest);
        view.chase = 0;
      } else if (projection.lastSequence > applied) {
        view.chase = 0; // progress (a replay page): keep going at once
      }
      const behind = gap || view.knownSequence > projection.lastSequence;
      const again = view.dirty;
      view.held = null;
      view.dirty = false;
      if (again || (behind && view.chase === 0 && projection.lastSequence > applied)) void this.replay(id, true);
      else if (behind) this.scheduleChase(id, view);
    } catch (e) {
      if (this.views.get(id) !== view || isAborted(e)) return;
      const held = view.held;
      view.held = null;
      view.dirty = false;
      if (held?.length && this.projections[id]) {
        const folded = held.fold(this.projections[id]);
        if (!folded.gap) this.projections[id] = folded.projection;
      }
      view.failures += 1;
      if (view.openSpan) {
        view.openSpan.finish('error');
        view.openSpan = null;
      }
      if (!this.projections[id]) this.loadError = { ...this.loadError, [id]: loadErrorText(e) };
      else this.staleError = { ...this.staleError, [id]: loadErrorText(e) };
      // Gone or forbidden stays so: no retry (focus, a reconnect or Retry still read again).
      const status = (e as { status?: unknown } | null)?.status;
      if (status === 404) {
        this.unavailable = { ...this.unavailable, [id]: 'deleted' };
        runtimeThreads.markGone?.(id);
      } else if (status === 403) {
        this.unavailable = { ...this.unavailable, [id]: 'forbidden' };
      }
      if (status !== 401 && status !== 403 && status !== 404) this.scheduleRetry(id, view);
    }
  }

  /** Fetch and prepend the next page of older turns before `oldestTurnOrdinal`. */
  async loadOlder(id: string, limitTurns = defaultTailTurns()): Promise<boolean> {
    const view = this.views.get(id);
    if (!view) return false;
    this.flushPendingLive(id, view);
    const cur = this.projections[id];
    if (!cur || !cur.hasOlder || cur.oldestTurnOrdinal == null || this.loadingOlder[id]) return false;
    if (this.olderError[id]) {
      const { [id]: _clr, ...restErr } = this.olderError;
      this.olderError = restErr;
    }
    // Returning to live may trim the history while this request is in flight.
    // A page for the old cursor would leave a hole between two ranges.
    const request = new AbortController();
    view.older = request;
    const ownsRequest = () => this.views.get(id) === view && view.older === request;
    this.loadingOlder = { ...this.loadingOlder, [id]: true };
    const path = `/runtime-sessions/${id}/events?before_turn_ordinal=${cur.oldestTurnOrdinal}&limit_turns=${limitTurns}&max_lines=${TAIL_MAX_LINES}&compact=true`;
    try {
      const replay = await api.get<RuntimeReplay>(path, request.signal);
      if (!ownsRequest() || replay.kind !== 'snapshot') return false;
      const latest = this.projections[id];
      if (!latest?.hasOlder || latest.oldestTurnOrdinal !== cur.oldestTurnOrdinal) return false;
      this.projections[id] = mergeHistoryPage(latest, replay.snapshot);
      return true;
    } catch (e) {
      if (ownsRequest() && !isAborted(e) && this.projections[id]?.oldestTurnOrdinal === cur.oldestTurnOrdinal) {
        this.olderError = { ...this.olderError, [id]: loadErrorText(e) };
      }
      return false;
    } finally {
      if (ownsRequest()) {
        view.older = undefined;
        const { [id]: _done, ...rest } = this.loadingOlder;
        this.loadingOlder = rest;
      }
    }
  }

  /** Lazily fetch full output/diff/input for a compacted historical `TurnItem`. */
  ensureItemDetail(id: string, itemId: string, opts?: { force?: boolean }): Promise<TurnItem | null> {
    const cur = this.projections[id]?.items.find((it) => it.id === itemId);
    if (cur && !cur.detail_omitted && !opts?.force) return Promise.resolve(cur);
    const key = `${id}:${itemId}`;
    const existing = this.inFlightItems.get(key);
    if (existing) return existing;
    if (this.itemError[key]) {
      const { [key]: _clr, ...restErr } = this.itemError;
      this.itemError = restErr;
    }
    this.loadingItem = { ...this.loadingItem, [key]: true };
    const view = this.views.get(id);
    const signal = view?.abortCtrl.signal;
    const req = api
      .get<RuntimeTurnItemDetailResponse>(`/runtime-sessions/${id}/items/${encodeURIComponent(itemId)}`, signal)
      .then((res) => {
        const item =
          res && typeof res === 'object' && 'item' in res
            ? (res as { item: TurnItem }).item
            : res;
        const latest = this.projections[id];
        if (view && this.views.get(id) === view && latest) {
          const next = replaceHydratedItem(latest, item);
          if (next !== latest) this.projections[id] = next;
          return next.items.find((it) => it.id === item.id) ?? null;
        }
        return item;
      })
      .catch((e) => {
        if (view && this.views.get(id) === view && !isAborted(e)) {
          this.itemError = { ...this.itemError, [key]: loadErrorText(e) };
        }
        return null;
      })
      .finally(() => {
        if (this.inFlightItems.get(key) !== req) return;
        this.inFlightItems.delete(key);
        if (this.loadingItem[key]) {
          const { [key]: _done, ...rest } = this.loadingItem;
          this.loadingItem = rest;
        }
      });
    this.inFlightItems.set(key, req);
    return req;
  }

  /** Reload a thread whose first load (or a later resync) failed. */
  retry(id: string): void {
    const view = this.views.get(id);
    if (view) view.failures = 0;
    if (this.unavailable[id] === 'forbidden') {
      const { [id]: _retry, ...rest } = this.unavailable;
      this.unavailable = rest;
    }
    void this.replay(id, false);
  }
}

export const runtimeViews = new RuntimeViews();
if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', () => runtimeViews.resetParked());
loadedEdits.events = id => runtimeViews.loadError[id] || runtimeViews.staleError[id] || runtimeViews.unavailable[id]
  ? undefined : runtimeViews.projections[id];
loadedEdits.runtime = id => loadedEdits.events?.(id)?.items;
runtimeViews.setSessionActiveProbe((id) => runtimeThreads.isActiveOrWaiting(id));
runtimeThreads.onSequence((id, seq) => runtimeViews.noteSessionSequence(id, seq));
