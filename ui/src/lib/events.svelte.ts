// Events WS client (/ws/events) with auto-reconnect + exponential backoff.
// Feeds the workspace store (session statuses) and the toast store (notices).

import { api, getToken, resumeAltLoopback, suspendAltLoopback, wsConnect } from './api/client';
import { inLane } from './api/lane';
import { safeJsonParseResult } from './safeJson';
import { auth } from './stores/auth.svelte';
import { appLive, type LiveEvent } from './live';
import type { EventsResyncFrame, OttoEvent, UiHelloAckFrame } from './api/types';
import { ws } from './stores/workspace.svelte';
import { toasts } from './toast.svelte';
import { restartSummaryText } from './status';
import { resolveEmbeddedClientVersion, wsReliability, type ObservedWsFrame } from './wsReliability';
import { startViewMemorySamples } from './viewMemorySamples';
import { getBoundRemoteTransport } from './remoteTransportBinding';

/** localStorage key holding the boot id the restart toast was shown for. */
const RESTART_TOAST_KEY = 'otto_restart_toast_boot';
import { notifications } from './stores/notifications.svelte';
import { activity } from './stores/activity.svelte';
import { transcript } from './stores/transcript.svelte';

// Store routes live per feature in `events/routes/` (architecture-2-04), each
// with its own lazy loader; the loaders the reconnect / restart paths below
// also need are re-exported from there.
import {
  featureRoutes,
  databaseStore,
  personalAgentsStore,
  resyncAutomation,
  type EventRoutes,
} from './events/routes';
import { EventBurstCoalescer } from './events/coalesce';
import {
  handleUiFrame,
  helloFrame,
  onUiCapabilitiesChanged,
  presenceFrame,
  uiSocketClosed,
} from './uiCommands';

import {
  improvementBus, workflowRunBus, skillEvalBus, skillReviewBus, reviewBus, findingBus,
} from './events/runBuses.svelte';
export * from './events/runBuses.svelte';

import { budgetBus, canvasDocBus, canvasRefsBus, designBus, designAssistBus } from './events/buses.svelte';
export * from './events/buses.svelte';

// ---------------------------------------------------------------------------
// The route table: one typed handler per event type (architecture-2-04). The
// feature tables (events/routes/) own the store routes; the buses above route
// here. A type no table lists falls through to `ws.applyEvent` (a no-op for
// the liveEvents-only types) — `unit/eventRoutes.test.ts` holds that list.
// ---------------------------------------------------------------------------

const busRoutes: EventRoutes = {
  // Let the Self-Improvement pane refresh without waiting for its poll.
  improvement_updated: () => improvementBus.apply(),
  workflow_run_updated: (parsed) => {
    // Workflow execution progress: node-start / node-finish / approval
    // pause/resume / run complete. The Workflows page subscribes to
    // workflowRunBus and applies the change to the viewed run (in place when
    // the event carries the changed node, else a rev-guarded GET).
    workflowRunBus.apply(parsed);
    // Keep the "Running" sidebar list + nav count live — in place from the
    // event's progress fields; a full refetch only for runs the list doesn't
    // know yet (or events from an older daemon).
    ws.applyWorkflowRunEvent(parsed);
  },
  // Skill-Eval terminal notification (done/error/cancelled).
  skill_eval_updated: (parsed) => skillEvalBus.apply(parsed.workspace_id, parsed.run_id, parsed.status),
  // Skills Lab review advanced — refresh the matching review.
  skill_review_updated: (parsed) => skillReviewBus.apply(parsed.workspace_id, parsed.review_id, parsed.status),
  // Review panel: refresh the matching review + findings + merge-readiness on
  // the event instead of waiting for its visibility-gated poll.
  review_changed: (parsed) => reviewBus.apply(parsed.workspace_id, parsed.review_id, parsed.status),
  // Findings board: refetch the matching review's findings on every triage
  // action / transition (status changed).
  finding_updated: (parsed) =>
    findingBus.apply(parsed.workspace_id, parsed.review_id, parsed.status, '', null),
  // An agent-backed action (fix/verify/regression-test) spawned a live
  // session — let the board reflect the in-flight action.
  finding_action_started: (parsed) =>
    findingBus.apply(parsed.workspace_id, parsed.review_id, '', parsed.action, parsed.session_id),
  // Surface a budget cap crossing/recovery to any subscribed banner.
  budget_exceeded: (parsed) => budgetBus.apply(parsed.provider, parsed.spend_usd, parsed.cap_usd, parsed.direction, parsed.workspace_id),
  // Live canvas edits: the open Canvas editor re-renders the matching scene.
  canvas_updated: (parsed) => canvasDocBus.apply(parsed.scene_id, parsed.doc),
  // A scene was attached/detached to a session — the session's Canvas panel
  // refetches when its session id matches.
  canvas_refs_changed: (parsed) => canvasRefsBus.apply(parsed.session_id),
  // Design Hall graph: the lobby, the open artifact, its Links panel and the
  // learning log each re-fetch what the event touches.
  design_artifact_updated: (parsed) => designBus.apply(parsed),
  design_link_updated: (parsed) => designBus.apply(parsed),
  design_learning_update: (parsed) => designBus.apply(parsed),
  // Design assist: the Otto panel's turn states + the variants tray.
  design_assist_updated: (parsed) => designAssistBus.apply(parsed),
  design_variants_ready: (parsed) => designAssistBus.apply(parsed),
};

