import { safeJsonParse } from '../safeJson';
// Streaming API-client transport store. Manages per-tab live connections (SSE
// or WebSocket) bridged through the daemon's `/ws/api-client/stream` relay,
// keyed by `tabId` (bounded to MAX_OPEN_STREAMS concurrent open streams).
//
// Switching request tabs keeps a background tab's stream connected and its
// event log accumulating; the active tab's composer and console only ever
// address the active tab's own slot. A tab's stream is torn down only on
// explicit Disconnect, tab close (`closeTab` / `reconcileTabs`), workspace
// switch, or eviction when opening more than MAX_OPEN_STREAMS live streams.

import { baseUrl, getToken, WS_BEARER_SUBPROTOCOL } from '../api/client';
import type { ExecuteApiReq } from '../api/types';
import { confirmNewHost } from './apiClient.svelte';
import {
  continuity, correlate, excerptRows, validCorrelation, validResumeId,
  type PendingReplies, type StreamExcerpt, type StreamReading,
} from './streamAnalysis';

export type StreamStatus = 'idle' | 'connecting' | 'open' | 'closed' | 'error';
export type StreamItemKind = 'open' | 'event' | 'message' | 'error' | 'closed';

/** Maximum number of simultaneously open/connecting streams across tabs. */
export const MAX_OPEN_STREAMS = 4;

export interface StreamItem extends StreamReading {
  t: number;
  kind: StreamItemKind;
  /** SSE event name (for kind==='event'). */
  event?: string;
  /** WebSocket direction (for kind==='message'). */
  dir?: 'in' | 'out';
  data: string;
  id?: string;
  binary?: boolean;
}

interface DaemonMsg {
  type: string;
  detail?: string;
  event?: string;
  data?: string;
  id?: string;
  dir?: 'in' | 'out';
  binary?: boolean;
  message?: string;
  id_reset?: boolean;
  elapsed_ms?: number;
}

export interface StreamTarget {
  envName?: string;
  resolvedUrl: string;
  isProd: boolean;
  reason: string;
}

interface LastConnect {
  workspaceId: string;
  tabId?: string;
  kind: 'sse' | 'websocket';
  request: ExecuteApiReq;
  target?: StreamTarget;
  resume_from?: string;
}

class StreamSlot {
  workspaceId: string;
  tabId: string;
  mode: 'sse' | 'websocket' = $state('sse');
  status: StreamStatus = $state('connecting');
  items: StreamItem[] = $state.raw([]);
  error = $state('');
  dropped = $state(0);
  ws: WebSocket | null = null;
  // Plain ring (not reactive): live entries are ring[head..]. A 1,000/s stream
  // stays O(1) per message and flushes its snapshot at most once per frame.
  ring: StreamItem[] = [];
  head = 0;
  bytes = 0;
  pendingDrops = 0;
  flushQueued = false;
  openedAt: number;
  last: LastConnect | null;
  readonly target?: StreamTarget;
  readonly requestKey: string;
  sequence = 0;
  lastNumber = $state(0);
  excerpt = $state.raw<StreamExcerpt>([]);
  field = $state('');
  pending: PendingReplies = new Map();
  cursor = '';
  checkingResume = false;

  constructor(workspaceId: string, tabId: string, mode: 'sse' | 'websocket', openedAt: number, last: LastConnect) {
    this.workspaceId = workspaceId;
    this.tabId = tabId;
    this.mode = mode;
    this.openedAt = openedAt;
    this.last = last;
    this.target = last.target;
    this.requestKey = mode === 'sse' ? JSON.stringify({ ...last.request, confirm_new_host: undefined }) : '';
  }
}

const DEFAULT_TAB = '__default__';
const EMPTY_ITEMS: StreamItem[] = [];

function isSlotActive(slot: StreamSlot | undefined): boolean {
  return slot?.status === 'connecting' || slot?.status === 'open';
}

class ApiStreamStore {
  /** Structural revision: bumped only when slots are added/removed or active
   *  focus/status changes — NEVER on per-frame background message flushes, so
   *  a 60fps background stream never repaints the active tab. */
  private rev = $state(0);
  private currentWorkspaceId = $state('');
  private currentKey = $state<string>(DEFAULT_TAB);
  private activeTabId = $state<string | undefined>(undefined);
  private slots = new Map<string, StreamSlot>();
  private openSeq = 0;

