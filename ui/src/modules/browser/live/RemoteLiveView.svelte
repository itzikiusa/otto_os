<script lang="ts">
  import { announce, focusAppContent } from '../../../lib/announce.svelte'; import { formatNumber } from '../../../lib/intlCache';
  // Remote live browser: daemon-owned Chromium streamed over WS /ws/browser/{tab_id}/live.
  // Pure logic lives in geometry.ts, keys.ts, throttle.ts, connection.ts, protocol.ts, approvalFlow.ts, approvalFacts.ts.
  // Keyboard model: a visually-hidden <textarea> is the focus sink so IME
  // composition, soft keyboards, and paste work. Click/Tab gives the page
  // keyboard focus; Esc hands it back (⇧Esc forwards Esc); Otto chords (⌘K…)
  // stay with Otto via window-capture in lib/keys.ts.
  import AgentChip from '../../../lib/components/AgentChip.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import { untrack } from 'svelte';
  import { copyText } from '../../../lib/clipboard';
  import Icon from '../../../lib/components/Icon.svelte';
  import RemoteLiveStatus from './RemoteLiveStatus.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import * as liveApi from '../../../lib/api/browserLive';
  import { browserLive } from '../../../lib/stores/browserLive.svelte';
  import { formatBytes } from '../../../lib/metric-format';
  import type { BrowserConsoleEntry, BrowserDevtoolsSnapshot, BrowserInspectedElement,
    BrowserLiveSession, BrowserNetworkEntry, BrowserTab, McpApproval } from '../../../lib/api/types';
  import ApprovalCard from './ApprovalCard.svelte';
  import type { ApprovalChoice } from './approvalFacts';
  import { classifyConnectError, fetchPendingApproval, submitApprovalDecision } from './approvalFlow';
  import { drawContainBitmap } from './canvasDraw';
  import PageDialogCard from './PageDialogCard.svelte';
  import { DEFAULT_EMULATION_STATE, emulatedViewport, toWireEmulation, type DeviceEmulationState } from './devicePresets';
  import { clientToPage, viewportChanged, viewportFor, watchDevicePixelRatio, type ViewportRequest } from './geometry';
  import { keyPayload, routeKey } from './keys';
  import { coalesce, mergeWheel, wheelPixels, type Clock, type WheelDelta } from './throttle';
  import { EMPTY_METER, INITIAL, isStale, latencySample, meterFps,
    meterFrame, meterLatency, reduce, type ConnEvent, type ConnState } from './connection';
  import { approvalWireMeta, blockedCopy, buttonName, closedReason, driverFor, encode, extractRecoverySnapshot, parseBinaryFrame,
    parseServer, safeCursor, type ApprovalWireMeta, type ClientMsg, type FrameHeader, type LiveViewState, type ServerMsg } from './protocol';
  import LiveEndedCard from './LiveEndedCard.svelte';
  import { identityScopeKey } from '../identityScope';
  import {
    acknowledgeRecoveredTab,
    isSafeRestoreUrl,
    makeFallbackCrashSnapshot,
    planTabRecovery,
    recoverDaemonLiveTab,
    upsertRecoverySnapshot,
    type TabRecoveryDecision,
    type TabRecoverySnapshot,
  } from '../recovery';
  import { makeSetGuardMsg } from './spaGuard';
  import { armFrameDeadline, clampToFit, FIRST_FRAME_DEADLINE_MS, watchOnScreen } from './liveHelpers';

  interface Props {
    tab: BrowserTab;
    /** The remote page navigated (link click, redirect, history). */
    onnav?: (url: string, title: string) => void;
    /** Connection + session state for the parent's toolbar. */
    onstate?: (s: LiveViewState) => void;
    /** ⌘L inside the page: focus Otto's address bar. */
    onfocusurl?: () => void;
    /** "Open in new tab" for a page's popup. */
    onnewtab?: (url: string) => void;
    /** "Switch to Reader" from the ended state. */
    onreader?: () => void;
    /** Emitted when a renderer crash produces a safe recovery snapshot (OT-23.03). */
    oncrashrecovery?: (snapshot: TabRecoverySnapshot) => void;
    emulation?: DeviceEmulationState;
    inspectorOpen?: boolean;
    inspectPicking?: boolean;
    onconsole?: (entry: BrowserConsoleEntry) => void;
    onnetwork?: (entry: BrowserNetworkEntry) => void;
    onsnapshot?: (snapshot: BrowserDevtoolsSnapshot) => void;
    oninspected?: (el: BrowserInspectedElement | null) => void;
  }
  let {
    tab, onnav, onstate, onfocusurl, onnewtab, onreader, oncrashrecovery,
    emulation = DEFAULT_EMULATION_STATE, inspectorOpen = false, inspectPicking = false,
    onconsole, onnetwork, onsnapshot, oninspected,
  }: Props = $props();

  const isMac = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
  const MOVE_INTERVAL_MS = 33; // ≈30 moves/s — the daemon coalesces further (≥ 8 ms)
  const RESIZE_DEBOUNCE_MS = 120;
  const PASTE_CAP = 100_000; // ws.md: paste ≤ 100 000 chars

  let surfaceEl = $state<HTMLDivElement | null>(null);
  let canvasEl = $state<HTMLCanvasElement | null>(null);
  let sinkEl = $state<HTMLTextAreaElement | null>(null);

  let conn = $state<ConnState>(INITIAL);
  let meter = $state.raw(EMPTY_METER);
  let now = $state(Date.now());
  /** Per-frame meter updates land here (plain — not reactive); the 1 s clock
   *  publishes them to `meter`, so a frame writes no reactive state. */
  let meterLive = EMPTY_METER;
  let session = $state.raw<BrowserLiveSession | null>(null);
  let cursor = $state('default');
  let kbdFocused = $state(false);
  /** Watch-only: this viewer lacks Edit (the daemon said `forbidden`). */
  let watchOnly = $state(false);
  /** This viewer took control FROM an agent — offer Hand back. */
  let tookOverFromAgent = $state(false);
  let banner = $state<{ tone: 'warn' | 'info'; text: string; action?: { label: string; run: () => void } } | null>(null);
  let pageDialog = $state<Extract<ServerMsg, { type: 'dialog' }> | null>(null);
  let approval = $state.raw<{ id: string; title: string; detail: McpApproval | null; resourceType: string | null; bodyPreview: string | null } | null>(null);
  let crashDecision = $state.raw<TabRecoveryDecision | null>(null);
  let deciding = $state(false);
  let decideError = $state('');
  let lastEmulationKey = '';
  let lastDevtoolsSent: boolean | null = null;
  /** Why a (re)connect failed, shown in the reconnecting banner. */
  let errorNote = $state('');
  /** Box of the surface in client px (kept by the ResizeObserver). */
  let box = $state({ width: 0, height: 0 });
  /** Size of the last decoded frame. */
  let imageSize = $state({ width: 0, height: 0 });
  let header: FrameHeader | null = null;
  /** Hidden tab / off-screen surface (frames held, not decoded); no frame painted by the first-frame deadline. */
  let paused = $state(false), stalled = $state(false);

  let sock: WebSocket | null = null;
  /** Bumped on every (re)connect: late events from an old socket are dropped. */
  let gen = 0;
  let bitmap: ImageBitmap | null = null;
  let lastViewport: ViewportRequest | null = null;
  /** The URL the remote last reported (or we last asked for): the tab.url
   *  watcher only sends `goto` when the address bar changed it. */
  let knownUrl = '';
  const downKeys = new Map<string, { key: string; code: string }>();
  let lastDown = { t: 0, x: 0, y: 0, button: -1, count: 0 };
  const held = new Set<number>(); // mouse buttons pressed on the surface, released even outside the picture

  const dispatch = (ev: ConnEvent) => (conn = reduce(conn, ev, Math.random()));
  /** Effects that only care about the status read this (a derived notifies
   *  only when the VALUE changes), not the whole `conn` object. */
  const connStatus = $derived(conn.status);
  const driver = $derived(session ? driverFor(session.controller, session.controller_user_id, auth.me?.id ?? null) : 'me');
  const stale = $derived(isStale(conn));
  const fps = $derived(meterFps(meter, now));
  const hasFrame = $derived(imageSize.width > 0);
  /** Input goes out only while live with a frame of THIS connection drawn (never
   *  against an old screenshot), while this viewer may drive, and no card waits. */
  const inputLive = $derived(conn.status === 'live' && conn.hasFrame && driver !== 'agent' && !watchOnly && !pageDialog);

  function send(msg: ClientMsg): void {
    if (sock && sock.readyState === WebSocket.OPEN) sock.send(encode(msg));
  }

  /** Send a user action (not a hover move): marks the start of a latency
   *  sample for the next frame. */
  function act(msg: ClientMsg): void {
    send(msg);
    dispatch({ type: 'input', at: Date.now() });
  }

  // ── connection ─────────────────────────────────────────────────────────

  function currentViewport(): ViewportRequest {
    const fixed = emulatedViewport(emulation);
    if (fixed) return fixed;
    let size = box;
    // Before the ResizeObserver's first callback (the session is opened on
    // mount), measure directly so the first frames already fit the pane.
    if (!(size.width > 0) && surfaceEl) {
      const r = surfaceEl.getBoundingClientRect();
      size = { width: r.width, height: r.height };
    }
    return viewportFor(size.width > 0 ? size : { width: 1280, height: 800 }, window.devicePixelRatio || 1);
  }

  function pushEmulation(force = false): void {
    if (conn.status !== 'live') return;
    const wire = toWireEmulation(emulation);
    const vp = currentViewport();
    const key = JSON.stringify({ vp, wire });
    if (!force && key === lastEmulationKey) return;
    lastEmulationKey = key;
    lastViewport = vp;
    send({ type: 'emulate', viewport: vp, emulation: wire });
  }
  export function clearDevtools(): void { send({ type: 'clear_devtools' }); }

  async function connect(t: BrowserTab, opts: { useRecovery?: boolean } = {}): Promise<boolean> {
    const mine = ++gen;
    pendingFrame = null; // an old connection's queued frame is never drawn/acked here
    dispatch({ type: 'connect' }); stalled = false;
    try {
      const vp = currentViewport();
      // When recovering from a crash, invoke `POST /browser/tabs/{id}/live/recover`
      // so the daemon opens the replacement session at the saved safe GET URL
      // without replaying any pending form submission (OT-23.03).
      let s: BrowserLiveSession;
      if (opts.useRecovery) {
        try {
          const recovered = await recoverDaemonLiveTab(t.id, { viewport: vp });
          s = recovered.session;
        } catch (recErr) {
          // If the daemon had no stored crash record (e.g. local-only fallback),
          // open explicitly at the validated safe GET URL if available, else surface the error.
          const safeUrl = crashDecision?.restore_url;
          if (safeUrl && isSafeRestoreUrl(safeUrl)) {
            s = await liveApi.openLive(t.id, { viewport: vp, url: safeUrl });
          } else {
            throw recErr;
          }
        }
      } else {
        // Opens the session, or re-attaches to this user's existing one.
        // The daemon uses the saved tab URL for a NEW session; sending an explicit
        // URL while re-attaching would discard form/scroll state on reconnect.
        s = await liveApi.openLive(t.id, { viewport: vp });
      }
      if (mine !== gen) return false;
      lastViewport = vp;
      session = s;
      knownUrl = s.url || t.url;
      if (opts.useRecovery) {
        // Acknowledge ONLY AFTER the safe recovery session opened successfully (OT-23.03).
        acknowledgeRecoveredTab(t.workspace_id, auth.me?.id ?? '', t.id);
        crashDecision = null;
        if (s.url) onnav?.(s.url, s.title || s.url);
      }
    } catch (e) {
      if (mine !== gen) return false;
      const err = classifyConnectError(e);
      if (err.kind === 'not_installed') {
        void browserLive.load();
        dispatch({ type: 'ended', reason: err.reason });
      } else if (err.kind === 'ended') {
        dispatch({ type: 'ended', reason: err.reason });
      } else {
        errorNote = err.note;
        dispatch({ type: 'close', code: 1006, reason: err.reason });
      }
      return false;
    }
    const s = liveApi.openLiveSocket(t.id);
    sock = s;
    s.onopen = () => {
      if (mine !== gen) return;
      errorNote = '';
      lastEmulationKey = '';
      lastDevtoolsSent = null;
      dispatch({ type: 'open' });
      if (paused) send({ type: 'visibility', visible: false }); // the daemon assumes a shown viewer
      // Apply active device emulation or sync panel viewport on open.
      if (emulation.enabled) {
        pushEmulation(true);
      } else {
        sendResize(true);
      }
      if (inspectorOpen) {
        lastDevtoolsSent = true;
        send({ type: 'devtools', enabled: true });
      }
    };
    s.onmessage = (ev) => {
      if (mine !== gen) return;
      if (typeof ev.data === 'string') {
        const msg = parseServer(ev.data);
        if (msg) onServer(msg);
      } else if (ev.data instanceof ArrayBuffer) {
        const f = parseBinaryFrame(ev.data);
        // Zero-copy Blob over the slice view (backing store is always ArrayBuffer).
        if (f) enqueueFrame(new Blob([f.bytes as Uint8Array<ArrayBuffer>], { type: f.header.mime || 'image/jpeg' }), f.header);
      }
    };
    s.onclose = (ev) => {
      if (mine !== gen) return;
      sock = null;
      pageDialog = null;
      releaseKeys();
      dispatch({ type: 'close', code: ev.code, reason: ev.reason });
    };
    return true;
  }

  function disconnect(): void {
    gen++;
    pendingFrame = null;
    pageDialog = null;
    moves.cancel();
    wheels.cancel();
    const s = sock;
    sock = null;
    if (s) {
      s.onclose = null;
      try {
        s.close(1000);
      } catch {
        /* already closing */
      }
    }
  }

  // (Re)connect whenever the tab OR `(workspace_id, user_id)` identity scope
  // changes; tear down on unmount so switching workspaces or users never leaks
  // authenticated live sessions, frames, or approvals (OT-23.02).
  const tabId = $derived(tab.id);
  const scopeKey = $derived(identityScopeKey(tab.workspace_id, auth.me?.id ?? null));
  $effect(() => {
    const id = tabId;
    const _scope = scopeKey;
    untrack(() => {
      conn = INITIAL;
      session = null;
      approval = null;
      crashDecision = null;
      pageDialog = null;
      banner = null;
      watchOnly = false;
      tookOverFromAgent = false;
      lastEmulationKey = '';
      lastDevtoolsSent = null;
      imageSize = { width: 0, height: 0 };
      bitmap?.close();
      bitmap = null;
      header = null;
      void connect(tab);
    });
    return () => { void id; void _scope; disconnect(); bitmap?.close(); bitmap = null; };
  });

  // Backoff: schedule the retry the reducer asked for.
  $effect(() => {
    if (conn.status !== 'reconnecting') return;
    const t = setTimeout(() => {
      dispatch({ type: 'retry' });
      untrack(() => void connect(tab));
    }, conn.retryInMs);
    return () => clearTimeout(t);
  });

  function retryNow(): void {
    const useRecovery = !!crashDecision || session?.state === 'crashed';
    disconnect(); conn = INITIAL;
    void connect(tab, { useRecovery });
  }

  /** Explicit crash-recovery reconnect callable from BrowserView / RecoveryBanner
   *  even when the crashed tab is already selected (OT-23.03). */
  export async function recover(): Promise<boolean> {
    disconnect();
    conn = INITIAL;
    return await connect(tab, { useRecovery: true });
  }

  // 1 s fps/latency readout clock; pauses while tab/window is hidden.
  $effect(() => {
    if (connStatus !== 'live') return;
    let tick: ReturnType<typeof setInterval> | null = null;
    const publish = (): void => { now = Date.now(); if (meter !== meterLive) meter = meterLive; };
    const sync = (): void => {
      const hidden = typeof document !== 'undefined' && document.hidden;
      if (hidden && tick) { clearInterval(tick); tick = null; }
      else if (!hidden && !tick) { publish(); tick = setInterval(publish, 1000); }
    };
    sync();
    document.addEventListener('visibilitychange', sync);
    return () => { document.removeEventListener('visibilitychange', sync); if (tick) clearInterval(tick); };
  });

  function onServer(msg: ServerMsg): void {
    switch (msg.type) {
      case 'state': {
        const prev = session;
        session = msg.session;
        if (prev?.controller === 'agent' && msg.session.controller === 'human' && msg.session.controller_user_id === auth.me?.id) {
          tookOverFromAgent = true;
        }
        if (msg.session.controller === 'agent') {
          tookOverFromAgent = false;
          releaseKeys();
        }
        if (msg.session.state === 'crashed' || msg.session.state === 'closed') {
          dispatch({ type: 'ended', reason: closedReason(msg.session.state) });
          disconnect();
          return;
        }
        applyNav(msg.session);
        break;
      }
      case 'cursor':
        cursor = safeCursor(msg.cursor);
        break;
      case 'clipboard':
        if (msg.text) void copyText(msg.text);
        break;
      case 'dialog':
        pageDialog = (msg.dialog_type as string) === 'closed' ? null : msg;
        break;
      case 'blocked':
        banner = { tone: 'warn', text: blockedCopy(msg.host) };
        break;
      case 'popup':
        banner = {
          tone: 'info',
          text: 'The page tried to open a new window.',
          action: onnewtab ? { label: 'Open in new tab', run: () => onnewtab?.(msg.url) } : undefined,
        };
        break;
      case 'download':
        if (msg.status === 'quarantined') {
          toasts.info(
            'Download saved to quarantine',
            `${msg.filename}${msg.bytes ? ` · ${formatBytes(msg.bytes)}` : ''} — kept on this Mac, never opened.`,
          );
        } else {
          toasts.warn('Download blocked', `${msg.filename} — downloads are turned off in Settings → Browser.`);
        }
        break;
      case 'approval':
        void onApproval(msg.approval_id, msg.status, msg.title, approvalWireMeta(msg));
        break;
      case 'console': onconsole?.(msg.entry); break;
      case 'network': onnetwork?.(msg.entry); break;
      case 'devtools_snapshot': onsnapshot?.(msg.snapshot); break;
      case 'inspected': oninspected?.(msg.element); break;
      case 'error':
        if (msg.code === 'forbidden') {
          watchOnly = true;
          releaseKeys();
        } else if (msg.code === 'nav_failed') {
          toasts.error("Couldn’t open the page", 'Check the address, then press Reload.');
        } else if (msg.code === 'engine_unavailable') {
          errorNote = msg.message;
        }
        // not_driver: the drive bar already says an agent is driving;
        // input_failed / bad_frame: transient, nothing for a person to do.
        break;
      case 'recovery_available': {
        const snap = extractRecoverySnapshot(msg);
        if (snap) { upsertRecoverySnapshot(snap); crashDecision = planTabRecovery(snap); oncrashrecovery?.(snap); }
        break;
      }
      case 'closed':
        if (msg.reason === 'crashed' && !crashDecision && isSafeRestoreUrl(knownUrl || tab.url)) {
          const snap = makeFallbackCrashSnapshot({ tabId: tab.id, workspaceId: tab.workspace_id, ownerId: auth.me?.id ?? '', url: knownUrl || tab.url, title: session?.title || tab.title, scrollX: header?.scroll_x, scrollY: header?.scroll_y });
          upsertRecoverySnapshot(snap); crashDecision = planTabRecovery(snap); oncrashrecovery?.(snap);
        }
        dispatch({ type: 'ended', reason: closedReason(msg.reason) });
        disconnect();
        break;
    }
  }

  function applyNav(s: BrowserLiveSession): void {
    if (s.url && s.url !== knownUrl) {
      knownUrl = s.url;
      onnav?.(s.url, s.title);
    } else if (s.title && s.title !== tab.title) {
      onnav?.(s.url || tab.url, s.title);
    }
  }

  // The address bar (parent) changed the tab's URL → navigate the remote.
  $effect(() => {
    const url = tab.url;
    if (connStatus !== 'live') return;
    untrack(() => {
      if (url && url !== knownUrl) {
        knownUrl = url;
        act({ type: 'nav', action: 'goto', url });
      }
    });
  });

  $effect(() => {
    onstate?.({ status: connStatus, session });
  });

  // Push device emulation overrides whenever emulation settings change while live.
  $effect(() => {
    void emulation;
    if (connStatus !== 'live') return;
    untrack(() => pushEmulation(false));
  });

  // Enable/disable opt-in DevTools Console + Network streaming when drawer toggles.
  $effect(() => {
    const want = inspectorOpen;
    if (connStatus !== 'live') return;
    if (lastDevtoolsSent === want) return;
    lastDevtoolsSent = want;
    untrack(() => send({ type: 'devtools', enabled: want }));
  });

  async function onApproval(id: string, status: 'pending' | 'approved' | 'denied', title: string, meta: ApprovalWireMeta): Promise<void> {
    if (status !== 'pending') {
      if (approval?.id === id) { approval = null; deciding = false; }
      return;
    }
    approval = { id, title, detail: null, resourceType: meta.resourceType, bodyPreview: meta.bodyPreview };
    decideError = '';
    const row = await fetchPendingApproval(id);
    if (row && approval?.id === id) approval = { id, title, detail: row, resourceType: meta.resourceType, bodyPreview: meta.bodyPreview };
  }

  async function decide(choice: ApprovalChoice, reason?: string | null): Promise<void> {
    const a = approval;
    if (!a || deciding) return;
    deciding = true;
    decideError = '';
    const at = { tab: tab.id, gen };
    const res = await submitApprovalDecision(a.id, choice, reason);
    deciding = false;
    if (tab.id !== at.tab || gen !== at.gen) return; // another tab/connection now: never take it over
    if (res.status === 'done') {
      if (choice === 'take_over') takeOver();
      if (approval?.id === a.id) approval = null;
    } else if (res.status === 'error') {
      decideError = res.error ?? '';
    }
  }

  function answerDialog(accept: boolean, promptText?: string): void {
    send({ type: 'dialog', accept, ...(promptText !== undefined ? { prompt_text: promptText } : {}) });
    pageDialog = null;
  }

  // ── frames ─────────────────────────────────────────────────────────────
  // Decode off the main thread (createImageBitmap) and keep only the LATEST
  // pending frame: if the viewer's machine falls behind, intermediate frames
  // are skipped rather than queued. The ack goes out after the frame is
  // DRAWN — that is what paces the daemon's screencast to this viewer.

  // Each pending frame carries the connection generation it arrived on: a
  // reconnect (`++gen`) must not let an old connection's frame be drawn and
  // its seq acked on the NEW socket (S18-304) — the daemon never sent that
  // seq on this connection and would mis-pace on it.
  let pendingFrame: { blob: Blob; header: FrameHeader; gen: number } | null = null;
  let decoding = false;

  function enqueueFrame(blob: Blob, h: FrameHeader): void {
    pendingFrame = { blob, header: h, gen };
    if (!decoding) void pump();
  }

  async function pump(): Promise<void> {
    decoding = true;
    while (pendingFrame && !paused) { // hidden: hold the latest frame un-acked until shown
      const f = pendingFrame;
      pendingFrame = null;
      if (f.gen !== gen) continue; // an old connection's frame: drop it
      try {
        const bmp = await createImageBitmap(f.blob);
        if (f.gen !== gen) {
          bmp.close();
          continue;
        }
        bitmap?.close();
        bitmap = bmp;
        header = f.header;
        if (imageSize.width !== bmp.width || imageSize.height !== bmp.height) {
          imageSize = { width: bmp.width, height: bmp.height };
        }
        draw();
        const at = Date.now();
        const lag = latencySample(conn, at);
        if (lag !== null) meterLive = meterLatency(meterLive, lag);
        dispatch({ type: 'frame', at });
        meterLive = meterFrame(meterLive, at);
      } catch {
        /* a corrupt frame: skip it, the next one repaints */
      }
      if (f.gen !== gen) continue; // never ack an old connection's seq on the new one
      send({ type: 'ack', seq: f.header.seq });
    }
    decoding = false;
  }

  function draw(): void {
    drawContainBitmap(canvasEl, bitmap, box);
  }

  // Off-screen (hidden tab, scrolled away, kept-alive hidden pane): stop decoding/acking and tell the daemon.
  $effect(() => { const el = surfaceEl; if (el) return watchOnScreen(el, (on) => { paused = !on; send({ type: 'visibility', visible: on }); if (on && !decoding) void pump(); }); });
  // An accepted socket that never paints gets a recoverable "stopped streaming" state.
  $effect(() => { if (!armFrameDeadline(connStatus, conn.hasFrame, paused)) return; const t = setTimeout(() => (stalled = true), FIRST_FRAME_DEADLINE_MS); return () => clearTimeout(t); });

  // Keep the canvas matched to the pane and the remote viewport matched to
  // the pane (debounced — a window drag fires dozens of sizes).
  let resizeTimer: ReturnType<typeof setTimeout> | null = null;
  function sendResize(force = false): void {
    const vp = currentViewport();
    if (!force && !viewportChanged(lastViewport, vp)) return;
    lastViewport = vp;
    send({ type: 'resize', ...vp });
  }

  // Cached bounding rect of `surfaceEl` (rAF-coalesced on resize/scroll) so pointermove never forces layout.
  let surfaceRect: { left: number; top: number; width: number; height: number } | null = null;
  $effect(() => {
    const el = surfaceEl;
    if (!el) { surfaceRect = null; return; }
    const measureRect = (): void => { const r = el.getBoundingClientRect(); surfaceRect = { left: r.left, top: r.top, width: r.width, height: r.height }; };
    let rectRaf = 0;
    const scheduleMeasure = (): void => { if (!rectRaf) rectRaf = requestAnimationFrame(() => { rectRaf = 0; measureRect(); }); };
    const ro = new ResizeObserver(() => {
      measureRect();
      if (surfaceRect) box = { width: surfaceRect.width, height: surfaceRect.height };
      draw();
      if (resizeTimer) clearTimeout(resizeTimer);
      resizeTimer = setTimeout(() => sendResize(), RESIZE_DEBOUNCE_MS);
    });
    ro.observe(el); measureRect();
    window.addEventListener('resize', scheduleMeasure);
    window.addEventListener('scroll', scheduleMeasure, { capture: true, passive: true });
    const stopDpr = watchDevicePixelRatio(() => { measureRect(); draw(); sendResize(); });
    return () => {
      if (rectRaf) cancelAnimationFrame(rectRaf);
      ro.disconnect(); window.removeEventListener('resize', scheduleMeasure);
      window.removeEventListener('scroll', scheduleMeasure, true);
      stopDpr(); if (resizeTimer) clearTimeout(resizeTimer); surfaceRect = null;
    };
  });

  // ── pointer input ───────────────────────────────────────────────────────

  const clock: Clock = {
    now: () => performance.now(),
    setTimeout: (fn, ms) => setTimeout(fn, ms),
    clearTimeout: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
  };
  const moves = coalesce<ClientMsg>(send, MOVE_INTERVAL_MS, clock);
  let wheelAcc: WheelDelta | null = null;
  const wheels = coalesce<null>(
    () => {
      const w = wheelAcc;
      wheelAcc = null;
      if (w) act({ type: 'mouse', action: 'wheel', x: w.x, y: w.y, delta_x: w.dx, delta_y: w.dy, modifiers: w.modifiers });
    },
    MOVE_INTERVAL_MS,
    clock,
  );

  function toPage(clientX: number, clientY: number): { x: number; y: number } | null {
    if (!surfaceEl || !header || !hasFrame) return null;
    if (!surfaceRect) {
      const r = surfaceEl.getBoundingClientRect();
      surfaceRect = { left: r.left, top: r.top, width: r.width, height: r.height };
    }
    return clientToPage({ x: clientX, y: clientY }, surfaceRect, imageSize, header);
  }
  /** A drag released over the letterbox still lifts the button, at the picture's nearest edge. */
  const edgePage = (e: PointerEvent) => { const c = surfaceRect && clampToFit({ x: e.clientX, y: e.clientY }, surfaceRect, imageSize); return c ? toPage(c.x, c.y) : null; };
  const releaseHeld = (e: PointerEvent): void => { const p = held.size ? edgePage(e) : null; if (p) for (const b of held) send({ type: 'mouse', action: 'up', ...p, button: buttonName(b), buttons: 0, click_count: 1, modifiers: 0 }); held.clear(); };

  function mods(e: MouseEvent | WheelEvent): number {
    return (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
  }

  function clickCount(e: PointerEvent): number {
    const t = performance.now();
    const near = Math.abs(e.clientX - lastDown.x) < 5 && Math.abs(e.clientY - lastDown.y) < 5;
    const count = near && e.button === lastDown.button && t - lastDown.t < 500 ? lastDown.count + 1 : 1;
    lastDown = { t, x: e.clientX, y: e.clientY, button: e.button, count };
    return count;
  }

  // Touch: tap = click; a one- or two-finger drag scrolls (wheel at the
  // gesture's centroid). Pinch and long-press are left alone.
  const touches = new Map<number, { x: number; y: number }>();
  let tap: { id: number; x: number; y: number; t: number; moved: boolean } | null = null;
  let lastCentroid: { x: number; y: number } | null = null;
  const centroid = () => {
    let x = 0;
    let y = 0;
    for (const p of touches.values()) {
      x += p.x;
      y += p.y;
    }
    return { x: x / touches.size, y: y / touches.size };
  };

  function onPointerDown(e: PointerEvent): void {
    if (inspectPicking && conn.status === 'live') {
      e.preventDefault();
      const p = toPage(e.clientX, e.clientY);
      if (p) send({ type: 'inspect', x: p.x, y: p.y });
      return;
    }
    if (!inputLive) return;
    if (e.pointerType === 'touch') {
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      tap = touches.size === 1 ? { id: e.pointerId, x: e.clientX, y: e.clientY, t: performance.now(), moved: false } : null;
      lastCentroid = centroid();
      surfaceEl?.setPointerCapture(e.pointerId);
      return;
    }
    e.preventDefault(); // keep focus in the sink, no text selection on Otto
    captureKeyboard();
    const p = toPage(e.clientX, e.clientY);
    if (!p) return;
    moves.flush();
    surfaceEl?.setPointerCapture(e.pointerId);
    act({ type: 'mouse', action: 'down', ...p, button: buttonName(e.button), buttons: e.buttons, click_count: clickCount(e), modifiers: mods(e) });
    held.add(e.button);
  }

  function onPointerMove(e: PointerEvent): void {
    if (!inputLive) return;
    if (e.pointerType === 'touch') {
      if (!touches.has(e.pointerId)) return;
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (tap && (Math.abs(e.clientX - tap.x) > 8 || Math.abs(e.clientY - tap.y) > 8)) tap.moved = true;
      if (tap && !tap.moved) return;
      const c = centroid();
      const p = toPage(c.x, c.y);
      if (lastCentroid && p) {
        wheelAcc = mergeWheel(wheelAcc, { ...p, dx: lastCentroid.x - c.x, dy: lastCentroid.y - c.y, modifiers: 0 });
        wheels.push(null);
      }
      lastCentroid = c;
      return;
    }
    const p = toPage(e.clientX, e.clientY);
    if (!p) return;
    moves.push({ type: 'mouse', action: 'move', ...p, button: 'none', buttons: e.buttons, modifiers: mods(e) });
  }

  function onPointerUp(e: PointerEvent): void {
    if (e.pointerType === 'touch') {
      touches.delete(e.pointerId);
      lastCentroid = touches.size ? centroid() : null;
      if (tap && tap.id === e.pointerId && !tap.moved && performance.now() - tap.t < 600 && inputLive) {
        const p = toPage(tap.x, tap.y);
        if (p) {
          send({ type: 'mouse', action: 'move', ...p, button: 'none', buttons: 0, modifiers: 0 });
          act({ type: 'mouse', action: 'down', ...p, button: 'left', buttons: 1, click_count: 1, modifiers: 0 });
          send({ type: 'mouse', action: 'up', ...p, button: 'left', buttons: 0, click_count: 1, modifiers: 0 });
        }
      }
      if (!touches.size) {
        tap = null;
        wheels.flush();
      }
      return;
    }
    if (!inputLive) return;
    const wasHeld = held.delete(e.button);
    const p = toPage(e.clientX, e.clientY) ?? (wasHeld ? edgePage(e) : null);
    if (!p) return;
    moves.flush();
    act({ type: 'mouse', action: 'up', ...p, button: buttonName(e.button), buttons: e.buttons, click_count: lastDown.count || 1, modifiers: mods(e) });
  }

  function onPointerCancel(e: PointerEvent): void {
    touches.delete(e.pointerId);
    if (!touches.size) {
      tap = null;
      lastCentroid = null;
    }
  }

  // The pointer surface is a picture of the remote screen, not a control of
  // its own — the accessible control is the keyboard sink inside it — so its
  // listeners are attached here rather than as element attributes. Wheel
  // must be non-passive anyway to stop the Otto page scrolling (Svelte
  // attaches `onwheel` passively). Right-click goes to the page, so the
  // viewer's own context menu is suppressed.
  $effect(() => {
    const el = surfaceEl;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (!inputLive) return;
      e.preventDefault();
      const p = toPage(e.clientX, e.clientY);
      if (!p) return;
      const h = header?.device_height ?? 800;
      wheelAcc = mergeWheel(wheelAcc, {
        ...p,
        dx: wheelPixels(e.deltaX, e.deltaMode, h),
        dy: wheelPixels(e.deltaY, e.deltaMode, h),
        modifiers: mods(e),
      });
      moves.flush();
      wheels.push(null);
    };
    const onContext = (e: MouseEvent) => e.preventDefault();
    el.addEventListener('wheel', onWheel, { passive: false });
    el.addEventListener('contextmenu', onContext);
    el.addEventListener('pointerdown', onPointerDown);
    el.addEventListener('pointermove', onPointerMove);
    el.addEventListener('pointerup', onPointerUp);
    el.addEventListener('pointercancel', onPointerCancel);
    el.addEventListener('lostpointercapture', releaseHeld);
    return () => {
      el.removeEventListener('wheel', onWheel);
      el.removeEventListener('contextmenu', onContext);
      el.removeEventListener('pointerdown', onPointerDown);
      el.removeEventListener('pointermove', onPointerMove);
      el.removeEventListener('pointerup', onPointerUp);
      el.removeEventListener('pointercancel', onPointerCancel);
      el.removeEventListener('lostpointercapture', releaseHeld);
    };
  });

  // ── keyboard ────────────────────────────────────────────────────────────

  function captureKeyboard(): void {
    if (!inputLive) return;
    sinkEl?.focus({ preventScroll: true });
  }

  /** Esc: give the keyboard back to Otto. Blurring keeps the sequential
   *  focus starting point on the sink, so Tab moves on to the next control. */
  function release(): void {
    sinkEl?.blur();
  }

  /** Key-up for everything still held (blur, lost control, disconnect) so
   *  the remote never sees a stuck modifier. */
  function releaseKeys(): void {
    for (const k of downKeys.values()) {
      send({ type: 'key', action: 'up', key: k.key, code: k.code, modifiers: 0 });
    }
    downKeys.clear();
  }

  function onSinkKeyDown(e: KeyboardEvent): void {
    switch (routeKey(e, isMac)) {
      case 'app':
      case 'ignore':
      case 'paste':
        return;
      case 'release':
        e.preventDefault();
        release();
        return;
      case 'url':
        e.preventDefault();
        onfocusurl?.();
        return;
      case 'reload':
        e.preventDefault();
        reload();
        return;
      case 'forward':
        e.preventDefault();
        e.stopPropagation();
        if (!inputLive) return;
        moves.flush();
        downKeys.set(e.code, { key: e.key, code: e.code });
        act({ type: 'key', action: 'down', ...keyPayload(e, 'down') });
    }
  }

  function onSinkKeyUp(e: KeyboardEvent): void {
    if (!downKeys.has(e.code)) return;
    e.preventDefault();
    downKeys.delete(e.code);
    send({ type: 'key', action: 'up', ...keyPayload(e, 'up') });
  }

  function onSinkInput(e: Event): void {
    const ie = e as InputEvent;
    if (ie.isComposing || !sinkEl) return;
    const v = sinkEl.value;
    sinkEl.value = '';
    if (v && inputLive) act({ type: 'text', text: v });
  }

  function onCompositionUpdate(e: CompositionEvent): void {
    if (!inputLive) return;
    const len = e.data.length;
    send({ type: 'ime', text: e.data, selection_start: len, selection_end: len });
  }

  function onCompositionEnd(e: CompositionEvent): void {
    if (sinkEl) sinkEl.value = '';
    if (e.data && inputLive) act({ type: 'text', text: e.data });
  }

  function onPaste(e: ClipboardEvent): void {
    e.preventDefault();
    if (!inputLive) return;
    let text = e.clipboardData?.getData('text/plain') ?? '';
    if (!text) return;
    if (text.length > PASTE_CAP) {
      text = text.slice(0, PASTE_CAP);
      toasts.warn('Paste shortened', `Only the first ${formatNumber(PASTE_CAP)} characters were sent to the page.`);
    }
    act({ type: 'paste', text });
  }

  // ── navigation / control (called by the parent's toolbar) ───────────────

  export function back(): void {
    act({ type: 'nav', action: 'back' });
  }
  export function forward(): void {
    act({ type: 'nav', action: 'forward' });
  }
  export function reload(): void {
    act({ type: 'nav', action: 'reload' });
  }
  export function stop(): void {
    send({ type: 'nav', action: 'stop' });
  }
  export function setGuard(enabled: boolean): boolean {
    if (!sock || sock.readyState !== WebSocket.OPEN) return false;
    send(makeSetGuardMsg(enabled));
    return true;
  }

  function takeOver(): void {
    tookOverFromAgent = session?.controller === 'agent' || tookOverFromAgent;
    send({ type: 'control', action: 'take_over' });
  }
  function handBack(): void {
    releaseKeys();
    release();
    tookOverFromAgent = false;
    send({ type: 'control', action: 'hand_back' });
  }

  const statusText = $derived.by(() => {
    switch (conn.status) {
      case 'idle':
      case 'connecting':
        return hasFrame ? 'Reconnecting…' : 'Starting the live browser…';
      case 'live':
        return session?.state === 'starting' ? 'Starting…' : 'Live';
      case 'reconnecting':
        return `Connection lost. Reconnecting (attempt ${conn.attempt})…`;
      case 'ended':
        return 'Live session ended';
    }
  });

  const engineLabel = $derived(
    session ? `${session.build === 'chrome' ? 'Chrome' : 'Headless shell'} ${session.version.split('.')[0]}` : '',
  );

  const isTouch = typeof matchMedia !== 'undefined' && matchMedia('(pointer: coarse)').matches; // ui-guards: allow — touch input hints, not a side surface
  // Each derived below is a STATE (not its ticking detail), so a reconnect
  // attempt counter or an fps tick never re-announces.
  const driveNote = $derived(
    driver === 'agent' ? 'An agent is driving this page. Its actions pause while you drive.'
    : tookOverFromAgent ? 'You have control. The agent is paused.'
    : watchOnly ? 'You’re watching. Driving this page needs Edit access to Browser in this workspace.'
    : '',
  );
  $effect(() => { if (driveNote) announce(driveNote); });
  const startingNote = $derived(!hasFrame && conn.status !== 'ended' && conn.status !== 'reconnecting' ? (conn.status === 'live' ? 'Loading the page…' : 'Starting the live browser…') : '');
  $effect(() => { if (startingNote) announce(startingNote); });
  const reconnecting = $derived(conn.status === 'reconnecting' || (conn.status === 'connecting' && hasFrame));
  // Connection loss interrupts (assertive); the attempt text is read once, at the edge.
  $effect(() => { if (reconnecting) announce(untrack(() => statusText), { assertive: true }); });
  const bannerText = $derived(banner?.text ?? '');
  $effect(() => { if (bannerText) announce(bannerText, { assertive: untrack(() => banner?.tone) !== 'info' }); });
  $effect(() => { if (conn.status === 'ended') announce(`The live session ended. ${untrack(() => conn.reason) || closedReason('closed')}`, { assertive: true }); });