/** Every routed event type → its handler. */
export const eventRoutes: EventRoutes = { ...featureRoutes, ...busRoutes };

/** Route one event to its store / bus (after the generic `liveEvents`). */
function dispatchEvent(ev: OttoEvent, rawBytes?: number): void {
  // Own keys only: an unknown type must never resolve to an Object.prototype
  // member (`toString`, `constructor`…) and get called as a handler.
  const route = Object.hasOwn(eventRoutes, ev.type)
    ? (eventRoutes[ev.type] as (e: OttoEvent, rawBytes?: number) => void)
    : undefined;
  if (route) route(ev, rawBytes);
  else ws.applyEvent(ev);
}

export type EventsState = 'connecting' | 'connected' | 'offline';

/** Generic subscription registry over this window's `/ws/events` stream
 *  (TRANSPORT_PLAN stage 2; `appLive` from lib/live.ts, fed here):
 *  `liveEvents.on(types, fn)` next to the
 *  hard-coded store dispatch below, plus `onResync` (reconnect / lag) and
 *  `onConnection`. `liveQuery` (lib/live.ts) uses it as its default source, so
 *  a new event-fed view never has to be added to `resyncAfterReconnect`. */
export const liveEvents = appLive;

/** Event types whose handler failure was already reported this page life. */
const reportedHandlerErrors = new Set<string>();

/** A WS event handler threw: console + one `/client/errors` report per type. */
function reportHandlerError(type: unknown, e: unknown): void {
  const kind = typeof type === 'string' ? type : 'unknown';
  console.error('[otto] /ws/events handler for "%s" failed', kind, e);
  if (reportedHandlerErrors.has(kind)) return;
  reportedHandlerErrors.add(kind);
  const err = e as { message?: unknown; stack?: unknown } | null;
  void api.bg
    .post('/client/errors', {
      kind: 'ws_event_handler',
      message: `${kind}: ${String(err?.message ?? e)}`.slice(0, 2000),
      stack: String(err?.stack ?? '').slice(0, 4000),
      route: typeof location !== 'undefined' ? location.hash : '',
      action: 'none',
    })
    .catch(() => {});
}

const RECONNECT_STEPS_MS = [250, 250, 350, 500, 750, 1000, 1500, 2000, 4000, 8000, 15000, 30000] as const;
const DEFERRED_RESYNC_MS = 350;

class EventsClient {
  state: EventsState = $state('offline');