  private touch(): void {
    this.rev++;
  }

  private get currentSlot(): StreamSlot | undefined {
    void this.rev;
    return this.slots.get(this.currentKey);
  }

  get status(): StreamStatus {
    return this.currentSlot?.status ?? 'idle';
  }
  /** The active tab's console messages, oldest first — replaced at most once per animation frame. */
  get items(): StreamItem[] {
    return this.currentSlot?.items ?? EMPTY_ITEMS;
  }
  get epoch(): number {
    return this.currentSlot?.openedAt ?? 0;
  }
  get target(): StreamTarget | undefined {
    return this.currentSlot?.target;
  }
  get lastNumber(): number {
    return this.currentSlot?.lastNumber ?? 0;
  }
  get excerpt(): StreamExcerpt {
    return this.currentSlot?.excerpt ?? [];
  }
  pin(from: number, to: number): boolean {
    const slot = this.currentSlot;
    if (!slot || to > slot.lastNumber) return false;
    const rows = excerptRows(slot.items, from, to);
    if (!rows.length) return false;
    slot.excerpt = rows;
    return true;
  }
  unpin(): void {
    const slot = this.currentSlot;
    if (slot) slot.excerpt = [];
  }
  get correlationField(): string {
    return this.currentSlot?.field ?? '';
  }
  setCorrelationField(field: string): void {
    const slot = this.currentSlot;
    if (!slot || slot.mode !== 'websocket' || (field && !validCorrelation(field))) return;
    if (slot.field !== field) slot.pending.clear();
    slot.field = field;
  }
  // Read the plain cursor only after the reactive state transitions to closed
  // or error. Receiving an ID must not trigger a paint outside the ring flush.
  get resumeId(): string {
    const slot = this.currentSlot;
    return slot?.mode === 'sse' && !isSlotActive(slot) ? slot.cursor : '';
  }
  canResume(workspaceId: string | null, tabId: string | undefined, request: ExecuteApiReq, target: StreamTarget): boolean {
    const slot = this.currentSlot;
    return !!slot && !!this.resumeId && slot.workspaceId === workspaceId && slot.tabId === (tabId ?? DEFAULT_TAB)
      && slot.target?.resolvedUrl === target.resolvedUrl && slot.target.envName === target.envName
      && slot.target.isProd === target.isProd && slot.requestKey === JSON.stringify(request);
  }
  resume(workspaceId: string, tabId: string | undefined, request: ExecuteApiReq, target: StreamTarget, epoch: number): boolean {
    if (epoch !== this.epoch || !this.canResume(workspaceId, tabId, request, target)) return false;
    this.openRelay({ workspaceId, tabId, kind: 'sse', request, target, resume_from: this.resumeId });
    return true;
  }
  get error(): string {
    return this.currentSlot?.error ?? '';
  }
  get dropped(): number {
    return this.currentSlot?.dropped ?? 0;
  }
  get workspaceId(): string {
    return this.currentSlot?.workspaceId ?? this.currentWorkspaceId;
  }
  get tabId(): string | undefined {
    const slot = this.currentSlot;
    if (slot) return slot.tabId === DEFAULT_TAB ? undefined : slot.tabId;
    return this.activeTabId;
  }
  get mode(): 'sse' | 'websocket' {
    return this.currentSlot?.mode ?? 'sse';
  }
  get active(): boolean {
    const s = this.status;
    return s === 'connecting' || s === 'open';
  }
  /** Number of currently connecting or open streams across all tabs. */
  get openCount(): number {
    void this.rev;
    let n = 0;
    for (const s of this.slots.values()) if (isSlotActive(s)) n++;
    return n;
  }

  /** Status of a specific tab's stream (for tab-bar live indicators). */
  statusFor(tabId: string | null | undefined): StreamStatus {
    void this.rev;
    if (!tabId) return 'idle';
    return this.slots.get(tabId)?.status ?? 'idle';
  }

  /** True when `tabId` has a connecting or open stream. */
  isActiveTab(tabId: string | null | undefined): boolean {
    const s = this.statusFor(tabId);
    return s === 'connecting' || s === 'open';
  }