</script>

<div class="rlv" data-testid="remote-live" data-status={conn.status}>
  {#if driver === 'agent'}
    <div class="drive-bar" data-testid="live-drive-bar">
      <Icon name="cursor" size={14} />
      <span class="who"><AgentChip title="An agent is driving this page" /> An agent is driving this page. Its actions pause while you drive.</span>
      <span class="grow"></span>
      <button class="btn small primary" onclick={takeOver} disabled={watchOnly}>Take over</button>
    </div>
  {:else if tookOverFromAgent}
    <div class="drive-bar mine" data-testid="live-drive-bar">
      <Icon name="user" size={14} />
      <span class="who">You have control. The agent is paused.</span>
      <span class="grow"></span>
      <button class="btn small" onclick={handBack}>Hand back</button>
    </div>
  {:else if watchOnly}
    <div class="drive-bar mine" data-testid="live-drive-bar">
      <Icon name="eye" size={14} />
      <span class="who">You’re watching. Driving this page needs Edit access to Browser in this workspace.</span>
    </div>
  {/if}
  <div class="stage">
  <div class="surface" class:stale class:kbd={kbdFocused} style:cursor={inspectPicking ? 'crosshair' : inputLive ? cursor : 'default'} bind:this={surfaceEl}>
    <canvas bind:this={canvasEl} aria-hidden="true"></canvas>

    <textarea dir="auto"
      class="sink"
      bind:this={sinkEl}
      aria-label={`Live page${session?.title ? `: ${session.title}` : ''}. Typing goes to the page; Escape gives the keyboard back to Otto.`}
      aria-roledescription="remote browser"
      autocapitalize="off"
      autocomplete="off"
      spellcheck="false"
      disabled={!inputLive}
      onkeydown={onSinkKeyDown}
      onkeyup={onSinkKeyUp}
      oninput={onSinkInput}
      oncompositionupdate={onCompositionUpdate}
      oncompositionend={onCompositionEnd}
      onpaste={onPaste}
      onfocus={() => (kbdFocused = true)}
      onblur={() => {
        kbdFocused = false;
        releaseKeys();
      }}
    ></textarea>
  </div>

  <RemoteLiveStatus live={conn.status === 'live'} {statusText} {engineLabel} viewers={session?.viewers ?? 0}
    {hasFrame} {fps} latencyMs={meter.latencyMs} {inspectPicking} {kbdFocused}
    showKeyboard={isTouch && inputLive} {captureKeyboard} />

  {#if stalled && !conn.hasFrame && conn.status === 'live'}
    <div class="center ended" data-testid="live-stalled">
      <EmptyState tone="error" icon="globe" title="The page stopped streaming" body="No picture arrived from the live browser." actionLabel="Retry" actionIcon="refresh" onaction={retryNow}
        >{#if onreader}<button class="btn ghost" onclick={onreader}>Switch to Reader</button>{/if}</EmptyState>
    </div>
  {:else if !hasFrame && conn.status !== 'ended' && conn.status !== 'reconnecting'}
    <div class="center">
      <Icon name="globe" size={16} />
      <span>{conn.status === 'live' ? 'Loading the page…' : 'Starting the live browser…'}</span>
    </div>
  {/if}

  {#if conn.status === 'reconnecting' || (conn.status === 'connecting' && hasFrame)}
    <div class="banner" data-testid="live-reconnecting">
      <Icon name="warning" size={14} />
      <span class="text">{statusText}</span>
      {#if errorNote}<span class="dim" title={errorNote}>{errorNote}</span>{/if}
      <button class="btn small" onclick={retryNow}>Reconnect now</button>
    </div>
  {:else if banner}
    <div class="banner" class:info={banner.tone === 'info'} data-testid="live-banner">
      <Icon name={banner.tone === 'info' ? 'info' : 'shield'} size={14} />
      <span class="text">{banner.text}</span>
      {#if banner.action}
        <button class="btn small" onclick={() => { banner?.action?.run(); banner = null; void focusAppContent(); }}>{banner.action.label}</button>
      {/if}
      <button class="icon-btn" onclick={() => { banner = null; void focusAppContent(); }} aria-label="Dismiss" title="Dismiss">
        <Icon name="x" size={12} />
      </button>
    </div>
  {/if}

  {#if conn.status === 'ended'}
    <LiveEndedCard reason={conn.reason} {crashDecision} onretry={retryNow} {onreader} />
  {/if}

  {#if approval || pageDialog}
    <div class="card-host">
      {#if approval}
        <ApprovalCard
          id={approval.id}
          title={approval.title}
          detail={approval.detail}
          resourceType={approval.resourceType}
          bodyPreview={approval.bodyPreview}
          profile={session?.profile ?? null}
          busy={deciding}
          error={decideError}
          ondecide={(c, reason) => void decide(c, reason)}
        />
      {:else if pageDialog}
        <PageDialogCard
          kind={pageDialog.dialog_type}
          message={pageDialog.message}
          defaultPrompt={pageDialog.default_prompt}
          url={pageDialog.url}
          canAnswer={driver !== 'agent' && !watchOnly}
          onanswer={answerDialog}
        />
      {/if}
    </div>
  {/if}
  </div>
</div>

<style>
  .rlv { position: relative; flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; background: var(--surface-2); }
  .drive-bar { display: flex; align-items: center; gap: 8px; min-height: 36px; padding: 4px 12px; border-bottom: 1px solid var(--border); background: var(--warning-soft); color: var(--text); font-size: var(--fs-s); }
  .drive-bar.mine { background: var(--info-soft); }
  .drive-bar .who { min-width: 0; }
  .drive-bar .who :global(.agent-chip) { margin-inline-end: 4px; }
  .grow { flex: 1; }
  /* Overlays are placed against the stage (below the drive bar, however it wraps). */
  .stage { position: relative; flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .surface { position: relative; flex: 1; min-height: 0; overflow: hidden; touch-action: none; user-select: none; -webkit-user-select: none; }
  /* Keyboard focus lives in the invisible sink: show it as an inset ring on
     the frame (an outset ring would be clipped by the pane). */
  .surface.kbd {
    box-shadow: inset 0 0 0 2px var(--accent-line-strong);
  }
  canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    display: block;
    transition: opacity var(--dur-fast) ease-out, filter var(--dur-fast) ease-out;
  }
  .surface.stale canvas {
    opacity: 0.55;
    filter: grayscale(0.6);
  }
  .sink {
    position: absolute;
    inset-inline-start: 0;
    top: 0;
    width: 1px;
    height: 1px;
    padding: 0;
    border: 0;
    opacity: 0;
    resize: none;
    overflow: hidden;
    pointer-events: none;
    /* 16px so iOS Safari doesn't zoom the page when the sink takes focus —
       the element is invisible, nothing is read at this size. */
    font-size: 16px; /* ui-guards: allow — iOS no-zoom size (invisible sink) */
  }
  .dim { color: var(--text-dim); }
  .center { position: absolute; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 8px; color: var(--text-dim); font-size: var(--fs-m); pointer-events: none; }
  .center.ended { pointer-events: auto; background: color-mix(in srgb, var(--bg) 88%, transparent); color: var(--text); text-align: center; padding: 16px; }
  .banner {
    position: absolute; inset-inline: 12px; top: 12px;
    display: flex; align-items: center; gap: 8px;
    padding-block: 6px; padding-inline: 10px 8px;
    border: 1px solid color-mix(in srgb, var(--warning) 35%, transparent);
    border-radius: var(--radius-m); background: var(--surface); color: var(--text); font-size: var(--fs-s);
  }
  .banner.info { border-color: color-mix(in srgb, var(--info) 35%, transparent); }
  .banner > :global(svg) { color: var(--warning); flex: none; }
  .banner.info > :global(svg) { color: var(--info); }
  .banner .text { flex: 1; min-width: 0; }
  .banner .dim { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .card-host {
    position: absolute; inset-inline-start: 16px; top: 16px; bottom: 44px;
    max-width: calc(100% - 32px); display: flex; align-items: flex-start; pointer-events: none;
  }
  .card-host > :global(*) { pointer-events: auto; }
  @media (max-width: 640px) {
    .card-host {
      inset-inline: 8px; top: 8px; bottom: 40px; max-width: none; align-items: flex-end;
    }
    .drive-bar { flex-wrap: wrap; }
  }
  @media (prefers-reduced-motion: reduce) { canvas { transition: none; } }
</style>