  private sock: WebSocket | null = null;
  private reconnectAttempt = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private deferredResyncTimer: ReturnType<typeof setTimeout> | null = null;
  private stopped = false;
  // True once any connection has opened — distinguishes a RE-connect (which
  // must resync event-driven stores; events were lost) from the first connect.
  private everConnected = false;
  // Pending `resync` frame (server lagged → dropped events for this socket).
  // Trailing-debounced so a burst of lag frames costs one refetch.
  private lagResyncTimer: ReturnType<typeof setTimeout> | null = null;
  // Agent UI control (ws.md §2): this socket is no longer receive-only — it
  // introduces the document (`hello`) and keeps the daemon's picture of it
  // current (`presence`, debounced), so an agent's `ui_command` reaches the
  // pane the user can see. Listeners live for the client's lifetime.
  private presenceTimer: ReturnType<typeof setTimeout> | null = null;
  private presenceWired = false;
  private lastPresence = '';
  private lastQuickPresence = '';
  // A hidden document can owe a full resync or just its delayed second batch.
  private pendingHiddenResync: (() => void) | null = null;
  // Per-animation-frame coalescing buffer for bursty state-overwrite events
  // (status / canvas) and high-frequency `trail_appended` tool-call batches.
  private coalescer = new EventBurstCoalescer({
    onOverwrite: ({ parsed, rawBytes }) => {
      try {
        liveEvents.dispatch(parsed as unknown as LiveEvent);
        dispatchEvent(parsed, rawBytes);
      } catch (e) {
        reportHandlerError((parsed as { type?: unknown } | null)?.type, e);
      }
    },
    onTrailBatch: (entries) => {
      for (let i = 0; i < entries.length; i++) {
        try {
          liveEvents.dispatch(entries[i].parsed as unknown as LiveEvent);
        } catch (e) {
          reportHandlerError('trail_appended', e);
        }
      }
      try {
        activity.applyTrailBatch(entries.map((e) => e.parsed));
      } catch (e) {
        reportHandlerError('trail_appended', e);
      }
    },
  });
  // The bearer the open socket authenticated with. The daemon binds the
  // identity at upgrade, so after impersonate / stop-impersonating / a
  // re-login the socket kept streaming the OLD user's events until it
  // happened to drop — reconnect as soon as the stored token changes.
  private socketToken: string | null = null;
  private authWired = false;
  // Set when the token changed (S13-02): the next socket open resets the
  // identity-scoped caches and resyncs every store, instead of the plain
  // first-connect path that left the previous identity's notices, needs-you
  // items, activity and proof packs on screen.
  private identityPending = false;

  private quickPresenceKey(): string {
    const hash = typeof location !== 'undefined' ? location.hash : '';
    const focused = typeof document !== 'undefined' && typeof document.hasFocus === 'function' ? document.hasFocus() : false;
    const visible = typeof document !== 'undefined' ? !document.hidden : true;
    return `${hash}|${focused}|${visible}`;
  }

  private clearBurstQueue(): void {
    this.coalescer.clear();
  }

  /** Send a client frame on the open socket (dropped while disconnected —
   *  the next `hello` carries the current state anyway). Enforces verified
   *  target machine identity when a remote computer is bound (OT-36.02). */
  private sendFrame(frame: object): void {
    if (this.sock?.readyState !== WebSocket.OPEN) return;
    try {
      const transport = typeof getBoundRemoteTransport === 'function' ? getBoundRemoteTransport() : null;
      const outgoing = transport && (transport.guard.activeIdentity || transport.guard.requiresReselection)
        ? transport.prepareWsSend(frame as Record<string, unknown>)
        : frame;
      this.sock.send(JSON.stringify(outgoing));
    } catch {
      /* blocked by machine identity mismatch or closing */
    }
  }

  /** Request a fresh live diagnostics snapshot over `/ws/events` (OT-38.21..28). */
  requestDiagnosticsSnapshot(): void {
    this.sendFrame({ type: 'diagnostics_snapshot' });
  }

  private stopViewSamples?: () => void;

  private sendHello(): void {
    const hello = helloFrame();
    this.lastPresence = JSON.stringify({ r: hello.route, f: hello.focused, v: hello.visible });
    this.lastQuickPresence = this.quickPresenceKey();
    this.sendFrame(hello);
  }

  /** Route / focus / visibility changed: one `presence` 250 ms later, and only
   *  when something the daemon ranks by actually changed. */
  private schedulePresence = (): void => {
    const quick = this.quickPresenceKey();
    if (quick === this.lastQuickPresence) return;
    this.lastQuickPresence = quick;
    if (this.presenceTimer) clearTimeout(this.presenceTimer);
    this.presenceTimer = setTimeout(() => {
      this.presenceTimer = null;
      const p = presenceFrame();
      const sig = JSON.stringify({ r: p.route, f: p.focused, v: p.visible });
      if (sig === this.lastPresence) return;
      this.lastPresence = sig;
      this.sendFrame(p);
    }, 250);
  };