  /** Open a streaming connection for `tabId` (or the default slot when omitted). */
  connect(workspaceId: string, kind: 'sse' | 'websocket', request: ExecuteApiReq, tabId?: string, target?: StreamTarget): void {
    if (this.currentWorkspaceId && this.currentWorkspaceId !== workspaceId) {
      this.closeAllSlots();
    }
    this.currentWorkspaceId = workspaceId;
    const key = tabId ?? DEFAULT_TAB;
    this.activeTabId = tabId;
    this.currentKey = key;

    this.openRelay({ workspaceId, tabId, kind, request, target });
  }

  /** Retry an existing slot without switching the foreground composer to it. */
  private openRelay(last: LastConnect): void {
    // Detach reactive draft objects before the handshake or a new-host retry.
    const request = safeJsonParse<ExecuteApiReq>(JSON.stringify(last.request), last.request);
    last = { ...last, request };
    const { workspaceId, tabId, kind } = last;
    const key = tabId ?? DEFAULT_TAB;
    // Tear down any previous socket owned by this same tab first.
    const prev = this.slots.get(key);
    if (prev) this.closeSocket(prev);

    // Enforce bounded concurrency (max MAX_OPEN_STREAMS live streams).
    this.evictOldestActiveIfFull(key);

    const slot = new StreamSlot(workspaceId, key, kind, ++this.openSeq, last);
    if (prev && last.resume_from) {
      // Resume extends this log. A rejected attempt keeps the confirmed ID,
      // excerpt and local numbering available for another explicit attempt.
      slot.sequence = prev.sequence;
      slot.cursor = last.resume_from;
      slot.checkingResume = true;
      slot.excerpt = prev.excerpt;
      slot.ring = prev.ring.slice(prev.head);
      slot.bytes = prev.bytes;
      slot.dropped = prev.dropped + prev.pendingDrops;
      this.flush(slot);
    }
    if (prev?.mode === kind && kind === 'websocket') slot.field = prev.field;
    this.slots.set(key, slot);
    this.touch();

    let wsUrl: string;
    try {
      const base = new URL(baseUrl());
      const proto = base.protocol === 'https:' ? 'wss:' : 'ws:';
      wsUrl = `${proto}//${base.host}/ws/api-client/stream?workspace_id=${encodeURIComponent(workspaceId)}`;
    } catch {
      this.fail(slot, 'Invalid daemon base URL');
      return;
    }

    let sock: WebSocket;
    try {
      // The bearer rides in the otto-bearer subprotocol, never the URL (S11-11).
      const token = getToken();
      sock = token ? new WebSocket(wsUrl, [WS_BEARER_SUBPROTOCOL, token]) : new WebSocket(wsUrl);
    } catch {
      this.fail(slot, 'Couldn’t open the relay socket');
      return;
    }
    slot.ws = sock;

    sock.onopen = () => {
      if (slot.ws !== sock || this.slots.get(key) !== slot) return;
      sock.send(
        JSON.stringify({
          action: 'open',
          resume_from: last.resume_from,
          kind,
          request,
        }),
      );
    };
    sock.onmessage = (e) => {
      if (slot.ws !== sock || this.slots.get(key) !== slot) return;
      const msg = safeJsonParse<DaemonMsg | null>(typeof e.data === 'string' ? e.data : null, null);
      if (!msg) return;
      this.handle(slot, msg);
    };
    sock.onerror = () => {
      if (slot.ws === sock && this.slots.get(key) === slot) this.fail(slot, 'Relay connection error');
    };
    sock.onclose = () => {
      if (slot.ws !== sock || this.slots.get(key) !== slot) return;
      if (slot.status !== 'error' && isSlotActive(slot)) {
        slot.status = 'closed';
        this.touch();
      }
      slot.ws = null;
    };
  }

  /** Send a message to the upstream (WebSocket only, scoped to the active or given tab). */
  send(data: string, tabId?: string): void {
    const slot = this.slots.get(tabId ?? this.currentKey);
    if (slot?.ws && slot.mode === 'websocket' && slot.status === 'open') {
      slot.ws.send(JSON.stringify({ action: 'send', data }));
    }
  }

  /** Explicitly disconnect one tab's stream (default: active tab). */
  disconnect(tabId?: string): void {
    const slot = this.slots.get(tabId ?? this.currentKey);
    if (!slot) return;
    slot.last = null;
    this.closeSocket(slot);
    if (isSlotActive(slot)) {
      slot.status = 'closed';
      this.touch();
    }
  }

  /** Focus `tabId`'s stream without closing other tabs in the same workspace.
   *  Switching to a different workspace tears down all previous streams. */
  retainOwner(workspaceId: string | null, tabId: string | undefined): void {
    const nextWs = workspaceId ?? '';
    const nextKey = tabId ?? DEFAULT_TAB;
    if (this.currentWorkspaceId === nextWs && this.activeTabId === tabId && this.currentKey === nextKey) {
      return;
    }
    if (this.currentWorkspaceId && this.currentWorkspaceId !== nextWs) {
      this.closeAllSlots();
    }
    this.currentWorkspaceId = nextWs;
    this.activeTabId = tabId;
    this.currentKey = nextKey;
    this.touch();
  }

  /** Synchronize open tabs with the store: switch active focus, tear down
   *  streams belonging to closed tabs, and reset everything on workspace swap. */
  reconcileTabs(
    workspaceId: string | null,
    openTabIds: readonly (string | undefined)[],
    activeTabId: string | undefined,
  ): void {
    this.retainOwner(workspaceId, activeTabId);
    const open = new Set(openTabIds.filter((id): id is string => Boolean(id)));
    for (const key of [...this.slots.keys()]) {
      if (key !== DEFAULT_TAB && !open.has(key)) {
        this.closeTab(key);
      }
    }
  }

  /** Tear down and remove a closed tab's stream and buffered messages. */
  closeTab(tabId: string | null | undefined): void {
    if (!tabId) return;
    const slot = this.slots.get(tabId);
    if (!slot) return;
    slot.last = null;
    this.closeSocket(slot);
    this.slots.delete(tabId);
    this.touch();
  }

  /** Clear the buffered messages of the active (or specified) tab's console. */
  clear(tabId?: string): void {
    const slot = this.slots.get(tabId ?? this.currentKey);
    if (!slot) return;
    this.resetSlot(slot);
  }

  private closeSocket(slot: StreamSlot): void {
    const socket = slot.ws;
    if (!socket) return;
    slot.ws = null;
    try {
      socket.send(JSON.stringify({ action: 'close' }));
    } catch {
      /* ignore */
    }
    try {
      socket.close();
    } catch {
      /* ignore */
    }
  }

  private closeAllSlots(): void {
    for (const slot of this.slots.values()) {
      slot.last = null;
      this.closeSocket(slot);
    }
    this.slots.clear();
  }

  private evictOldestActiveIfFull(excludeKey: string): void {
    const actives: StreamSlot[] = [];
    for (const [k, s] of this.slots) {
      if (k !== excludeKey && isSlotActive(s)) actives.push(s);
    }
    if (actives.length < MAX_OPEN_STREAMS) return;
    actives.sort((a, b) => a.openedAt - b.openedAt);
    const excess = actives.length - MAX_OPEN_STREAMS + 1;
    for (let i = 0; i < excess; i++) {
      const victim = actives[i];
      victim.last = null;
      this.closeSocket(victim);
      victim.status = 'closed';
      this.push(victim, {
        kind: 'closed',
        data: `Disconnected (limit of ${MAX_OPEN_STREAMS} concurrent streams reached)`,
      });
    }
  }

  private resetSlot(slot: StreamSlot): void {
    slot.ring = [];
    slot.head = 0;
    slot.bytes = 0;
    slot.pendingDrops = 0;
    slot.items = [];
    slot.dropped = 0;
    slot.pending.clear();
  }

  private fail(slot: StreamSlot, msg: string): void {
    slot.status = 'error';
    slot.error = msg;
    this.push(slot, { kind: 'error', data: msg });
    this.touch();
  }