  private wirePresence(): void {
    if (this.presenceWired || typeof window === 'undefined') return;
    this.presenceWired = true;
    const onWake = () => {
      this.schedulePresence();
      if (!this.stopped && !document.hidden) {
        if (!this.sock || this.sock.readyState !== WebSocket.OPEN) {
          this.reconnectNow();
        } else if (this.pendingHiddenResync) this.resyncWhenVisible(this.pendingHiddenResync);
      }
    };
    window.addEventListener('hashchange', this.schedulePresence);
    window.addEventListener('focus', this.schedulePresence);
    window.addEventListener('blur', this.schedulePresence);
    window.addEventListener('online', onWake);
    // Focus moving between this document and the side pane's iframe.
    document.addEventListener('focusin', this.schedulePresence);
    document.addEventListener('visibilitychange', onWake);
    // A module that registers its handlers late: re-introduce the document.
    let t: ReturnType<typeof setTimeout> | null = null;
    onUiCapabilitiesChanged(() => {
      if (t) clearTimeout(t);
      t = setTimeout(() => this.sendHello(), 100);
    });
  }

  private wireAuth(): void {
    if (this.authWired || typeof window === 'undefined') return;
    this.authWired = true;
    window.addEventListener('otto:auth-changed', () => this.onAuthChanged());
    window.addEventListener('otto:daemon-ready', () => {
      if (!this.stopped && this.state !== 'connected') this.reconnectNow();
    });
  }

  /** Stored token changed (login/logout/impersonation): drop the old-identity
   *  socket and connect fresh for the new identity. */
  private onAuthChanged(): void {
    if (this.stopped || getToken() === this.socketToken) return;
    this.everConnected = false;
    budgetBus.dismissed = budgetBus.tick;
    this.identityPending = true;
    wsReliability?.resetCursor?.();
    if (this.sock === null) return;
    if (this.state === 'connecting') this.state = 'offline';
    this.reconnectNow();
  }