  private async offerNewHostConfirm(slot: StreamSlot, last: LastConnect, message: string): Promise<void> {
    const host = /host '([^']*)'/.exec(message)?.[1] ?? '';
    if (!(await confirmNewHost(host))) return;
    // The person started, stopped, or closed this tab's stream meanwhile — don't revive it.
    if (this.slots.get(slot.tabId) !== slot || slot.last !== last) return;
    this.openRelay({ ...last, request: { ...last.request, confirm_new_host: true } });
  }

  private push(slot: StreamSlot, item: Omit<StreamItem, 't'>): void {
    const entry: StreamItem = { t: Date.now(), ...item, data: item.data.slice(0, 64 * 1024) };
    if (item.kind === 'event' || item.kind === 'message') entry.number = ++slot.sequence;
    if (entry.data.length < item.data.length) entry.clipped = true;
    slot.ring.push(entry);
    slot.bytes += entry.data.length;
    while (slot.ring.length - slot.head > 1 && (slot.ring.length - slot.head > 1000 || slot.bytes > 4 * 1024 * 1024)) {
      slot.bytes -= slot.ring[slot.head].data.length;
      slot.head++;
      slot.pendingDrops++;
    }
    // Compact once the dead prefix dominates (amortised O(1) per message).
    if (slot.head > 1024 && slot.head * 2 > slot.ring.length) {
      slot.ring = slot.ring.slice(slot.head);
      slot.head = 0;
    }
    this.scheduleFlush(slot);
  }

  private scheduleFlush(slot: StreamSlot): void {
    if (typeof requestAnimationFrame !== 'function') {
      this.flush(slot);
      return;
    }
    if (slot.flushQueued) return;
    slot.flushQueued = true;
    requestAnimationFrame(() => {
      slot.flushQueued = false;
      if (this.slots.get(slot.tabId) === slot) this.flush(slot);
    });
  }

  private flush(slot: StreamSlot): void {
    // Per-slot reactive update only: never bump global `rev`, so background
    // 60fps streams do not trigger reactive repaints in the active tab.
    slot.items = slot.ring.slice(slot.head);
    slot.lastNumber = slot.sequence;
    if (slot.pendingDrops) {
      slot.dropped += slot.pendingDrops;
      slot.pendingDrops = 0;
    }
  }

  private handle(slot: StreamSlot, msg: DaemonMsg): void {
    switch (msg.type) {
      case 'open':
        slot.status = 'open';
        this.push(slot, { kind: 'open', data: msg.detail ?? 'connected' });
        this.touch();
        break;
      case 'event': {
        const id = msg.id ?? '';
        let note: string | undefined;
        if (msg.id_reset) {
          slot.cursor = '';
          note = 'Event ID reset · resume unavailable';
        } else {
          if (slot.checkingResume || (slot.cursor && id && /^\d+$/.test(id))) note = continuity(slot.cursor, id);
          if (id) {
            slot.cursor = validResumeId(id) ? id : '';
            if (!slot.cursor) note = 'Invalid event ID · resume unavailable';
          }
        }
        slot.checkingResume = false;
        this.push(slot, {
          kind: 'event', event: msg.event?.slice(0, 256), data: msg.data ?? '',
          id: id.length <= 256 ? id : id.slice(0, 256) + '…', note,
        });
        break;
      }
      case 'message': {
        const data = msg.data ?? '';
        const reading = slot.field && msg.dir && !msg.binary
          ? correlate(slot.pending, slot.field, data, msg.dir, slot.sequence + 1, msg.elapsed_ms ?? Date.now())
          : {};
        this.push(slot, { kind: 'message', dir: msg.dir, data, binary: msg.binary, ...reading });
        break;
      }
      case 'error':
        slot.error = msg.message ?? 'error';
        slot.status = 'error';
        this.push(slot, { kind: 'error', data: msg.message ?? 'error' });
        this.touch();
        if (slot.error.includes('needs_confirm=new_host') && slot.last && !slot.last.request.confirm_new_host) {
          void this.offerNewHostConfirm(slot, slot.last, slot.error);
        }
        break;
      case 'closed':
        if (slot.status !== 'error') slot.status = 'closed';
        this.push(slot, { kind: 'closed', data: msg.detail ?? 'closed' });
        this.touch();
        break;
    }
  }
}

export const apiStream = new ApiStreamStore();