  start(): void {
    this.stopped = false;
    this.wireAuth();
    this.connect();
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) { clearTimeout(this.timer); this.timer = null; }
    if (this.deferredResyncTimer) { clearTimeout(this.deferredResyncTimer); this.deferredResyncTimer = null; }
    if (this.lagResyncTimer) { clearTimeout(this.lagResyncTimer); this.lagResyncTimer = null; }
    if (this.presenceTimer) { clearTimeout(this.presenceTimer); this.presenceTimer = null; }
    this.pendingHiddenResync = null;
    this.clearBurstQueue();
    uiSocketClosed();
    // Detach first (S13-08) so a quick stop→start never opens a second socket.
    this.detach(this.sock);
    this.sock?.close();
    this.sock = null;
    this.state = 'offline';
    liveEvents.setConnected(false);
  }

  private detach(sock: WebSocket | null): void {
    this.stopViewSamples?.();
    this.stopViewSamples = undefined;
    if (!sock) return;
    sock.onopen = sock.onmessage = sock.onclose = sock.onerror = null;
  }

  /** Force an immediate reconnect: cancel backoff, drop the current socket,
   *  reset backoff, and connect now. No-op while a fresh handshake is in flight. */
  reconnectNow(): void {
    if (this.stopped) this.stopped = false;
    if (this.state === 'connecting' && this.sock && this.sock.readyState < 2) return;
    if (this.timer) { clearTimeout(this.timer); this.timer = null; }
    this.reconnectAttempt = 0;
    if (this.sock) { this.detach(this.sock); this.sock.close(); }
    this.sock = null;
    uiSocketClosed();
    this.connect();
  }

  /** Refetch shell stores after a missed-event gap (bg lane, TRANSPORT_PLAN §4). */
  private resyncAfterReconnect(immediateBg = false): void {
    // A newer gap supersedes even a second batch that hasn't fired yet.
    if (this.deferredResyncTimer) { clearTimeout(this.deferredResyncTimer); this.deferredResyncTimer = null; }
    this.resyncWhenVisible(() => this.resyncStores(immediateBg));
  }

  private resyncWhenVisible(read: () => void): void {
    if (typeof document !== 'undefined' && document.hidden) {
      this.pendingHiddenResync = read;
      return;
    }
    this.pendingHiddenResync = null;
    inLane('bg', read);
  }

  private resyncForIdentity(): void {
    notifications.resetForIdentity();
    activity.reset();
    this.resyncAfterReconnect(true);
  }

  private restoredSessionIds(): string[] {
    const ids: string[] = [];
    if (typeof ws.activeSessionId === 'string' && ws.activeSessionId) {
      ids.push(ws.activeSessionId);
    }
    if (Array.isArray(ws.otherWsSessions)) {
      for (const s of ws.otherWsSessions) {
        if (s && typeof s.id === 'string' && s.id && !ids.includes(s.id)) {
          ids.push(s.id);
        }
      }
    }
    return ids.slice(0, 64);
  }

  /** Wait for any visible restored session's transcript snapshot to finish
   *  loading (or surface an error) before reporting reconnect completion (OT-38.21). */
  private async awaitVisibleTranscriptRestore(sessionIds: readonly string[], timeoutMs = 10_000): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    const watched = sessionIds
      .map((id) => transcript.peek?.(id))
      .filter((c): c is NonNullable<typeof c> => Boolean(c));
    if (watched.length === 0) return;
    while (Date.now() < deadline) {
      if (this.stopped) throw new Error('Events client stopped during reconnect');
      const errored = watched.find((c) => typeof c.error === 'string' && c.error.trim().length > 0);
      if (errored?.error) throw new Error(errored.error);
      if (watched.every((c) => !c.loading)) return;
      await new Promise((r) => setTimeout(r, 25));
    }
    throw new Error('Timed out restoring visible transcripts');
  }

  private resyncStores(immediateBg = false): void {
    // Active interactive state FIRST so the user's open screen gets 100% of
    // loopback sockets and daemon CPU immediately after restart.
    const restoredIds = this.restoredSessionIds();
    const socket = this.sock;
    const sessionsRefreshed = Promise.resolve(ws.refreshSessions?.());
    liveEvents.resync();
    transcript.resyncVisible();
    // OT-38.21: Await BOTH session list AND visible transcript snapshot recovery
    // without swallowing rejections. Distinguish failed reconnects from completed
    // ones so bogus fast completions are never reported.
    void Promise.all([
      sessionsRefreshed,
      this.awaitVisibleTranscriptRestore(restoredIds),
    ]).then(
      () => {
        if (this.stopped || socket !== this.sock || this.state !== 'connected') return;
        const done = wsReliability?.completeReconnect?.();
        if (done) this.sendFrame(done);
      },
      (err) => {
        if (this.stopped || socket !== this.sock) return;
        const reason = err instanceof Error ? err.message : String(err);
        wsReliability?.failReconnect?.(reason);
      },
    );
    const resyncBackground = () => {
      if (this.stopped) return;
      void activity.resync();
      if (ws.currentId) void activity.loadSummary(ws.currentId);
      designBus.resync();
      designAssistBus.resync();
      void ws.refreshActiveWorkflowRuns();
      void ws.refreshOtherSessions();
      void notifications.load();
      personalAgentsStore.peek()?.resyncRooms();
      resyncAutomation(ws.currentId);
    };
    if (immediateBg) resyncBackground();
    else {
      this.deferredResyncTimer = setTimeout(() => {
        this.deferredResyncTimer = null;
        this.resyncWhenVisible(resyncBackground);
      }, DEFERRED_RESYNC_MS);
    }
  }

  /** The daemon's boot id from `hello_ack`: a different one than before
   *  means it restarted — re-read /meta so the alias host (and the rest of
   *  `auth.meta`) reflects the NEW daemon (r3-04-01 / r3-10-09). Reactive: the status bar re-reads the posture on it. */
  bootId = $state<string | null>(null);
  private noteBoot(boot: string | undefined, restore?: UiHelloAckFrame['boot_restore']): void {
    if (!boot) return;
    const trackerChanged = wsReliability?.noteBootId?.(boot) ?? false;
    const changed = trackerChanged || (this.bootId !== null && this.bootId !== boot);
    this.bootId = boot;
    if (!changed) return;
    // OT-38.25: Boot generation changed — cursor was reset to 0 by noteBootId;
    // trigger immediate snapshot resync before accepting fresh 1..N sequence IDs.
    this.resyncAfterReconnect(true);
    void auth.refreshMeta();
    // Every DB pool/tunnel died with the old daemon: mark open connections
    // stale and re-warm them (selected first) instead of showing "ready".
    // Only a document that loaded the DB store has connections to re-warm.
    databaseStore.peek()?.onDaemonRestart();
    // "Otto restarted — N kept running · M suspended" (A4), once per boot id
    // across every window (the key is shared; storage may be unavailable).
    const text = restartSummaryText(restore);
    if (!text) return;
    try {
      if (localStorage.getItem(RESTART_TOAST_KEY) === boot) return;
      localStorage.setItem(RESTART_TOAST_KEY, boot);
    } catch {
      /* storage blocked: this window still says it once */
    }
    toasts.info('Otto restarted', text);
  }

  private scheduleLagResync(): void {
    if (this.lagResyncTimer) clearTimeout(this.lagResyncTimer);
    this.lagResyncTimer = setTimeout(() => {
      this.lagResyncTimer = null;
      this.resyncAfterReconnect();
    }, 500);
  }

  private connect(): void {
    if (this.stopped) return;
    this.wirePresence();
    this.state = 'connecting';
    // The bearer THIS socket authenticated with (its 4401 is about that one).
    let sockToken: string | null = null;
    try {
      // Bearer token travels in Sec-WebSocket-Protocol, not the URL query.
      this.socketToken = getToken();
      sockToken = this.socketToken;
      // OT-38.10: Send this web build's own independent client version (NEVER
      // `auth.meta.version`, which comes from the connected daemon and would mask skew).
      if (typeof resolveEmbeddedClientVersion === 'function') {
        wsReliability?.setClientVersion?.(resolveEmbeddedClientVersion());
      }
      const restored = this.everConnected ? this.restoredSessionIds() : [];
      if (this.everConnected) wsReliability?.beginReconnect?.(restored);
      const qs = wsReliability?.buildHandshakeQuery?.(restored);
      const path = typeof qs === 'string' && qs.length > 0 ? `/ws/events?${qs}` : '/ws/events';
      this.sock = wsConnect(path);
    } catch {
      this.scheduleReconnect();
      return;
    }
    this.sock.onopen = () => {
      // Events that fired while the socket was down are gone for good — on a
      // RE-connect (daemon restart, sleep/wake, network blip) resync the
      // event-driven stores so boards/counts don't stay frozen at the last
      // delivered event. First connect skips it: pages load their own data.
      const reconnected = this.everConnected;
      this.everConnected = true;
      this.state = 'connected';
      this.reconnectAttempt = 0;
      liveEvents.setConnected(true);
      this.sendHello();
      this.stopViewSamples?.();
      this.stopViewSamples = startViewMemorySamples('main', (frame) => this.sendFrame(frame));
      // The daemon answers again: probe the alias host now (it was suspended
      // on close) and wake every open terminal, runtime thread, and live panel
      // immediately. A RESTARTED daemon is re-read from /meta on `hello_ack`.
      if (reconnected) {
        resumeAltLoopback();
        if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function' && typeof Event === 'function') {
          window.dispatchEvent(new Event('otto:daemon-ready'));
        }
      }
      const identityChanged = this.identityPending;
      this.identityPending = false;
      if (identityChanged) this.resyncForIdentity();
      else if (reconnected) this.resyncAfterReconnect();
    };
    this.sock.onmessage = (ev: MessageEvent) => {
      if (typeof ev.data !== 'string') return;
      const parsed = safeJsonParseResult(typeof ev.data === 'string' ? ev.data : null);
      if (!parsed.ok) return; // malformed frame — ignore
      const data = parsed.value;
      try {
        // Track monotonic `bus_seq` cursor, deduplicate replayed vs live frames,
        // capture `version_mismatch` notices, and advance cursor on `resync`
        // (`latest_bus_seq`) (OT-38.10, OT-38.21, OT-38.25).
        const reliabilityAction =
          data && typeof data === 'object'
            ? wsReliability?.observeFrame?.(data as ObservedWsFrame)
            : undefined;
        if (reliabilityAction?.kind === 'duplicate') return;
        if (reliabilityAction?.kind === 'version_mismatch') {
          if (reliabilityAction.mismatch.severity === 'breaking') {
            toasts.error?.('Web client version mismatch', `${reliabilityAction.mismatch.detail} ${reliabilityAction.mismatch.action}`);
          } else {
            toasts.info?.('Web client out of sync', `${reliabilityAction.mismatch.detail} ${reliabilityAction.mismatch.action}`);
          }
          return;
        }
        if (reliabilityAction?.kind === 'reconnect_timing' || reliabilityAction?.kind === 'diagnostics_snapshot') return;
        // Per-connection `resync` (ws.md): the daemon's bounded bus dropped
        // events for this socket — refetch like after a reconnect.
        if (
          reliabilityAction?.kind === 'resync' ||
          (data as Partial<EventsResyncFrame> | null)?.type === 'resync'
        ) {
          this.scheduleLagResync();
          return;
        }
        if ((data as Partial<UiHelloAckFrame> | null)?.type === 'hello_ack') {
          this.noteBoot((data as UiHelloAckFrame).boot_id, (data as UiHelloAckFrame).boot_restore);
        }
        // Per-connection UI-control frames (hello_ack / ui_command /
        // ui_command_cancel) never reach the event stores.
        if (handleUiFrame(data)) return;
        const parsed = data as OttoEvent;
        // Coalesce bursty status/canvas and `trail_appended` events to once per
        // animation frame when visible; other ordered events flush pending frames
        // first so causal ordering is preserved.
        if (this.coalescer.enqueue(parsed, ev.data.length)) return;
        if (this.coalescer.hasPending) this.coalescer.flush();
        // Generic subscribers first (liveQuery views), then the store route.
        liveEvents.dispatch(parsed as unknown as LiveEvent);
        dispatchEvent(parsed, ev.data.length);
      } catch (e) {
        // A store handler threw (S13-06): this used to vanish with the
        // "malformed frame" catch, hiding contract drift (a field the TS
        // union calls required, missing on the wire). Log it, and report it
        // once per event type to the daemon log.
        reportHandlerError((data as { type?: unknown } | null)?.type, e);
      }
    };
    this.sock.onclose = (ev?: CloseEvent) => {
      this.stopViewSamples?.();
      this.stopViewSamples = undefined;
      this.state = 'offline';
      liveEvents.setConnected(false);
      // 4401 = the daemon re-validated this socket's credential and it no
      // longer verifies (logout elsewhere, "revoke all", expired
      // impersonation — ws.md). Hand it to the 401 path WITH this socket's
      // token (S13-302): an expired impersonation falls back to the admin's
      // session; any other rejected token lands on sign-in. A plain re-boot
      // signed the admin out instead.
      if (ev?.code === 4401) {
        if (sockToken && auth.phase === 'ready') void auth.handleUnauthorized(sockToken);
        else void auth.boot(true);
      }
      // The daemon may be restarting, and the next one may not hold the
      // alias: stop using it until the socket is back (resume / re-arm).
      suspendAltLoopback();
      uiSocketClosed();
      this.scheduleReconnect();
    };
    this.sock.onerror = () => {
      this.sock?.close();
    };
  }

  // A hidden main window still delivers native alerts and menu-bar counts.
  // Defer the refresh reads separately so live delivery can resume at once.
  private scheduleReconnect(): void {
    if (this.stopped) return;
    if (this.timer) clearTimeout(this.timer);
    const step = RECONNECT_STEPS_MS[Math.min(this.reconnectAttempt, RECONNECT_STEPS_MS.length - 1)];
    this.reconnectAttempt += 1;
    // ±25% reconnect jitter to avoid simultaneous reconnect storms across tabs/windows.
    const delay = Math.round(step * (0.75 + Math.random() * 0.5));
    this.timer = setTimeout(() => this.connect(), delay);
  }
}

export const events = new EventsClient();
