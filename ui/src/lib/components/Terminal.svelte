<script module lang="ts">
  // ── GPU renderer budget (shared by every Terminal in this window) ─────────
  import { MAX_WEBGL_TERMINALS, softwareRendering, gpuSlots, FORCE_DOM_RENDERER, watchTerminalFonts } from './termRenderer';
  export { MAX_WEBGL_TERMINALS };
  let softwareGpu: boolean | undefined;
  const gpuLimit = () => gpuSlots(softwareGpu, gpuClients.size);
  let liveWebgl = 0;
  // ── GPU slot arbitration (review 01 L4) ───────────────────────────────────
  // Every mounted Terminal registers here: a freed slot goes to the most
  // recently focused terminal still waiting for one, and focusing a DOM-
  // rendered pane while the budget is full takes the slot of the least
  // recently focused GPU terminal.
  interface GpuClient {
    lastFocus: number;
    hasGpu(): boolean;
    /** Wants the GPU, has none, and is not backing off a context loss. */
    waiting(): boolean;
    yieldGpu(): void;
    tryGpu(): void;
  }
  const gpuClients = new Set<GpuClient>();
  let gpuGrantQueued = false;
  function releaseGpuSlot(): void {
    liveWebgl = Math.max(0, liveWebgl - 1);
    if (gpuGrantQueued) return;
    gpuGrantQueued = true;
    // Deferred: the releasing terminal finishes its own bookkeeping (a
    // context loss arms its backoff) before anyone is offered the slot.
    queueMicrotask(() => {
      gpuGrantQueued = false;
      grantFreeGpuSlots();
    });
  }
  function grantFreeGpuSlots(): void {
    while (liveWebgl < gpuLimit()) {
      let best: GpuClient | null = null;
      for (const c of gpuClients) if (c.waiting() && (!best || c.lastFocus > best.lastFocus)) best = c;
      if (!best) return;
      best.tryGpu();
      if (!best.hasGpu()) return; // creation failed (no WebGL2): stop here
    }
  }
  function stealGpuSlotFor(me: GpuClient): void {
    if (liveWebgl < gpuLimit()) return;
    let victim: GpuClient | null = null;
    for (const c of gpuClients) if (c !== me && c.hasGpu() && (!victim || c.lastFocus < victim.lastFocus)) victim = c;
    victim?.yieldGpu();
  }

  // ── Parked terminals (r3-09-05, see termPark.ts for the bounds) ───────────
  import type { Terminal as XTerm } from '@xterm/xterm';
  import type { FitAddon as XFit } from '@xterm/addon-fit';
  import type { SearchAddon as XSearch } from '@xterm/addon-search';
  import type { SessionStatus as ParkedStatus } from '../api/types';
  import { type TermFlow as FlowT, type WriteQueue as QueueT } from './termFlow';
  import { applySnapshot, decodeTermFrame, type SnapshotTarget } from './termProtocol';
  import { PARK_SCROLLBACK, captureOrPreserveParkAnchor, createRuntimeTermPark, parkScrollbackTarget, registerTermParkChecker, resolveParkAnchorRestore, type ParkAnchor, type ParkHistoryGap } from './termPark';
  import TermParkGapStrip from './TermParkGapStrip.svelte';
  import TermInputRecoveryBanner from './TermInputRecoveryBanner.svelte';
  import TermP5Chrome from './TermP5Chrome.svelte';
  import { TermInputRecoveryController, type InputRecoveryAction, type InputRecoverySegments } from './termInputRecovery';
  import { termOutputScheduler } from './termOutputScheduler';
  import { clearFindMemos } from './termFindMemo';
  import { CompactQueue } from './termCompactQueue';
  let nextPaneSchedId = 1;

  /** Resize compacts for every Terminal in this window: one in flight, the
   *  most recently focused pane first (perf F1, termCompactQueue.ts). */
  const compactQueue = new CompactQueue();

  /** Everything a live Terminal hands over when it parks: the emulator, its
   *  socket and the socket's flow/snapshot state, so the adopter continues
   *  the SAME stream (same credit tag, same epoch) with no snapshot. */
  interface ParkedEngine {
    term: XTerm;
    fit: XFit;
    search: XSearch;
    sock: WebSocket;
    flow: FlowT;
    writes: QueueT;
    compactPending: boolean;
    resyncPending: boolean;
    snapshotEpoch: number | null;
    /** A `status` pushed while parked (revival): replayed to the adopter. */
    status: ParkedStatus | null;
    exitCode: number | null;
    lastCols: number;
    lastRows: number;
    /** The xterm reflowed locally (or was put back to the PTY grid on
     *  parking) without the PTY repainting: the adopter asks for a snapshot. */
    needsCompact: boolean;
    /** The daemon's latest `grid` frame (docs/contracts/ws.md "Grid feed"). */
    grid: GridFeed | null;
    /** Output arrived laid out for ANOTHER viewer's grid: the adopter rebuilds
     *  from one snapshot once it sizes the PTY again. */
    gridDirty: boolean;
    lastFocus: number;
    parkAnchor: ParkAnchor | null;
    historyGap: ParkHistoryGap | null;
  }

  /** What a `grid` frame tells a viewer: the PTY's real grid + who sizes it. */
  interface GridFeed {
    cols: number;
    rows: number;
    owner: 'self' | 'other' | 'none';
  }

  function disposeParked(e: ParkedEngine, key?: string): void {
    if (key) termOutputScheduler.unregister(`parked:${key}`);
    const s = e.sock;
    s.onopen = null;
    s.onmessage = null;
    s.onerror = null;
    s.onclose = null;
    try {
      s.close();
    } catch {
      /* already closing */
    }
    e.writes.dropQueued();
    try {
      e.term.dispose();
    } catch {
      /* already disposed */
    }
  }

  const termPark = createRuntimeTermPark<ParkedEngine>(disposeParked);
  registerTermParkChecker((sid) => termPark.has(sid));
  let parkIdentity = 0;
  if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', () => {
    parkIdentity++;
    termPark.clear();
    clearFindMemos();
  });

  /** While parked the engine keeps up with its session on its own: bytes
   *  parse (the renderer is paused while detached), credit acks flow, snapshots
   *  rebuild by the same rule as a live Terminal, and a close evicts it. */
  function wireParked(key: string, e: ParkedEngine, buildActive = false): void {
    e.flow.setSink((frame) => {
      if (e.sock.readyState === WebSocket.OPEN) e.sock.send(JSON.stringify(frame));
    });
    e.writes.rebind(
      (bytes, done) => e.term.write(bytes, () => {
        done();
        if (termPark.has(key)) termPark.enforceBudget(key);
      }),
      () => e.sock.readyState === WebSocket.OPEN,
    );
    termOutputScheduler.bindWriteQueue(`parked:${key}`, e.writes, 'background', undefined, { visibility: 'hidden', buildActive });
    e.sock.onopen = null;
    e.sock.onerror = null;
    e.sock.onclose = () => { termOutputScheduler.unregister(`parked:${key}`); termPark.evict(key, e); };
    // A snapshot replaces output retired by the daemon. Even a compact
    // requested before parking must apply; skipping it loses those bytes.
    const snapTarget: SnapshotTarget = {
      begin: (epoch) => {
        e.compactPending = false;
        e.snapshotEpoch = epoch;
      },
      writes: e.writes,
      clearResync: () => (e.resyncPending = false),
      reset: () => e.term.reset(),
      paint: (bytes) => e.writes.push(bytes),
    };
    e.sock.onmessage = (ev: MessageEvent) => {
      const f = decodeTermFrame(ev, e.sock);
      if (!f) return;
      switch (f.type) {
        case 'output':
          if (f.bytes.byteLength >= 4096) termOutputScheduler.setBuildActive(`parked:${key}`, true);
          e.writes.push(f.bytes, undefined, e.flow.credit);
          break;
        case 'snapshot': {
          const g = f.grid ?? e.grid;
          if (g?.cols && g.rows) e.term.resize(g.cols, g.rows);
          applySnapshot(snapTarget, f.epoch, f.bytes);
          break;
        }
        case 'credit':
          e.flow.granted(f.window);
          break;
        case 'status':
          if (!f.status) break;
          e.status = f.status;
          if (f.status !== 'exited' && f.status !== 'reconnectable') e.exitCode = null;
          break;
        case 'exit':
          e.exitCode = f.code; e.status = 'exited'; // the adopting host's onstatus learns it ended
          break;
        case 'error':
          e.term.write(`\r\n\x1b[31m[otto] ${f.code}: ${f.message}\x1b[0m\r\n`);
          break;
        case 'grid': {
          const g: GridFeed = { cols: f.cols ?? 0, rows: f.rows ?? 0, owner: f.owner ?? 'none' };
          e.grid = g;
          // Another viewer sized the PTY while we were parked: what we parse
          // from now on is laid out for its grid, not ours.
          if (g.cols && g.rows && (g.cols !== e.term.cols || g.rows !== e.term.rows)) {
            e.gridDirty = true;
            e.term.resize(g.cols, g.rows);
          }
          break;
        }
      }
    };
  }
</script>

<script lang="ts">
  import { toastError } from '../toastError';
  import { untrack } from 'svelte';
  import { usePageActive } from '../pageActive.svelte';
  const isPageActive = usePageActive();
  import TermScreenControls from './TermScreenControls.svelte';
  import { exitState } from '../status';
  import { Terminal } from '@xterm/xterm';
  // ILinkProvider isn't exported from the ambient module, so derive its shape
  // from registerLinkProvider's parameter (kept in lockstep with the version).
  type LinkProvider = Parameters<Terminal['registerLinkProvider']>[0];
  import { FitAddon } from '@xterm/addon-fit';
  import { SearchAddon } from '@xterm/addon-search';
  import { WebglAddon } from '@xterm/addon-webgl';
  import '@xterm/xterm/css/xterm.css';
  import { wsConnect, wsUrl, WS_BEARER_SUBPROTOCOL } from '../api/client';
  import { getSharedRemoteTransport } from '../remoteComputer';
  import type { SessionStatus, TermSearchMatch, WsSearchResultFrame, WsTermFlowFrame, WsTermProbeFrame, WsTermResyncFrame, WsTermScrollbackRequestFrame } from '../api/types';
  import type { CompactClient } from './termCompactQueue';
  import { createTerminalTouch } from './termTouch';
  import { TermGridSync, COLLAPSE_CONFIRM_MS, DESKTOP_RESIZE_SETTLE_MS, PHONE_RESIZE_CONFIRM_MS, PHONE_RESIZE_SETTLE_MS, resizeSendStep, shouldDeferLocalResize } from './termGridSync';
  import { EMBED_SCROLLBACK, QuietRepaint, RowLinkCache, TermFlow, WEBGL_HIDE_GRACE_MS, WriteQueue, hasCursorOrErase, inspectPasteSafety, pasteReviewDialog, resizeDecision } from './termFlow';
  import { TermResumeController, initialResumeSnapshot, resumeOverlayModel, type ResumeStateSnapshot } from './termResumeState';
  import { isLoopbackOrigin, reconnectDelay } from './guestReconnect';
  import { cancelFitBatch, scheduleFitBatch, stabilizeAutoFontSize } from './termFitBatch';
  import { KeyLatency, ProbeClock, fmtMs, fmtPair, loopMonitor, termLatencyEnabled, type EchoStats } from './termLatency';
  import { textToBase64, bytesToBase64 } from '../b64';
  import { endedLine, inputFrames, toPngBlob, toPngBytes } from './termRoom';
  import type { TermFrame } from './termProtocol';
  import type { WsTermInputFrame, WsTermGridFrame, WsTermSnapshotGrid } from '../api/types';
  import { captureReading, commandMarks, readingProbe } from './terminalReading';
  import { MIN_FIT_COLS, measureTerminalGrid, fitTerminalScreen, type FitGrid } from './terminalLayout';
  import { terminalTheme } from '../termtheme';
  import { ui } from '../stores/ui.svelte';
  import { canAutoFocus } from '../dialogFocus';
  import { viewport } from '../stores/viewport.svelte';
  import { ws } from '../stores/workspace.svelte';
  import { bindLinkOwner, claimUrlPress, textLinkHandlers, type VerifiedTerminalLink } from './terminalLinkMouse';
  import { openExternal } from '../external';
  import { terminalLinksForRow, terminalLinkAt, type TerminalLink } from './terminalLinks';
  import { activatePathLink, getCachedPathLink, hoverPathLink, showPathLinkMenu, type PathLinkTarget } from '../pathLinks/open';
  import { confirmer } from '../confirm.svelte';
  import { keyContext, registerFindOwner } from '../keys';
  import { parkFind, takeFind } from './termFindMemo';
  import { copyText, copyWithToast } from '../clipboard'; import { ctxMenu, type MenuItem } from '../contextmenu.svelte';
  import { snipApi } from '../snip';
  import { toasts } from '../toast.svelte';
  import { noteTerminalKey, OPTION_META_HINT_KEY } from '../optionMetaHint';
  import { registerSelectAll } from '../selectall';
  import TermKeysBar from './TermKeysBar.svelte';
  import Icon from './Icon.svelte';
  import { terminalReply } from './terminalInput';
  import { guardSelection, clearGuardedSelection, captureSelectionForReflow, restoreSelectionAfterReflow } from './termSelection';
  import { TermP5Bridge, type TermP5ChromeSnapshot } from './termP5Bridge';
  import { createPaneResizeCoalescer } from './termFitBatch';
  import { termSessionP5 } from './termSessionP5Registry';
  import { cleanCommandForCopy } from './termScrollbackOps';
  import { attachTermWheel, syncViewportScroll } from './termWheel';
  import { plural } from '../plural';
  import { announceShown } from '../announce.svelte';

  interface Props {
    sessionId: string;
    readOnly?: boolean;
    resumable?: boolean;
    restartable?: boolean;
    onrestart?: () => void | Promise<unknown>;
    restartNonce?: number;
    forceDark?: boolean;
    /** Full-screen agent TUI pane (claude/codex/grok…). */
    preferDom?: boolean;
    shareToken?: string;
    socketFactory?: () => WebSocket;
    transformFrame?: (frame: unknown) => unknown | null;
    onImagePaste?: (png: Blob) => Promise<void>;
    readOnlyReason?: string;
    onstatus?: (status: SessionStatus) => void;
    onfontfit?: (px: number) => void;
    onsearchresult?: (frame: WsSearchResultFrame) => void;
    showToolbar?: boolean;
    autoFocus?: boolean;
    /** Claim PTY size authority on attach (primary SessionView panes only). */
    claimOnAttach?: boolean;
    /** Local xterm scrollback depth (EMBED_SCROLLBACK default, PRIMARY_SCROLLBACK for main panes). */
    scrollback?: number;
    /** Park instead of dispose on unmount/session switch (owner sockets only). */
    keepAlive?: boolean;
    /** Resume a suspended agent session on open (false = `?view=1` view-only attach). */
    resumeOnOpen?: boolean;
    /** ⌘F find ownership rank among visible terminals. */
    findRank?: number;
    onselection?: (text: string) => void;
  }
  let { sessionId, readOnly = false, resumable = false, restartable = false, onrestart, restartNonce = 0, forceDark = false, preferDom = false, shareToken, socketFactory, transformFrame, onImagePaste, readOnlyReason, onstatus, onfontfit, onsearchresult, onselection, showToolbar = true, autoFocus = false, claimOnAttach = false, keepAlive = false, scrollback = EMBED_SCROLLBACK, resumeOnOpen = true, findRank = 0 }: Props = $props();
  // Scrollback results: a listbox driven from the find input (aria-activedescendant).
  const findId = $props.id();

  const effScheme = $derived(forceDark ? 'dark' : ui.resolvedScheme);

  // Effective terminal font size. On phone we apply a comfortable readability
  // floor (PHONE_MIN_FONT): a 13px monospace grid is legible on a desktop
  // monitor but cramped on a high-DPI handset held at arm's length, which is a
  // big part of why the mobile terminal felt unusable. Apply the user's zoom
  // offset above that floor so the first Zoom in changes the rendered size. Desktop
  // keeps the shared 11px readable-content floor, including dense split panes.
  const PHONE_MIN_FONT = 15;
  const effFontSize = $derived(
    viewport.navDrawer ? Math.max(PHONE_MIN_FONT, PHONE_MIN_FONT + ui.termFontSize - 13) : Math.max(ui.termFontSize, 11),
  );

  let container: HTMLDivElement;
  let horizontalOverflow = $state(false);
  let fittedFontSize = $state(13);
  function scrollFocus(node: HTMLElement, overflowing: boolean) {
    const update = (value: boolean) => {
      if (value) node.tabIndex = 0;
      else node.removeAttribute('tabindex');
    };
    // Make the focused region's scrolling explicit across webviews. Handle
    // only this host; xterm input keeps its keys.
    const onKey = (event: KeyboardEvent) => {
      if (event.target !== node || node.scrollWidth <= node.clientWidth) return;
      if (event.key === 'ArrowLeft') node.scrollLeft -= 40;
      else if (event.key === 'ArrowRight') node.scrollLeft += 40;
      else if (event.key === 'Home') node.scrollLeft = 0;
      else if (event.key === 'End') node.scrollLeft = node.scrollWidth;
      else return;
      event.preventDefault();
      event.stopPropagation();
    };
    node.addEventListener('keydown', onKey);
    update(overflowing);
    return { update, destroy() { node.removeEventListener('keydown', onKey); } };
  }
  let term: Terminal | null = null;
  let wheelCtl: { syncScrollbar: () => void; destroy: () => void } | null = null;
  let fit: FitAddon | null = null;
  let search: SearchAddon | null = null;
  let webglAddon: WebglAddon | null = null;
  let webglWanted = false;
  let webglRetryTimer: ReturnType<typeof setTimeout> | null = null;
  let webglIdleTimer: ReturnType<typeof setTimeout> | null = null;
  let webglRetries = 0;
  let lastAppliedThemeKey = '';
  let atBottom = $state(true);
  let hasUnreadOutput = $state(false);
  let bellPulse = $state(false);
  let bellTimer: ReturnType<typeof setTimeout> | null = null;
  let reconnectSecsLeft = $state(0);
  let reconnectCountdownTimer: ReturnType<typeof setTimeout> | null = null;
  const WEBGL_MAX_RETRIES = 8;
  const WEBGL_RETRY_MS = 5000;
  const WEBGL_RETRY_MAX_MS = 60_000;
  const gpuClient: GpuClient = {
    lastFocus: 0,
    hasGpu: () => webglAddon !== null,
    waiting: () =>
      !!term &&
      webglWanted &&
      !webglAddon &&
      webglRetryTimer === null &&
      onScreen &&
      (typeof document === 'undefined' || !document.hidden),
    yieldGpu: () => {
      dropWebgl();
      forceViewportRefresh();
    },
    tryGpu: () => {
      attachWebgl();
      if (webglAddon) forceViewportRefresh();
    },
  };
  let sock: WebSocket | null = null;

  // ── Latency HUD (review 01 L1, termLatency.ts) ─────────────────────────────
  // Opt-in per mount: `localStorage['otto.debug.termLatency'] = '1'`, then
  // reopen the pane. Off, the hooks below are a null check each.
  const latencyOn = termLatencyEnabled();
  const keyLat: KeyLatency | null = latencyOn ? new KeyLatency() : null;
  const probes: ProbeClock | null = latencyOn ? new ProbeClock() : null;
  let echoStats: EchoStats | null = null;
  interface HudRow {
    k: string;
    v: string;
    title: string;
  }
  let hud = $state.raw<HudRow[] | null>(null);
  function refreshHud(): void {
    if (!keyLat || !probes) return;
    const lost = probes.outstanding > 1 ? ` · ${probes.outstanding} waiting` : '';
    const gpu = webglAddon ? 'webgl' : webglWanted ? (webglRetryTimer !== null ? 'dom · gpu retry' : 'dom · no gpu slot') : 'dom';
    hud = [
      { k: 'rtt', v: fmtPair(probes.rtt) + lost, title: 'probe → probe_ack: websocket + daemon loop, no child (p50/p95 ms)' },
      {
        k: 'echo',
        v: echoStats && echoStats.samples > 0 ? `${fmtMs(echoStats.avg_ms)} avg · ${fmtMs(echoStats.max_ms)} max` : '–',
        title: 'Daemon side: input reached the PTY → the child\'s first output (ms)',
      },
      { k: 'wire', v: fmtPair(keyLat.wire), title: 'Keystroke sent → first output frame back (p50/p95 ms)' },
      { k: 'parse', v: fmtPair(keyLat.parse), title: 'That frame handed to xterm → parsed (p50/p95 ms)' },
      { k: 'paint', v: fmtPair(keyLat.paint), title: 'Parsed → next render pass (p50/p95 ms)' },
      { k: 'drift', v: fmtPair(loopMonitor.drift), title: 'Lateness of a 1 s timer: timer throttling or a busy main thread (p50/p95 ms)' },
      { k: 'rAF', v: fmtPair(loopMonitor.raf), title: 'Animation-frame interval (p50/p95 ms); ~16.7 is healthy' },
      {
        k: 'page',
        v: `${document.visibilityState}${document.hasFocus() ? ' · focused' : ''}`,
        title: 'document.visibilityState and window focus',
      },
      { k: 'render', v: `${gpu} (${liveWebgl}/${gpuLimit()})`, title: 'Renderer, and GPU terminals in this window / budget' },
      {
        k: 'queue',
        v: `${Math.round(writes.backlog / 1024)} KB${loopMonitor.longTaskSupported ? ` · ${loopMonitor.longTasks} long tasks` : ''}`,
        title: 'Bytes received but not yet parsed by xterm',
      },
    ];
  }

  /** Coalesce interactive-redraw refreshes (up-arrow history, multi-line
   *  composer resize, etc.) into one rAF so rapid TUI frames don't thrash. */
  let tuiRefreshRaf: number | null = null;

  /** True while an IME composition is open on xterm's textarea — the selection
   *  mirror must leave the textarea alone for its duration. */
  let composing = false;
  /** Set by the `copy` listener below. The ⌘C path leaves the browser's native
   *  copy command to run (it needs no clipboard permission); this is how it
   *  tells whether that actually happened, so the permissioned API is only
   *  used when the native one genuinely did nothing. */
  let copySawEvent = false;

  let connected = $state(false);
  let exitCode: number | null = $state(null);
  /** The current socket attached view-only (`?view=1`): the daemon did not
   *  resume the session for it. */
  let viewAttach = false;
  /** A view-only attach found the session suspended — the exited overlay then
   *  says how to wake it (typing or Resume) instead of "resumes on open". */
  let dormantView = $state(false);
  let resumeSnap: ResumeStateSnapshot = $state(initialResumeSnapshot());
  const resumeCtl = new TermResumeController((next) => { resumeSnap = next; });
  const resumeOverlay = $derived(resumeOverlayModel(resumeSnap));
  function sendResumeChunk(data: string): boolean {
    for (const frame of inputFrames(data, true, !!socketFactory)) if (!sendJson(frame)) return false;
    return true;
  }
  function flushResumeResult(sent: string[]): void { if (sent.length > 0) resyncOnInput(); }
  function triggerSuspendedResume(viaRestart = true): void {
    if (viaRestart && onrestart) { void Promise.resolve(onrestart()).catch(() => {}); return; }
    resumeCtl.beginResume(false); exitCode = null; dormantView = false; connect({ view: false });
  }
  function retryResume(): void {
    resetRetries(); resumeCtl.retry(); exitCode = null; dormantView = false; connect({ view: false });
  }
  function discardUnsentResumeInput(): void { resumeCtl.discardUnsent(); }
  let disconnected = $state(false);
  let reconnecting = $state(false);

  // Auto-reconnect: the WS drops on daemon restarts / transient blips. Instead
  // of stranding a "disconnected" badge, retry with capped exponential backoff
  // (the server's ensure_live resumes the session on re-attach).
  let reconnectAttempts = 0;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  // closedByUs = true while we intentionally close the WS — suppresses the
  // auto-reconnect that sock.onclose would otherwise trigger. Set to true
  // both on component teardown AND on a deliberate session-switch close, then
  // cleared again inside connect() so a normal reconnect after a blip still works.
  let closedByUs = false;
  // Set to true by Effect 1 once the initial WS connect is delegated to
  // the first-fit callback. Effect 2 (session-switch) skips its first run
  // until this is true, because Effect 1's RAF/fit chain handles the initial
  // connect; Effect 2 only needs to act on subsequent sessionId changes.
  let termDidInit = false;
  // The session id we currently have (or are opening) a socket for. Effect 2
  // (session-switch) reconnects ONLY when this actually changes. Without it, a
  // churning parent — e.g. the review panel re-rendering on every poll/bus tick
  // and passing a NEW agent object with the SAME session_id string — re-runs
  // Effect 2 and tears down + reconnects the WS on every render, which became a
  // ~20–90 reconnect-per-second storm that left the terminal stuck "reconnecting".
  let connectedSid: string | null = null;
  let engineIdentity = parkIdentity;

  /** The socket dropped right AFTER an `exit` frame. That is the daemon going
   *  away, not the session ending on its own (a live socket outlives its
   *  session's exit): a daemon shutdown kills — or, with session persistence,
   *  detaches — its PTYs, and the exit we saw may be that shutdown. Without a
   *  re-attach the pane stayed on that stale "Ended" forever, even after the
   *  restarted daemon re-adopted the process or marked the session resumable
   *  ("my shell never reconnects after a restart"). So the pane re-attaches
   *  view-only once more and lets the `status` frame decide: live clears the
   *  overlay, suspended shows "type or Resume", exited keeps it. */
  let probingAfterExit = false;
  /** Bounded: a socket refused for good (a revoked share on an ended session)
   *  must not retry forever. ~2.5 min at the 5 s backoff cap — longer than a
   *  daemon restart takes. Reset by any `status` frame. */
  let exitProbes = 0;
  const MAX_EXIT_PROBES = 30;

  /** Guest (share-link) sockets refused before ever opening, in a row, and
   *  when the first of them was. A lapsed/revoked share is refused at the
   *  upgrade forever; retrying it every 5 s with no cap just fed the daemon's
   *  failure throttle (S1-05), but a daemon restart also refuses for a while.
   *  {@link reconnectDelay}: fast at first, then every 30 s for 10 minutes
   *  (S14-303); the share page's access re-check calls {@link reconnect}. */
  let guestRefusals = 0;
  let guestFirstRefusalAt: number | null = null;

  function stopReconnectCountdown(): void {
    if (reconnectCountdownTimer !== null) {
      clearTimeout(reconnectCountdownTimer);
      reconnectCountdownTimer = null;
    }
    reconnectSecsLeft = 0;
  }

  function startReconnectCountdown(targetMs: number): void {
    stopReconnectCountdown();
    const tick = (): void => {
      const left = Math.max(0, Math.ceil((targetMs - Date.now()) / 1000));
      reconnectSecsLeft = left;
      if (left > 0 && reconnecting && !closedByUs) {
        reconnectCountdownTimer = setTimeout(tick, 1000);
      } else {
        reconnectCountdownTimer = null;
      }
    };
    tick();
  }

  function scheduleReconnect(afterExit = false): void {
    if (closedByUs || reconnectTimer) return;
    if (exitCode !== null && !afterExit) return;
    const delay = reconnectDelay({
      guest: !!shareToken,
      local: !shareToken && isLoopbackOrigin(),
      attempts: reconnectAttempts,
      refusals: guestRefusals,
      firstRefusalAt: guestFirstRefusalAt,
      now: Date.now(),
    });
    if (delay === null) {
      reconnecting = false;
      stopReconnectCountdown();
      return;
    }
    reconnecting = true;
    reconnectAttempts++;
    startReconnectCountdown(Date.now() + delay);
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      stopReconnectCountdown();
      connect({ view: !resumeOnOpen });
    }, delay);
  }

  // ── Phone-only touch/keyboard state (Tasks 5.1–5.3) ────────────────────────
  // All of these are only read when viewport.navDrawer; desktop code paths are
  // entirely unaffected — no gating changes are needed in the existing handlers.

  /** Whether the on-screen key accessory bar is shown on phone. */
  let keybarVisible = $state(false);
  let phoneView = $state<'terminal' | 'read' | 'draft'>('terminal');
  let hasMarks = $state(false);
  let commands: ReturnType<typeof commandMarks> | undefined;

  const touchGesture = createTerminalTouch(() => term, () => readOnly, (col, row) => { const hit = term && terminalLinkAt(term.buffer.active, col, row, localFileContext().allowed); if (hit) activateLink(new MouseEvent('click'), hit); return !!hit; });

  // Find bar: local xterm SearchAddon + daemon ring-buffer grep (`search` WS frame).
  let findOpen = $state(false);
  let findQuery = $state('');
  let findCaseSensitive = $state(false);
  let findRegex = $state(false);
  let findInput: HTMLInputElement | null = $state(null);
  /** Local (SearchAddon) match position / total, from onDidChangeResults.
   *  `localIdx` is −1 past the addon's 1000-highlight cap. */
  let localIdx = $state(-1);
  let localCount = $state(0);

  /** Server-side ring-buffer matches for the current query. */
  let serverMatches = $state.raw<TermSearchMatch[]>([]);
  /** Index of the currently highlighted server match (−1 = none). */
  let serverMatchIdx = $state(-1);
  let serverSearchPending = $state(false);
  let serverSearchTimer: ReturnType<typeof setTimeout> | null = null;
  let serverSearchQueue: { query: string; caseSensitive: boolean; regex: boolean; repeat?: boolean }[] = [];

  /** Send the current query to the daemon ring-buffer search. */
  function sendServerSearch(query: string): void {
    if (!query.trim()) {
      serverMatches = []; serverMatchIdx = -1; serverSearchPending = false; serverSearchQueue = [];
      return;
    }
    const cs = findCaseSensitive, rx = findRegex;
    // The daemon cancels superseded searches and echoes only the query.
    // Serialize same-text mode changes so we can identify the sole reply.
    if (serverSearchQueue[0]?.query === query) {
      serverSearchQueue[0]!.repeat = true;
      return;
    }
    serverSearchQueue = [{ query, caseSensitive: cs, regex: rx }];
    serverSearchPending = true;
    sendJson({ type: 'search', query, case_sensitive: cs, regex: rx });
  }

  /** Debounced wrapper so we don't flood the WS on every keystroke. */
  function scheduleServerSearch(query: string): void {
    if (serverSearchTimer !== null) clearTimeout(serverSearchTimer);
    serverMatches = []; serverMatchIdx = -1; serverSearchPending = !!query.trim();
    serverSearchTimer = setTimeout(() => { serverSearchTimer = null; sendServerSearch(query); }, 300);
  }

  function refreshFind(): void {
    scheduleLocalFind(); scheduleServerSearch(findQuery);
  }

  /** Jump the xterm viewport to the server match at `idx`. */
  function goToServerMatch(idx: number): void {
    if (serverMatches.length === 0 || !term) return;
    const clamped = ((idx % serverMatches.length) + serverMatches.length) % serverMatches.length;
    serverMatchIdx = clamped;
    const m = serverMatches[clamped];
    // Coarse jump first: the ring buffer's `line` is a LOGICAL (unwrapped)
    // index while xterm's scrollToLine addresses visual/wrapped rows, and after
    // a reconnect the client holds only the replayed tail of the history — so
    // the number alone can land on the wrong row.
    const buf = term.buffer.active;
    const row = Math.max(0, Math.min(m.line, buf.length - 1));
    term.scrollToLine(row);
    // Precise re-anchor: locate the match's actual text via the SearchAddon
    // FROM the coarse row — findNext starts at the selection (no selection =
    // the top of the buffer, which always landed on the FIRST copy of a
    // repeated line), so select the row first; it wraps if needed. This
    // scrolls to and selects the real occurrence regardless of wrapping/
    // replay offsets. When the match predates the client's replayed history
    // the text isn't in the buffer at all; the coarse jump is the best we can
    // show.
    const needle = m.text.trim();
    // A cached findNext starts AFTER the selection. At column zero that
    // would skip the chosen line and jump to a different copy of its text.
    if (needle && buf.getLine?.(row)?.translateToString(true) === needle) term.select(0, row, term.cols);
    else if (needle && search) {
      term.select(0, row, 1);
      // Re-anchor on the server hit's exact literal text (never parsing hit text as regex)
      // while preserving case sensitivity so case-sensitive hits never jump to a wrong-case row.
      const exact = search.findNext(needle, { caseSensitive: true, regex: false });
      if (!exact && !findCaseSensitive) search.findNext(needle, { caseSensitive: false, regex: false });
    }
    // Keep the stepped-to row visible in the results list.
    queueMicrotask(() =>
      findResultsEl?.querySelector<HTMLElement>(`[data-match="${clamped}"]`)?.scrollIntoView({ block: 'nearest' }),
    );
  }
  let findResultsEl: HTMLDivElement | null = $state(null);

  function sendJson(obj: unknown): boolean {
    if ((obj as { type?: string } | null)?.type === 'input') obj = inputAtGrid(obj as WsTermInputFrame);
    const frame = transformFrame ? transformFrame(obj) : obj;
    if (frame === null || !sock || sock.readyState !== WebSocket.OPEN) return false;
    try {
      const rt = typeof getSharedRemoteTransport === 'function' ? getSharedRemoteTransport() : null;
      const out = rt && (rt.guard.activeIdentity || rt.guard.requiresReselection)
        ? rt.prepareWsSend(frame as Record<string, unknown>)
        : frame;
      sock.send(JSON.stringify(out));
      return true;
    } catch { return false; }
  }

  // A phone and a laptop can BOTH retain focus. Send the intended local
  // dimensions on real input even without a focus event. A daemon predating
  // snapshot geometry needs a sized claim before the first such keystroke.
  let inputGridSupported = false;
  function prepareTakeover(): void {
    // A draft can be submitted immediately after rotating the phone, before
    // the deferred resize settles. Sample only at the handoff, never on
    // ordinary keystrokes while the keyboard is animating.
    if (gridSync.owner !== 'self' && safeFit(false) && measuredGrid && (viewport.navDrawer || !deferLocalResize())) preferredGrid = measuredGrid;
  }
  function stableGrid() {
    return preferredGrid ?? (lastRows && deferLocalResize() ? { cols: lastCols, rows: lastRows } : measuredGrid);
  }
  function inputAtGrid(frame: WsTermInputFrame): WsTermInputFrame {
    if (frame.user !== false && !readOnly && !socketFactory && claimOnAttach) {
      prepareTakeover();
      const grid = stableGrid();
      if (!grid) return frame;
      if (!inputGridSupported && (gridSync.owner !== 'self' || gridSync.differs())) gridSync.claim();
      return { ...frame, cols: grid.cols, rows: grid.rows };
    }
    return frame;
  }

  // Flow control & write queue (SA-02 / A3; termFlow.ts). Microtask pump
  // coalesces consecutive burst chunks into one `term.write()` call per turn.
  const flowSink = (frame: WsTermFlowFrame): void => { sendJson(frame); };
  const writeSink = (bytes: Uint8Array, done: () => void): void => {
    if (!term) return done();
    term.write(bytes, done);
  };
  const canSendNow = (): boolean => sock?.readyState === WebSocket.OPEN;
  let flow = new TermFlow(flowSink);
  let writes = new WriteQueue(writeSink, flow, canSendNow, (fn) => queueMicrotask(fn));
  const paneSchedId = `term:${nextPaneSchedId++}`;
  let unbindOutputSched: (() => void) | null = null;
  let lastKeystrokeAt = 0;
  function bindOutputScheduler(): void {
    unbindOutputSched?.();
    const focused = !!term?.textarea && typeof document !== 'undefined' && document.activeElement === term.textarea;
    const visibility = focused ? 'focused' : (typeof document !== 'undefined' && document.hidden ? 'hidden' : 'visible');
    unbindOutputSched = termOutputScheduler.bindWriteQueue(paneSchedId, writes, focused ? 'focused' : 'background', undefined, { visibility, buildActive: p5Bridge?.isBuildActive ?? false });
  }
  let p5Snap = $state<TermP5ChromeSnapshot>({ gapBanner: null, ptyAuthority: null, writerOffer: null, bracketedPaste: null, bellState: null, commandBlocks: [], writerReadOnly: false });
  let cmdSearchOpen = $state(false);
  const p5Bridge = new TermP5Bridge({ sessionId: untrack(() => sessionId), rootCwd: untrack(() => ws.getSession(sessionId)?.cwd ?? ''), provider: untrack(() => ws.getSession(sessionId)?.provider ?? null), scheduler: termOutputScheduler, paneSchedId, onChange: (snap) => { p5Snap = snap; } });
  $effect(() => { const s = ws.getSession(sessionId); p5Bridge.setSession(sessionId, s?.cwd ?? '', s?.provider ?? null); });
  bindOutputScheduler();
  let inputRecoverySnap = $state<InputRecoverySegments>(new TermInputRecoveryController().snapshot());
  const inputRecovery = new TermInputRecoveryController((snap) => { inputRecoverySnap = snap; });
  function sendTrackedUserInput(data: string): void {
    if (typeof p5Bridge !== 'undefined' && p5Bridge.isWriterReadOnly) return;
    inputRecovery.enqueuePayload(data);
    inputRecovery.transmitPending((chunk) => {
      if (!sock || sock.readyState !== WebSocket.OPEN) return false;
      for (const frame of inputFrames(chunk.text, true, !!socketFactory)) {
        if (!sendJson(socketFactory ? frame : { ...frame, seq: chunk.seq })) return false;
      }
      return true;
    });
  }
  function resolveInputRecovery(action: InputRecoveryAction): void {
    const text = inputRecovery.resolveDecision(action);
    if (text) sendTrackedUserInput(text);
  }
  /** A `resync` is in flight: don't ask again until its snapshot lands. */
  let resyncPending = false;
  function resyncOnInput(): void {
    if (resyncPending || !sock || sock.readyState !== WebSocket.OPEN) return;
    resyncPending = writes.resyncOnInput(() =>
      sendJson({ type: 'resync', lines: term?.options.scrollback ?? scrollback } satisfies WsTermResyncFrame),
    );
  }

  // ── sendSeqToTerm (Task 5.2) ─────────────────────────────────────────────
  // Shared send path for TermKeysBar — identical to what term.onData uses.
  // readOnly is enforced here so viewer shares can't type via the accessory bar.
  function sendSeqToTerm(seq: string): void {
    if (!readOnly) onTermData(seq, true);
  }

  // Touch input is independent of width (including landscape and tablets).
  function onTouchPointerDown(e: PointerEvent): void {
    // A small remote screen occupies only part of a wide host. The unused
    // space remains a keyboard focus target without claiming the terminal.
    if (e.pointerType === 'mouse' && e.button === 0 && e.target === container && !readOnly) {
      e.preventDefault();
      term?.focus();
      return;
    }
    if (e.pointerType !== 'touch' || !e.isPrimary) return;
    touchGesture.start(e);
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    e.preventDefault();
  }

  function onTouchPointerMove(e: PointerEvent): void {
    if (e.pointerType !== 'touch' || !e.isPrimary) return;
    touchGesture.move(e);
    e.preventDefault();
  }

  function onTouchPointerUp(e: PointerEvent): void {
    if (e.pointerType !== 'touch' || !e.isPrimary) return;
    touchGesture.end(e);
  }

  function onTouchPointerCancel(): void { touchGesture.cancel(); }

  // ── Pasted-image upload ───────────────────────────────────────────────────
  /** Store a pasted image on the DAEMON and type its path into the PTY.
   *  Agent CLIs (claude, codex) take an image as a file path, and that path has
   *  to resolve where the CLI runs — the daemon's machine — which is NOT the
   *  browser's whenever Otto is driven remotely. `POST /snips` already owns
   *  "bytes in → file on disk → path out" (it backs the snipping tool), so the
   *  paste rides that rather than inventing a second image store. */
  async function uploadPastedImage(file: File): Promise<void> {
    if (socketFactory || readOnly) return;
    const targetSession = sessionId;
    const targetSocket = sock;
    const targetTransform = transformFrame;
    try {
      const png = await toPngBytes(file);
      // Raw image/png body (no base64 inflation).
      const snip = await snipApi.uploadPng(new Blob([png as Uint8Array<ArrayBuffer>], { type: 'image/png' }));
      // Bracketed paste: the path lands as one literal chunk the TUI will not
      // auto-submit, so the user can still type a prompt around it.
      if (readOnly || sessionId !== targetSession || sock !== targetSocket ||
          !targetSocket || targetSocket.readyState !== WebSocket.OPEN || transformFrame !== targetTransform) {
        throw new Error('The original terminal is no longer available. Paste the image again in the intended session.');
      }
      const input = { type: 'input', data: textToBase64(`\x1b[200~${snip.path}\x1b[201~`) };
      sendJson(input);
    } catch (e) {
      toastError('Couldn’t paste image', e);
    }
  }

  /** `view`: attach view-only (never resumes a suspended session). Default:
   *  view-only unless `resumeOnOpen`. Explicit user actions pass false. */
  function connect(opts: { view?: boolean } = {}): void {
    stopReconnectCountdown();
    if (reconnectTimer) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    // Enforce ONE socket per Terminal. connect() is reached from several paths
    // (initial fit, session-switch, scheduleReconnect, and the online/visibility
    // retry); a daemon restart + window re-activate can race two of them. Since
    // the PTY output is BROADCAST to every subscribed WS client, a leaked second
    // socket makes the terminal write each byte — including the shell's echo of
    // your keystrokes — twice (N sockets → N× duplication). Detach the old
    // socket's handlers (so its onclose can't scheduleReconnect for a superseded
    // connection) and close it before opening the new one.
    if (sock) {
      const old = sock;
      old.onopen = null;
      old.onmessage = null;
      old.onerror = null;
      old.onclose = null;
      try { old.close(); } catch { /* already closing/closed */ }
      sock = null;
    }
    closedByUs = false;
    connected = disconnected = false;
    connectedSid = sessionId;
    engineIdentity = parkIdentity;
    compactPending = false;
    snapshotEpoch = null;
    // The new socket's first `grid` frame describes the PTY afresh, and the
    // snapshot it requests on open rebuilds the screen anyway.
    gridSync.reset();
    inputGridSupported = false;
    // The snapshot this socket requests on open rebuilds the screen anyway.
    localReflowed = false;
    cancelResizeCompact(true);
    keyLat?.reset();
    // A fresh server stream starts unpaused. Bytes still queued in front of
    // xterm belong to the old stream and are superseded by the snapshot this
    // socket requests on open — drop them. What is already inside xterm stays
    // counted (`flow.pending`) and parses; the snapshot resets after it.
    flow.resetStream();
    writes.dropQueued();
    resyncPending = false;
    serverSearchQueue = [];
    viewAttach = opts.view ?? !resumeOnOpen;
    dormantView = false;
    // Every bearer — the guest's share token AND the owner's login token —
    // travels in the otto-bearer subprotocol (Sec-WebSocket-Protocol), never
    // the URL query string, so it stays out of tunnel/proxy access logs (S1-13).
    if (socketFactory) {
      sock = socketFactory();
    } else if (shareToken) {
      sock = new WebSocket(wsUrl(`/ws/term/${sessionId}`), [WS_BEARER_SUBPROTOCOL, shareToken]);
    } else {
      const params = new URLSearchParams();
      if (viewAttach) params.set('view', '1');
      params.set('label', viewport.navDrawer ? 'Phone' : `Pane ${paneSchedId.replace('term:', '')}`);
      sock = wsConnect(`/ws/term/${sessionId}?${params.toString()}`);
    }
    sock.binaryType = 'arraybuffer';
    wireSocket(sock);
  }

  /** Apply a `scrollback` snapshot (JSON or binary form, perf 01 N3). */
  /** The live engine's snapshot target for the shared rule (termProtocol). */
  const snapTarget: SnapshotTarget = {
    begin: (epoch) => {
      compactQueue.done(compactClient);
      // A snapshot captured at OUR grid replaces whatever another grid
      // painted; one captured at a foreign grid leaves the pane still owing a
      // rebuild.
      gridSync.snapshotAsked = false;
      gridSync.owed = false;
      // Captured at another viewer's grid (we could not resize): this pane
      // owes a rebuild; an un-owned one skipped its auto-claim — take it now.
      if (gridSync.differs() && gridSync.owner !== 'self') gridSync.settle(true);
      // Every snapshot replaces the daemon's old output subscription. Never
      // discard a reply: output between request and capture exists ONLY in
      // it. Selection/scroll guards belong before requesting an optional
      // compact.
      compactPending = false;
      snapshotEpoch = epoch;
    },
    // Read through: `writes` is reassigned on adopt.
    writes: {
      dropQueued: () => writes.dropQueued(),
      get inflight() {
        return writes.inflight;
      },
    },
    clearResync: () => (resyncPending = false),
    reset: () => term?.reset(),
    // Snapshot is a full-screen paint already; still force a clean redraw so
    // nothing from the previous process lingers.
    paint: (bytes) => {
      const t = term, restore = reading, wasRestoringGap = parkGapRestoring;
      paintPtyBytes(bytes, true, 0, () => {
        if (!t || t !== term) return;
        if (wasRestoringGap || pendingParkAnchor) {
          if (wasRestoringGap) parkGapRestoring = false;
          if (pendingParkAnchor) applyPendingParkAnchor(t, true); else parkGap = null;
          syncViewportScroll(t); updateScrollState();
        }
        if (reading !== restore || !restore) return;
        reading = null; restoringSelection = true;
        try { restore(); syncViewportScroll(t); } finally { restoringSelection = false; }
      });
    },
  };
  /** Rebuild from a snapshot (the rule lives in termProtocol.applySnapshot:
   *  always reset + rebuild, in-order RIS while output is still queued). */
  function onSnapshot(epoch: number | null, snap: Uint8Array | null, captured?: WsTermSnapshotGrid): void {
    inputGridSupported ||= !!captured;
    const grid = captured ?? gridSync.pty;
    if (snap?.length && grid?.cols && grid.rows) displayGrid(grid);
    if (snap?.length && term) reading ??= captureReading(term);
    applySnapshot(snapTarget, epoch, snap);
  }

  /** The live engine's switch over one decoded `/ws/term` frame. */
  function onTermFrame(f: TermFrame): void {
    switch (f.type) {
      case 'output': {
        if (typeof resumeCtl !== 'undefined' && resumeCtl.active) flushResumeResult(resumeCtl.onFirstLiveOutput(sendResumeChunk));
        const p5Out = typeof p5Bridge !== 'undefined' ? p5Bridge.onLiveOutput(f.bytes) : null;
        const ksStart = p5Out?.matchedKeystrokeAtMs ?? 0;
        const latDone = keyLat?.frame(performance.now(), () => performance.now());
        const onEchoParsed = ksStart > 0 && typeof termOutputScheduler !== 'undefined'
          ? () => { latDone?.(); const rec = () => termOutputScheduler.recordKeystrokeLatency(performance.now() - ksStart); if (typeof requestAnimationFrame === 'function') requestAnimationFrame(rec); else rec(); }
          : latDone;
        paintPtyBytes(f.bytes, false, flow.credit, onEchoParsed);
        break;
      }
      case 'snapshot':
        // Not live output — never credited, never painted as a PTY burst.
        onSnapshot(f.epoch, f.bytes, f.grid);
        if (typeof p5Bridge !== 'undefined') p5Bridge.onSnapshot({ bytes: f.bytes, overflowGap: f.overflowGap });
        break;
      case 'input_ack':
        if (typeof inputRecovery !== 'undefined') inputRecovery.acknowledgeSeq(f.seq, f.bytes, f.seqs);
        break;
      case 'writer_authority':
        if (typeof p5Bridge !== 'undefined') p5Bridge.onWriterAuthority(f);
        break;
      case 'input_origin':
        if (typeof p5Bridge !== 'undefined') p5Bridge.onInputOrigin(f.entry);
        break;
      case 'input_trail':
        if (typeof p5Bridge !== 'undefined') p5Bridge.onInputTrail(f.entries);
        break;
      case 'credit':
        flow.granted(f.window);
        break;
      case 'status':
        // A live status after an `exit` means the server moved this socket
        // onto a respawned process (chat send, channel follow-up, restart from
        // elsewhere, a daemon restart that re-adopted it) — drop the exited
        // overlay; the accompanying snapshot rebuilds the screen.
        if (f.status !== 'exited' && f.status !== 'reconnectable') {
          exitCode = null;
          dormantView = false;
        } else if (!socketFactory) {
          // Already ended at attach or a failed wake: there may never be
          // an exit frame. Preserve any real failure code we already saw.
          if (viewAttach && (f.status === 'reconnectable' || resumable) && (exitCode === null || probingAfterExit)) {
            exitCode = 0;
            dormantView = true;
          } else exitCode ??= 0;
        }
        probingAfterExit = false;
        exitProbes = 0;
        if (typeof resumeCtl !== 'undefined') flushResumeResult(resumeCtl.onServerStatus(f.status as SessionStatus, sendResumeChunk));
        onstatus?.(f.status as SessionStatus);
        break;
      case 'exit':
        exitCode = f.code; if (typeof resumeCtl !== 'undefined') resumeCtl.onServerStatus('exited', sendResumeChunk); onstatus?.('exited'); // no `status` frame follows an exit (otto-sessions ws.rs)
        break;
      case 'ended': // room relay: every re-upgrade would be refused (termRoom.ts)
        if (socketFactory) { closedByUs = true; reconnecting = false; term?.write(endedLine(f.reason)); }
        break;
      case 'error':
        if (f.code === 'input_failed' && f.seqs?.length && typeof inputRecovery !== 'undefined') inputRecovery.markSeqsFailed(f.seqs);
        if (!f.silent) term?.write(`\r\n\x1b[31m[otto] ${f.code}: ${f.message}\x1b[0m\r\n`);
        break;
      case 'grid':
        receiveGrid(f);
        break;
      case 'probe_ack':
        probes?.ack(typeof f.id === 'number' ? f.id : -1, performance.now());
        echoStats = f.echo ?? null;
        break;
      case 'search_result': {
        const sent = serverSearchQueue[0];
        if (!sent || sent.query !== f.query) break;
        serverSearchQueue = [];
        serverSearchPending = serverSearchTimer !== null;
        if (sent.query === findQuery && sent.caseSensitive === findCaseSensitive && sent.regex === findRegex) {
          serverMatches = f.matches;
          serverMatchIdx = -1;
          if (f.matches.length > 0 && localMiss && localFindTimer === null) goToServerMatch(f.matches.length - 1);
        } else if (sent.repeat && sent.query === findQuery && !serverSearchPending) sendServerSearch(findQuery);
        onsearchresult?.(f);
        break;
      }
    }
  }

  /** This component's handlers on `s` — a socket it just opened, or one it
   *  adopted from the parking lot (already open: onopen never fires). */
  function wireSocket(s: WebSocket): void {
    let opened = s.readyState === WebSocket.OPEN;
    s.onopen = () => {
      if (s !== sock) return;
      opened = true;
      guestRefusals = 0;
      guestFirstRefusalAt = null;
      connected = true;
      reconnecting = false;
      reconnectAttempts = 0;
      if (typeof inputRecovery !== 'undefined') inputRecovery.onSocketReconnect();
      liveResizeCoalescer.resetForReconnect();
      flow.offer(!socketFactory);
      if (claimOnAttach && !readOnly) sendJson({ type: 'claim' });
      safeFit(true);
      const want = term?.options.scrollback ?? scrollback;
      const req: WsTermScrollbackRequestFrame = { type: 'scrollback', lines: want };
      if (term && !readOnly) { req.cols = term.cols; req.rows = term.rows; lastCols = term.cols; lastRows = term.rows; localReflowed = false; }
      gridSync.snapshotAsked = true;
      sendJson(req);
      sendResize(true);
      verifyFitSoon();
      serverSearchQueue = [];
      if (findOpen && findQuery) scheduleServerSearch(findQuery);
    };

    s.onmessage = (ev: MessageEvent) => {
      if (s !== sock) return;
      const f = decodeTermFrame(ev, s);
      if (!f) return;
      // Binary frames apply outside the guard (as they always did); a
      // throwing control-frame handler is swallowed like a malformed frame.
      if (ev.data instanceof ArrayBuffer) onTermFrame(f);
      else {
        try {
          onTermFrame(f);
        } catch {
          /* ignore malformed control frame */
        }
      }
    };

    s.onclose = () => {
      if (s !== sock) return;
      connected = false;
      compactQueue.cancel(compactClient);
      if (closedByUs) return;
      if (!opened) {
        if (guestRefusals === 0) guestFirstRefusalAt = Date.now();
        guestRefusals++;
      }
      if (exitCode === null) {
        if (typeof inputRecovery !== 'undefined') inputRecovery.onSocketDrop();
        if (typeof p5Bridge !== 'undefined') p5Bridge.onDisconnect();
        if (typeof resumeCtl !== 'undefined' && resumeCtl.currentPhase === 'resuming') resumeCtl.onConnectionFailed();
        disconnected = true;
        scheduleReconnect();
      } else if (!socketFactory && exitProbes < MAX_EXIT_PROBES) {
        // See `probingAfterExit`: learn the session's state after the drop.
        exitProbes++;
        probingAfterExit = true;
        scheduleReconnect(true);
      }
    };
  }

  // Desktop uses a single 60 ms trailing PTY resize debounce (local xterm fits on rAF);
  // abrupt TUI collapses and phone keyboards keep the 2-stage settle + confirmation cadence.
  let resizeSendTimer: ReturnType<typeof setTimeout> | null = null;
  let resizeForcePending = false;
  let confirmGrid: { cols: number; rows: number } | null = null;
  let lastCols = 0;
  let lastRows = 0;
  let localReflowed = false;

  function deferLocalResize(): boolean {
    return shouldDeferLocalResize({ preferDom, connected, phone: viewport.navDrawer, lastRows, rows: measuredGrid?.rows });
  }

  function cancelResizeTimer(): void {
    if (resizeSendTimer !== null) {
      clearTimeout(resizeSendTimer);
      resizeSendTimer = null;
    }
    confirmGrid = null;
  }

  function confirmResizeStep(): void {
    resizeSendTimer = null;
    if (!term || !connected) {
      confirmGrid = null;
      resizeForcePending = false;
      return;
    }
    const measured = safeFit() ? measuredGrid : null;
    const defer = deferLocalResize();
    const cols = measured?.cols ?? term.cols;
    const rows = measured?.rows ?? term.rows;
    if (!defer || (confirmGrid && confirmGrid.cols === cols && confirmGrid.rows === rows)) {
      confirmGrid = null;
      const force = resizeForcePending;
      resizeForcePending = false;
      if (defer && measured) applyGrid(measured, 'confirmed');
      if (mirroring()) { gridSync.settle(); return; }
      const sentChanged = term.cols !== lastCols || term.rows !== lastRows;
      const d = resizeDecision({ sentChanged, localReflowed, force, preferDom, prev: { cols: lastCols, rows: lastRows }, next: { cols: term.cols, rows: term.rows } });
      localReflowed = false;
      if (d.send) {
        if (sentChanged) cancelResizeCompact();
        if (typeof liveResizeCoalescer !== 'undefined') {
          liveResizeCoalescer.submit(term.cols, term.rows);
        } else {
          lastCols = term.cols;
          lastRows = term.rows;
          sendJson({ type: 'resize', cols: lastCols, rows: lastRows });
        }
      }
      if (d.compact) scheduleResizeCompact();
      return;
    }
    confirmGrid = { cols, rows };
    resizeSendTimer = setTimeout(confirmResizeStep, viewport.navDrawer ? PHONE_RESIZE_CONFIRM_MS : COLLAPSE_CONFIRM_MS);
  }

  const RESIZE_COMPACT_MS = 300;
  let compactPending = false;
  let snapshotEpoch: number | null = null;
  let resizeCompactTimer: ReturnType<typeof setTimeout> | null = null;
  function scheduleResizeCompact(): void {
    if (!preferDom) return;
    if (resizeCompactTimer !== null) clearTimeout(resizeCompactTimer);
    resizeCompactTimer = setTimeout(runResizeCompact, RESIZE_COMPACT_MS);
  }
  function runResizeCompact(): void {
    resizeCompactTimer = null;
    if (!term || !connected) return;
    // Wait for attach's epoch, then allow only one optional snapshot in flight.
    // WS replies are ordered but can be delayed; don't queue redundant
    // rebuilds while one is already in flight.
    if (snapshotEpoch === null || compactPending) {
      scheduleResizeCompact();
      return;
    }
    if (resizeSendTimer !== null) {
      // Grid still moving (pane add/remove animates the tile layout for a
      // while — a confirm cycle is often in flight when this fires). RETRY
      // after it settles instead of abandoning: dropping the compact here is
      // what left "played with session counts → broken until I reconnect".
      scheduleResizeCompact();
      return;
    }
    // Off-screen or in a hidden window: nobody sees the pane, so its 1–2 MB
    // rebuild waits until it comes back (onCompactWake). Otherwise take a
    // turn in the window-wide queue (one compact in flight, focused first).
    if (!compactEligible()) {
      compactDeferred = true;
      return;
    }
    compactQueue.request(compactClient);
  }

  /** Is this pane on screen, in a visible window, with a live socket? */
  let onScreen = true;
  function compactEligible(): boolean {
    return !!term && connected && onScreen && document.visibilityState === 'visible';
  }
  /** A compact was due while the pane was hidden / off-screen. */
  let compactDeferred = false;
  // A full redraw or a newer PTY resize supersedes a pending short replay.
  // Leave a request that already went on the wire in its slot until it lands.
  function cancelResizeCompact(replacingSocket = false): void {
    if (resizeCompactTimer !== null) clearTimeout(resizeCompactTimer);
    resizeCompactTimer = null;
    compactDeferred = false;
    if (replacingSocket || compactQueue.active !== compactClient) compactQueue.cancel(compactClient);
  }
  const compactClient: CompactClient = {
    lastFocus: () => gpuClient.lastFocus,
    eligible: () => {
      const ok = compactEligible();
      if (!ok && connected) {
        compactDeferred = true;
      }
      return ok;
    },
    run: () => {
      if (!term || compactPending) {
        return false;
      }
      const buf = term.buffer.active;
      // Preserve an active selection: rebuilding resets xterm's selection and
      // would erase a drag just before the user copies it.
      // Skip also when the user is CLEARLY reading scrollback — a TUI repaint
      // routinely leaves the viewport a row or two shy of the bottom.
      if (buf.baseY - buf.viewportY > 3 || term.hasSelection()) {
        return false;
      }
      compactPending = true;
      const req: WsTermScrollbackRequestFrame = { type: 'scrollback', lines: Math.min(64, term.options.scrollback ?? scrollback) };
      sendJson(req);
      return true;
    },
  };
  /** The pane came into view / the window became visible / it was focused:
   *  run the compact it skipped while hidden. */
  function onCompactWake(): void {
    if (!compactDeferred || !compactEligible()) return;
    compactDeferred = false;
    runResizeCompact();
  }

  // ── Ack withholding (perf F9, TermFlow.hold) ───────────────────────────────
  // A non-focused pane in a hidden window (another Space, minimized) keeps
  // parsing what already arrived but stops acknowledging it: the daemon
  // stops after one credit window and, only if output overflowed meanwhile,
  // sends ONE snapshot when the window shows again. The pane the user last
  // worked in keeps streaming (PR A's background-latency fix).
  function isFocusedPane(): boolean {
    if (gpuClient.lastFocus === 0) return false;
    for (const c of gpuClients) if (c.lastFocus > gpuClient.lastFocus) return false;
    return true;
  }
  function syncAckHold(): void {
    flow.hold(!isPageActive() || (document.visibilityState === 'hidden' && !isFocusedPane()));
  }

  // ── Grid feed + claim negotiation (termGridSync.ts) ────────────────────────
  /** Another attached viewer sizes the PTY to a different grid (the primary
   *  pane offers a one-click take-over). */
  let foreignGrid = $state.raw<{ cols: number; rows: number } | null>(null);
  // Cursor addressing stays on the PTY grid. The local desktop view reads
  // the parsed lines at this pane's font and wraps them at its own width.
  let exactGrid = $state(false);
  const localView = $derived(!!foreignGrid && !viewport.navDrawer && !exactGrid && !findOpen && connected && exitCode === null);
  const gridSync = new TermGridSync({
    term: () => stableGrid() ?? term,
    readOnly: () => readOnly,
    primary: () => claimOnAttach,
    connected: () => connected,
    send: (f) => sendJson(f),
    sent: (g) => {
      lastCols = g.cols;
      lastRows = g.rows;
    },
    rebuild: () => rebuildFromServer(),
    setForeign: (g) => (foreignGrid = g),
    foreign: () => foreignGrid,
    isMirrored: () => (ws.getSession(sessionId)?.viewers ?? 0) > 1,
    onAuthorityChange: (view) => p5Bridge.onAuthorityChange(view),
  });
  const liveResizeCoalescer = createPaneResizeCoalescer((g) => {
    lastCols = g.cols;
    lastRows = g.rows;
    sendJson({ type: 'resize', cols: g.cols, rows: g.rows });
  }, DESKTOP_RESIZE_SETTLE_MS);

  function sendResize(force = false): void {
    if (!term) return;
    gridSync.settle();
    // Reflect the live grid on the host element — handy for debugging stale
    // grids (shows up as a too-small data-cols) and asserted by the resize E2E.
    container?.setAttribute('data-cols', String(term.cols));
    container?.setAttribute('data-rows', String(term.rows));
    const step = resizeSendStep({
      force,
      timerPending: resizeSendTimer !== null,
      grid: !force && deferLocalResize() && measuredGrid ? measuredGrid : preferredGrid ?? term,
      last: { cols: lastCols, rows: lastRows },
      localReflowed,
    });
    if (step === 'skip') return;
    cancelResizeTimer();
    if (step === 'confirm-now') {
      resizeForcePending = true;
      confirmResizeStep();
      return;
    }
    resizeSendTimer = setTimeout(confirmResizeStep, viewport.navDrawer ? PHONE_RESIZE_SETTLE_MS : DESKTOP_RESIZE_SETTLE_MS);
  }

  // Belt-and-suspenders for PLAIN SHELLS: re-fit a couple of times shortly after
  // the socket opens. The first fit can run while the pane is briefly narrow (a
  // split/tab open animation), and a shell's scrollback can't reflow to a later
  // resize the way an alt-screen TUI repaints — so a stale narrow grid would
  // stick and wrap every line. Re-measuring once layout settles corrects xterm
  // (which reflows) and pushes the real grid to the PTY (only when it changed,
  // so claude/codex don't get spurious SIGWINCH flicker).
  let verifyTimers: ReturnType<typeof setTimeout>[] = [];
  let lastFitBoxW = 0, lastFitBoxH = 0, lastFitFont = 0, lastFitZoom = 0, lastFitPhone = false;
  const invalidateFitCache = (): void => { lastFitBoxW = 0; lastFitBoxH = 0; };
  function verifyFitSoon(): void {
    for (const t of verifyTimers) clearTimeout(t);
    verifyTimers = [200, 650].map((ms) => setTimeout(() => {
      if (!term || !connected || !container) return;
      if (measuredGrid && container.clientWidth === lastFitBoxW && container.clientHeight === lastFitBoxH && (term.options.fontSize ?? effFontSize) === lastFitFont && ui.termFontSize === lastFitZoom && viewport.navDrawer === lastFitPhone) return;
      if (safeFit()) sendResize();
    }, ms));
  }

  // Guarded fit: only run when the container is actually visible and has real
  // dimensions. On first open the pane lives inside a CSS grid that isn't laid
  // out during the synchronous mount tick, so clientWidth/clientHeight are 0 —
  // fitting then computes a garbage grid (wrong cols/rows) which the PTY snaps
  // its scrollback to → garbled wrapping / broken scroll until the next re-fit.
  // Skipping the fit when 0×0 (or when proposeDimensions() can't measure)
  // guarantees we only ever push a correct grid to xterm and the backend.
  /** The grid the last successful safeFit measured. */
  let measuredGrid: FitGrid | null = null;

  // A viewer has two distinct sizes. The preferred grid is this pane's
  // stable fit for typing. The displayed grid follows the actual PTY when
  // another viewer owns it. Never feed the latter back into a takeover.
  let preferredGrid: FitGrid | null = null;
  let reading: ReturnType<typeof captureReading> = null;
  let restoringSelection = false;
  let pendingParkAnchor: ParkAnchor | null = null;
  let parkGap = $state.raw<ParkHistoryGap | null>(null);
  let parkGapRestoring = $state(false);
  function applyPendingParkAnchor(t: XTerm, fromSnapshot = false): void {
    const anchor = pendingParkAnchor;
    if (!anchor) return;
    let out: ReturnType<typeof resolveParkAnchorRestore>;
    restoringSelection = true;
    try { out = resolveParkAnchorRestore(t, anchor, parkGap, fromSnapshot); } finally { restoringSelection = false; }
    if (out.selectionRestored && t.hasSelection()) { const text = t.getSelection(); if (t.textarea && !composing) t.textarea.value = text; onselection?.(text); }
    pendingParkAnchor = out.nextAnchor; parkGap = out.nextGap; updateScrollState();
  }
  function restoreTrimmedHistory(): void {
    if (!term || !connected || parkGapRestoring) return;
    parkGapRestoring = true;
    const targetLines = Math.max(term.options.scrollback ?? scrollback, PARK_SCROLLBACK);
    if ((term.options.scrollback ?? 0) < targetLines) term.options.scrollback = targetLines;
    rebuildFromServer();
  }
  function dismissParkGap(): void { parkGap = null; pendingParkAnchor = null; parkGapRestoring = false; }

  function mirroring(): boolean {
    return !!gridSync.pty?.cols && (gridSync.owner === 'other' || (gridSync.owner === 'self' && gridSync.owed && gridSync.differs()));
  }

  $effect(() => {
    const lv = localView;
    untrack(() => {
      if (lv && webglAddon) dropWebgl();
      else if (!lv && term && onScreen && webglWanted && !webglAddon) retryWebglNow();
      if (term && container && measuredGrid && mirroring() && gridSync.pty) displayGrid(gridSync.pty);
    });
  });

  function receiveGrid(f: WsTermGridFrame): void {
    const previous = gridSync.pty;
    const changed = previous && (previous.cols !== f.cols || previous.rows !== f.rows);
    gridSync.onFrame(f);
    if (!f.cols || !f.rows) return;
    if (mirroring() || (gridSync.owner === 'self' && !gridSync.differs())) displayGrid(f);
    if (changed && f.owner === 'other' && !gridSync.snapshotAsked) {
      // Cursor-addressed output can race a size notification. A fresh
      // boundary also removes stale rows from the preceding screen.
      rebuildFromServer();
    }
  }

  function applyGrid(g: FitGrid, reason: string): void {
    preferredGrid = g;
    displayGrid(mirroring() && gridSync.pty ? gridSync.pty : g, reason);
  }

  function displayGrid(g: { cols: number; rows: number }, reason = 'mirror'): void {
    if (!term || !container) return;
    const fitGrid = preferredGrid ?? measuredGrid;
    const differs = term.cols !== g.cols || term.rows !== g.rows;
    if (differs && reason === 'mirror') reading ??= captureReading(term);
    if (fitGrid) horizontalOverflow = fitTerminalScreen(term, container, fitGrid, g, mirroring() && !localView);
    if (differs) {
      if (latencyOn) console.debug('[otto term]', sessionId, reason, g.cols, g.rows);
      const selReflow = typeof captureSelectionForReflow === 'function' ? captureSelectionForReflow(term) : null;
      term.resize(g.cols, g.rows);
      if (typeof restoreSelectionAfterReflow === 'function') restoreSelectionAfterReflow(term, selReflow, g.cols);
      localReflowed = reason !== 'mirror';
    }
    syncViewportScroll(term);
    wheelCtl?.syncScrollbar();
    container.dataset.cols = String(term.cols);
    container.dataset.rows = String(term.rows);
  }

  function keepCursorVisible(): void {
    if (!viewport.navDrawer || !term || !container || mirroring() || !atBottom) return;
    const h = preferredGrid?.cellHeight;
    if (!h) return;
    const top = term.buffer.active.cursorY * h;
    container.scrollTop = Math.max(0, top + h - container.clientHeight);
  }

  function safeFit(apply?: boolean): boolean {
    if (!term || !fit || !container) return false;
    const boxW = container.clientWidth, boxH = container.clientHeight;
    if (boxW < 1 || boxH < 1) return false;
    const curFont = term.options.fontSize ?? effFontSize;
    if (measuredGrid && boxW === lastFitBoxW && boxH === lastFitBoxH && curFont === lastFitFont && ui.termFontSize === lastFitZoom && viewport.navDrawer === lastFitPhone) {
      if ((apply ?? !deferLocalResize()) && (term.cols !== measuredGrid.cols || term.rows !== measuredGrid.rows)) applyGrid(measuredGrid, 'fit');
      return true;
    }
    let dims: { cols: number; rows: number } | undefined;
    try {
      dims = fit.proposeDimensions();
    } catch {
      return false; // container not laid out / detached
    }
    if (!dims || !Number.isFinite(dims.cols) || !Number.isFinite(dims.rows)) return false;
    // Never send an intermediate narrow grid: provider TUIs can permanently
    // hard-wrap their transcript on SIGWINCH. First choose readable metrics,
    // then resize once to the final grid. Narrow desktop panes scroll locally.
    if (dims.rows < 3) return false;
    // A maximized right panel can leave only a sliver of terminal visible.
    // Preserve its existing grid entirely, as before, while keeping those
    // columns reachable inside the host rather than repainting at 80 columns.
    if (dims.cols < 20) {
      invalidateFitCache(); // undo this width override even if the previous box returns exactly
      horizontalOverflow = true;
      const screen = term.element?.querySelector<HTMLElement>('.xterm-screen');
      if (term.element && screen) {
        const scrollbar = term.options.scrollback === 0 ? 0 : (term.options.overviewRuler?.width || 15);
        term.element.style.width = `${Math.ceil(screen.getBoundingClientRect().width + scrollbar)}px`;
        wheelCtl?.syncScrollbar();
      }
      return false;
    }
    const cur = term.options.fontSize ?? effFontSize;
    const target = stabilizeAutoFontSize({ curFont: cur, proposedCols: dims.cols, minFitCols: MIN_FIT_COLS, userFontSize: ui.termFontSize, effFontSize, phone: viewport.navDrawer });
    fittedFontSize = target;
    onfontfit?.(target);
    if (target !== cur) {
      term.options.fontSize = target;
      dims = fit.proposeDimensions();
      if (!dims) return false;
    }
    try {
      const grid = measureTerminalGrid(term, container, dims, viewport.navDrawer);
      measuredGrid = grid; lastFitBoxW = boxW; lastFitBoxH = boxH; lastFitFont = target; lastFitZoom = ui.termFontSize; lastFitPhone = viewport.navDrawer;
      if (apply ?? !deferLocalResize()) applyGrid(grid, 'fit');
    } catch {
      return false; // detached mid-fit
    }
    if (target !== cur) { forceViewportRefresh(); syncViewportScroll(term); }
    wheelCtl?.syncScrollbar();
    return true;
  }

  /** Cap below which a shell frame MAY be interactive (not a stream dump).
   *  Only used when we are NOT in full-redraw mode (plain shells on WebGL). */
  const TUI_FRAME_BYTES = 4096;

  /** Agent-pane ghost clean-up. xterm already repaints the dirty rows of
   *  every frame; the forced FULL repaint only mops up rows a TUI rewrote
   *  without dirtying them. It ran on every frame (SA-03), then as a leading
   *  5 Hz throttle — which, on the DOM renderer, was the pane's steady cost
   *  (~30 % of a core per working pane, r3-12-01). Now a trailing debounce:
   *  one repaint once a burst goes quiet (TUI_CLEANUP_QUIET_MS), at the
   *  latest TUI_CLEANUP_MAX_WAIT_MS after its first frame, so a ghost lives
   *  ≤ 1 s even under a spinner that never stops. */
  const tuiCleanup = new QuietRepaint(() => scheduleFullRedraw());

  function updateScrollState(): void {
    if (!term) return;
    const buf = term.buffer.active;
    const nowBottom = buf.baseY - buf.viewportY <= 1;
    atBottom = nowBottom;
    if (nowBottom) hasUnreadOutput = false;
  }

  function jumpToBottom(): void {
    term?.scrollToBottom();
    atBottom = true;
    hasUnreadOutput = false;
    term?.focus();
  }

  function triggerBellPulse(): void {
    bellPulse = false;
    if (bellTimer !== null) clearTimeout(bellTimer);
    queueMicrotask(() => {
      bellPulse = true;
      bellTimer = setTimeout(() => {
        bellTimer = null;
        bellPulse = false;
      }, 260);
    });
  }

  function paintPtyBytes(bytes: Uint8Array, alwaysRedraw = false, stream = 0, onParsed?: () => void): void {
    if (!term) return writes.push(bytes, onParsed, stream);
    if (!atBottom && bytes.byteLength > 0) hasUnreadOutput = true;
    const n = bytes.byteLength;
    // Under xterm 6.0 WebGL + DEC Mode 2026 synchronized output, dirty-row
    // tracking paints cleanly without periodic full-viewport repaints; keep
    // tuiCleanup strictly for the DOM fallback or explicit full-redraw paths.
    const redraw: (() => void) | null = alwaysRedraw
      ? scheduleFullRedraw
      : preferDom && !webglAddon
        ? pokeTuiCleanup
        : !webglAddon && n < TUI_FRAME_BYTES && hasCursorOrErase(bytes)
          ? scheduleFullRedraw
          : null;
    const after = onParsed && redraw ? () => { onParsed(); redraw(); } : (onParsed ?? redraw ?? undefined);
    writes.push(bytes, after, stream);
  }

  /** Repaint every visible row without rebuilding the shared glyph atlas. */
  function forceViewportRefresh(): void {
    if (!term) return;
    try {
      term.refresh(0, Math.max(0, term.rows - 1));
    } catch {
      /* disposed mid-frame */
    }
  }

  /** Coalesce full-viewport redraws onto one animation frame per burst of PTY
   *  output so multi-chunk TUI updates pay one repaint, not N. */
  function scheduleFullRedraw(): void {
    if (tuiRefreshRaf !== null) return;
    tuiRefreshRaf = requestAnimationFrame(() => {
      tuiRefreshRaf = null;
      forceViewportRefresh();
    });
  }

  /** Agent-pane clean-up hook (runs when a frame finished parsing). */
  function pokeTuiCleanup(): void {
    tuiCleanup.poke();
  }

  /** Load the WebGL renderer when this terminal wants it and the window's GPU
   *  budget allows; otherwise xterm keeps its DOM renderer. */
  function attachWebgl(): void {
    if (!term || webglAddon || !webglWanted || localView) return;
    if (liveWebgl >= gpuLimit()) return;
    try {
      const webgl = new WebglAddon();
      // xterm itself waits 3 s for `webglcontextrestored` after a loss and,
      // when the context comes back, rebuilds its atlas and redraws. Only a
      // context that stays lost lands here: drop to the DOM renderer (never a
      // black canvas), repaint, and retry the GPU a couple of times later
      // (GPU reset / wake from sleep usually recovers).
      webgl.onContextLoss(() => {
        dropWebgl(webgl);
        forceViewportRefresh();
        scheduleWebglRetry();
      });
      term.loadAddon(webgl);
      webglAddon = webgl;
      liveWebgl++;
      softwareGpu ??= softwareRendering(term.element);
      if (gpuLimit() === 0) dropWebgl();
    } catch {
      // WebGL2 unavailable (headless, blocked GPU): DOM renderer.
      webglAddon = null;
    }
  }

  function cancelWebglIdle(): void {
    if (webglIdleTimer !== null) {
      clearTimeout(webglIdleTimer);
      webglIdleTimer = null;
    }
  }

  /** Keep WebGL2 contexts alive across brief Cmd+Tab / tab switches (15 s
   *  grace timer) so returning never flashes while releasing GPU textures
   *  promptly when hidden. */
  const WEBGL_HIDDEN_DISPOSE_MS = Math.min(WEBGL_HIDE_GRACE_MS, 15_000);
  function disposeWebglAfterIdle(): void {
    if (!webglAddon || webglIdleTimer !== null) return;
    webglIdleTimer = setTimeout(() => {
      webglIdleTimer = null;
      if (webglAddon && (!onScreen || document.visibilityState !== 'visible')) {
        dropWebgl();
      }
    }, WEBGL_HIDDEN_DISPOSE_MS);
  }

  /** Dispose the WebGL renderer (xterm falls back to DOM) and release its
   *  slot in the budget. */
  function dropWebgl(which: WebglAddon | null = webglAddon): void {
    cancelWebglIdle();
    if (!which) return;
    try {
      which.dispose();
    } catch {
      /* already disposed */
    }
    if (webglAddon === which) {
      webglAddon = null;
      releaseGpuSlot();
    }
  }

  function scheduleWebglRetry(): void {
    if (webglRetryTimer !== null || webglRetries >= WEBGL_MAX_RETRIES) return;
    const delay = Math.min(WEBGL_RETRY_MS * 2 ** webglRetries, WEBGL_RETRY_MAX_MS);
    webglRetries++;
    webglRetryTimer = setTimeout(() => {
      webglRetryTimer = null;
      if (!term || webglAddon || !webglWanted) return;
      attachWebgl();
      if (webglAddon) forceViewportRefresh();
      // Still DOM with a free slot: the context could not be created yet
      // (GPU still waking). A full budget hands the slot over when one frees.
      else if (liveWebgl < gpuLimit()) scheduleWebglRetry();
    }, delay);
  }

  /** The user is back (window focus, page visible, pane on screen or
   *  focused): try the GPU again now and restart the backoff. */
  function retryWebglNow(): void {
    if (!term || !webglWanted || webglAddon) return;
    cancelWebglRetry();
    webglRetries = 0;
    attachWebgl();
    if (webglAddon) forceViewportRefresh();
  }

  function cancelWebglRetry(): void {
    if (webglRetryTimer !== null) clearTimeout(webglRetryTimer);
    webglRetryTimer = null;
  }


  /** Open (or re-focus) the find bar — ⌘F, the pane header's search button.
   *  Re-opening selects the query so typing replaces it. */
  export function openFind(): void {
    if (!findOpen && findQuery) refreshFind();
    findOpen = true;
    queueMicrotask(() => {
      findInput?.focus();
      findInput?.select();
    });
  }
  // The find input owns ⌘F while focused (the xterm textarea just blurred):
  // without this a second ⌘F from the bar opened the page-wide find on top.
  function onFindFocus(): void {
    keyContext.openFind = openFind;
  }
  function onFindBlur(): void {
    if (keyContext.openFind === openFind) keyContext.openFind = null;
  }
  // Pane ownership (findRank): the active session pane takes ⌘F while it is
  // bound and on screen, even with focus elsewhere. A parked / switched-away
  // engine leaves `term` null (rank 0); a hidden page (display:none keep-alive)
  // fails checkVisibility.
  $effect(() => {
    const r = findRank;
    if (r <= 0) return;
    return registerFindOwner({
      rank: () => {
        if (!term || !container?.isConnected) return 0;
        const el = container as HTMLElement & { checkVisibility?: (o?: object) => boolean };
        const shown = typeof el.checkVisibility === 'function' ? el.checkVisibility({ visibilityProperty: true }) : el.offsetParent !== null;
        return shown ? r : 0;
      },
      pane: () => container?.closest('.pane') ?? container ?? null,
      open: openFind,
    });
  });

  // Local find is a whole-buffer SearchAddon pass (13–19 ms over 10k lines
  // incl. up to 1000 decorations, SA-12) — debounce it like the server search,
  // and skip the highlight-all decorations for a 1-character query (matches
  // nearly everything; Enter still highlights).
  const LOCAL_FIND_DEBOUNCE_MS = 100;
  let localFindTimer: ReturnType<typeof setTimeout> | null = null;
  function cancelLocalFind(): void {
    if (localFindTimer !== null) {
      clearTimeout(localFindTimer);
      localFindTimer = null;
    }
  }
  function searchOpts(decorate: boolean) {
    return {
      caseSensitive: findCaseSensitive,
      regex: findRegex,
      ...(decorate ? { decorations: searchDecorations } : {}),
    };
  }
  function clearLocalHighlights(): void {
    // xterm's clearDecorations leaves a pending onWriteParsed refresh alive.
    // It would search an empty query 200 ms later and clear a new selection.
    (search as { _highlightTimeout?: { clear?: () => void } } | null)?._highlightTimeout?.clear?.();
    search?.clearDecorations();
  }
  function runLocalSearch(q: string, newer: boolean, decorate: boolean): boolean {
    if (!search || !q) return false;
    try {
      return newer ? search.findNext(q, searchOpts(decorate)) : search.findPrevious(q, searchOpts(decorate));
    } catch {
      // Invalid regexes throw before xterm clears the previous match.
      term?.clearSelection();
      return false;
    }
  }
  function scheduleLocalFind(): void {
    cancelLocalFind();
    if (!findQuery) {
      clearLocalHighlights();
      localIdx = -1;
      localCount = 0;
      localMiss = false;
      return;
    }
    localFindTimer = setTimeout(() => {
      localFindTimer = null;
      const q = findQuery;
      if (!search || !q) return;
      // xterm caches highlights by text even when the same text now
      // means a different regex/case mode, or a preview had no highlights.
      clearLocalHighlights();
      localIdx = -1;
      localCount = 0;
      const found = runLocalSearch(q, false, q.length >= 2);
      if (q.length === 1) clearLocalHighlights();
      localMiss = !found;
      if (!found && serverMatches.length > 0 && serverMatchIdx < 0) goToServerMatch(serverMatches.length - 1);
    }, LOCAL_FIND_DEBOUNCE_MS);
  }
  /** The last local pass found nothing in the client's buffer. */
  let localMiss = $state(false);
  /** The find bar's local status text ("3/12", "12+", "No results" or ''),
   *  rendered into ONE always-mounted live region. */
  const findLocalStatus = $derived(
    findQuery && localCount > 0
      ? localIdx >= 0 ? `${localIdx + 1}/${localCount}` : `${localCount}+`
      : findQuery && localMiss && !serverSearchPending && serverMatches.length === 0
        ? 'No results'
        : '',
  );

  /** Drop the find bar's state and highlights; `parkFor` keeps its open/query for that session. */
  function resetFind(parkFor: string | null = null): void {
    parkFind(parkFor, { open: findOpen, query: findQuery, caseSensitive: findCaseSensitive, regex: findRegex });
    findOpen = false;
    if (keyContext.openFind === openFind && document.activeElement === findInput) keyContext.openFind = null;
    cancelLocalFind();
    clearLocalHighlights();
    localIdx = -1;
    localCount = 0;
    localMiss = false;
    // Clear server-side results so they don't linger on next open.
    serverMatches = []; serverMatchIdx = -1; serverSearchPending = false; serverSearchQueue = [];
    if (serverSearchTimer !== null) clearTimeout(serverSearchTimer);
    serverSearchTimer = null;
  }

  function closeFind(): void {
    resetFind();
    term?.focus();
    // onTermSelection skipped the textarea mirror while find drove the
    // selection; restore it so Edit ▸ Copy (native ⌘C) takes the last hit.
    const ta = term?.textarea;
    const text = term?.hasSelection() ? term.getSelection() : '';
    onselection?.(text);
    if (ta && !composing) {
      ta.value = text;
      if (text) ta.select();
    }
  }

  // Every match gets a fill — without matchBackground the addon paints
  // nothing in the viewport (only the overview ruler, which this terminal
  // doesn't show), so "highlight all" was invisible. xterm decorations take
  // #RRGGBB only, hence literals picked per scheme rather than tokens.
  const searchDecorations = $derived(
    effScheme === 'dark'
      ? {
          matchBackground: '#4a3d12',
          matchBorder: '#8a6d1f',
          matchOverviewRuler: '#febc2e',
          activeMatchBackground: '#8a5a00',
          activeMatchBorder: '#ff9f0a',
          activeMatchColorOverviewRuler: '#ff9f0a',
        }
      : {
          matchBackground: '#fff0b3',
          matchBorder: '#e0bb00',
          matchOverviewRuler: '#febc2e',
          activeMatchBackground: '#ffc966',
          activeMatchBorder: '#ff9f0a',
          activeMatchColorOverviewRuler: '#ff9f0a',
        },
  );

  function findNext(newer = false): void {
    if (findQuery === '') return;
    if (localFindTimer !== null) clearLocalHighlights();
    cancelLocalFind();
    const found = runLocalSearch(findQuery, newer, true);
    localMiss = !found;
    if (!found && serverMatches.length > 0) {
      goToServerMatch(newer ? serverMatchIdx + 1 : serverMatchIdx < 0 ? serverMatches.length - 1 : serverMatchIdx - 1);
    }
  }

  function clearFindQuery(): void {
    findQuery = '';
    cancelLocalFind();
    clearLocalHighlights();
    localIdx = -1;
    localCount = 0;
    localMiss = false;
    serverMatches = []; serverMatchIdx = -1; serverSearchPending = false; serverSearchQueue = [];
    if (serverSearchTimer !== null) clearTimeout(serverSearchTimer);
    serverSearchTimer = null;
    findInput?.focus();
  }

  function onFindKey(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      findNext(e.shiftKey);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      closeFind();
    } else if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && serverMatches.length > 0) {
      e.preventDefault();
      const down = e.key === 'ArrowDown';
      goToServerMatch(serverMatchIdx < 0 ? (down ? 0 : serverMatches.length - 1) : serverMatchIdx + (down ? 1 : -1));
    }
  }

  // Native OSC8 has xterm priority; text links supplement it without ever
  // interpreting output as a shell command or application route. A file link
  // is resolved on click against the session's folders (lib/pathLinks/open.ts).
  function localFileContext(): { target: PathLinkTarget; allowed: boolean } {
    const session = ws.getSession(sessionId);
    const liveCwd = termSessionP5.liveShellCwd(sessionId) ?? session?.cwd;
    const extraRoots = session?.cwd && liveCwd && session.cwd !== liveCwd ? [session.cwd] : undefined;
    const isLocalKind = session?.kind === 'agent' || ((session?.kind as string) === 'shell' && session?.provider !== 'k8s' && !session?.connection_id);
    return { target: { sessionId, cwd: liveCwd, extraRoots, workspaceId: session?.workspace_id }, allowed: !shareToken && !socketFactory && isLocalKind };
  }
  const rowLinkCache = new RowLinkCache<(TerminalLink & { startX: number; endX: number })[]>(256);
  let hoveredLink: VerifiedTerminalLink | null = null; // the right-click target (onLinkMenu)
  let hoverProbeTimer: ReturnType<typeof setTimeout> | null = null;
  const cancelHoverProbe = () => { if (hoverProbeTimer !== null) { clearTimeout(hoverProbeTimer); hoverProbeTimer = null; } };
  function cachedLinksForRow(buffer: Terminal['buffer']['active'], row: number, allowFiles: boolean) {
    const idx = row - 1, line = buffer.getLine(idx);
    if (!line) return [];
    const nextLine = buffer.getLine(idx + 1), lineText = line.translateToString(true), nextText = nextLine ? nextLine.translateToString(true) : '';
    if (!line.isWrapped && !nextLine?.isWrapped && lineText.length < Math.max(16, (term?.cols ?? 80) - 4) && !/^[ \t]/.test(lineText) && !/^[ \t]/.test(nextText)) {
      const key = `${allowFiles ? 1 : 0}\0${lineText}`, cached = rowLinkCache.get(key);
      if (cached) return cached.map((h) => ({ ...h, range: { start: { x: h.startX, y: row }, end: { x: h.endX, y: row } } }));
      const hits = terminalLinksForRow(buffer, row, allowFiles);
      if (hits.every((h) => h.range.start.y === row && h.range.end.y === row)) rowLinkCache.set(key, hits.map((h) => ({ ...h, startX: h.range.start.x, endX: h.range.end.x })));
      return hits;
    }
    return terminalLinksForRow(buffer, row, allowFiles);
  }
  function activateLink(event: MouseEvent, link: VerifiedTerminalLink): void {
    event.preventDefault();
    if (event.button !== 0) return;
    if (link.kind === 'url') { if (socketFactory) { void copyWithToast(link.text, 'the link'); return; } void openExternal(link.text); }
    else if (!event.ctrlKey && localFileContext().allowed) void activatePathLink(link, localFileContext().target);
  }
  function pasteTextWithGuard(
    pastedText: string,
    targetTerminal: XTerm | null,
    targetSession: string,
    targetSocket: WebSocket | null,
    targetTransform: typeof transformFrame,
  ): void {
    const canDeliver = () =>
      !readOnly && term === targetTerminal && sessionId === targetSession &&
      sock === targetSocket && targetSocket?.readyState === WebSocket.OPEN &&
      transformFrame === targetTransform;
    const bpLive = typeof p5Bridge !== 'undefined' ? p5Bridge.bracketedPasteStatus() : null;
    const bpMode = Boolean(targetTerminal?.modes?.bracketedPasteMode ?? bpLive?.enabled);
    const check = inspectPasteSafety(pastedText, { bracketedPasteMode: bpMode });
    if (!check.needsConfirm) { if (canDeliver()) targetTerminal?.paste(pastedText); return; }
    const dialog = pasteReviewDialog(check);
    void confirmer
      .ask(dialog.body, { title: dialog.title, confirmLabel: dialog.confirmLabel, danger: dialog.danger })
      .then((ok) => { if (ok && canDeliver()) targetTerminal?.paste(pastedText); });
  }
  function pasteFromClipboard(): void {
    if (readOnly) return;
    const targetTerminal = term, targetSession = sessionId, targetSocket = sock, targetTransform = transformFrame;
    const read = navigator.clipboard?.readText;
    if (!read) { toasts.info('Paste with ⌘V', 'Clipboard read isn’t available in this browser context.'); return; }
    read.call(navigator.clipboard).then((t) => {
      if (t) pasteTextWithGuard(t, targetTerminal, targetSession, targetSocket, targetTransform);
    }).catch(() => { toasts.info('Paste with ⌘V', 'Allow clipboard access or press ⌘V to paste.'); });
  }
  function onLinkMenu(e: MouseEvent): void {
    if (hoveredLink?.kind === 'file' && localFileContext().allowed) { showPathLinkMenu(e, hoveredLink, localFileContext().target); return; }
    if (hoveredLink?.kind === 'url' && e.ctrlKey) { e.preventDefault(); return; }
    const hasSel = !!term?.hasSelection();
    const url = hoveredLink?.kind === 'url' ? hoveredLink.text : null;
    const items: MenuItem[] = [
      ...(url ? [{ label: 'Open link', icon: 'external', action: () => { if (socketFactory) void copyWithToast(url, 'the link'); else void openExternal(url); } }, { label: 'Copy link', icon: 'link', action: () => void copyWithToast(url, 'the link') }, { separator: true }] : []),
      { label: 'Copy', icon: 'copy', hint: '⌘C', disabled: !hasSel, action: () => { const s = term?.getSelection(); if (s) void copyText(s); } },
      ...(hasSel ? [{ label: 'Copy clean command', icon: 'copy', action: () => { const s = term?.getSelection(); if (s) void copyWithToast(cleanCommandForCopy(s), 'Clean command copied'); } }] : []),
      ...(!readOnly ? [{ label: 'Paste', icon: 'note', hint: '⌘V', action: () => pasteFromClipboard() }] : []),
      { separator: true },
      { label: 'Select all', hint: '⌘A', action: () => term?.selectAll() },
      ...(hasSel ? [{ label: 'Clear selection', icon: 'x', action: () => clearGuardedSelection(term) }] : []),
      { label: 'Find in terminal', icon: 'search', hint: '⌘F', action: () => openFind() },
      { label: 'Filter commands', icon: 'search', action: () => { cmdSearchOpen = true; } },
    ];
    ctxMenu.show(e, items);
  }

  function hoverTerminalLink(hit: VerifiedTerminalLink | null) {
    if (!hit) { cancelHoverProbe(); hoveredLink = null; term?.element?.removeAttribute('title'); return; }
    const { target } = localFileContext();
    hoveredLink = hit; cancelHoverProbe();
    if (hit.resolvedPath) term?.element?.setAttribute('title', `${hit.resolvedPath}${hit.isDir ? ' (folder)' : ''} — right-click for more`);
    else if (hit.path) {
      term?.element?.setAttribute('title', hit.path);
      hoverProbeTimer = setTimeout(() => { hoverProbeTimer = null; if (hoveredLink === hit && writes.backlog === 0) hoverPathLink(hit, target, (title) => { if (hoveredLink === hit) term?.element?.setAttribute('title', title); }); }, 200);
    } else term?.element?.setAttribute('title', hit.text);
  }

  function makeLinkProvider(engine: Terminal): LinkProvider {
    const toXtermLink = (hit: VerifiedTerminalLink & { range: { start: { x: number; y: number }; end: { x: number; y: number } } }) => ({
      text: hit.text, range: hit.range, decorations: { pointerCursor: true, underline: true },
      ...textLinkHandlers(engine, hit),
    });
    return {
      provideLinks(row, callback) {
        const buffer = term?.buffer.active;
        if (!buffer) return callback(undefined);
        const context = localFileContext();
        const hits = cachedLinksForRow(buffer, row, context.allowed);
        // A negative first-pass lookup says nothing about other repository
        // roots. Register recognized paths immediately. Only the hovered or
        // clicked path needs a lookup, and the resolver verifies it before use.
        callback(hits.length ? hits.map((hit) => {
          const known = hit.path && getCachedPathLink(hit.path, context.target);
          return toXtermLink(known && known.exists && known.path
            ? { ...hit, resolvedPath: known.path, isDir: known.is_dir }
            : hit);
        }) : undefined);
      },
    };
  }

  // ── Engine lifecycle: build / bind / park / adopt ─────────────────────────
  // The ENGINE is the xterm (+ fit/search addons), its socket and that
  // socket's flow state. A component instance binds its own handlers to the
  // engine it currently shows (bindTerm); a keepAlive Terminal parks the
  // engine on unmount / session switch (termPark.ts) instead of disposing
  // it, and adopts a parked engine for its session instead of building one.

  /** Undo for bindTerm(): its handlers close over THIS component instance,
   *  so they must not travel with a parked engine. */
  let termBindings: (() => void) | null = null;

  function initialTermFontSize(): number {
    const base = untrack(() => effFontSize);
    if (untrack(() => viewport.navDrawer) || !container || container.clientWidth < 1) return base;
    const estCols = container.clientWidth / (base * 0.6);
    if (estCols >= MIN_FIT_COLS) return base;
    return Math.max(11, Math.max(11, Math.min(13, Math.floor((base * estCols) / MIN_FIT_COLS))) + untrack(() => ui.termFontSize) - 13);
  }

  function buildTerm(): void {
    const initFont = initialTermFontSize(); fittedFontSize = initFont;
    const initThemeKey = `${untrack(() => ui.theme)}:${untrack(() => effScheme)}`;
    lastAppliedThemeKey = initThemeKey;
    const t = new Terminal({ fontFamily: untrack(() => ui.termFontStack), fontSize: initFont,
      cursorStyle: 'bar', cursorWidth: 2, cursorBlink: true, allowProposedApi: true,
      rescaleOverlappingGlyphs: true,
      lineHeight: 1.0,
      letterSpacing: 0,
      scrollback: untrack(() => scrollback),
      smoothScrollDuration: 0,
      fastScrollSensitivity: 5,
      theme: untrack(() => terminalTheme(ui.theme, untrack(() => effScheme))),
      macOptionIsMeta: untrack(() => ui.termOptionAsMeta),
      screenReaderMode: untrack(() => ui.termScreenReader),
      macOptionClickForcesSelection: true,
    });
    fit = new FitAddon();
    search = new SearchAddon();
    t.loadAddon(fit);
    t.loadAddon(search);
    t.open(container);
    term = t;
  }

  // Shift+Enter must insert a newline in the agent's composer, not submit.
  // xterm emits plain `\r` for Enter regardless of Shift, and `\r` is what
  // claude/codex read as "submit". Intercept Shift+Enter and send `\x1b\r`
  // (ESC+CR) instead — the same sequence Option/Meta+Enter produces (with
  // macOptionIsMeta on, the default), which these TUIs treat as a newline.
  // Plain Enter is left untouched, so it still submits.
  // One-time pointer for non-US layouts: ⌥ is Meta by default, so ⌥L (@ on
  // a German Mac) types nothing. The first such chord says so and offers the
  // switch (lib/optionMetaHint.ts). Never changes what the key does.
  const optionMetaHintDeps = {
    optionAsMeta: () => ui.termOptionAsMeta,
    shown: () => {
      try {
        return localStorage.getItem(OPTION_META_HINT_KEY) === '1';
      } catch {
        return true; // no storage → don't nag on every launch
      }
    },
    markShown: () => {
      try {
        localStorage.setItem(OPTION_META_HINT_KEY, '1');
      } catch {
        /* private mode */
      }
    },
    show: (ch: string) =>
      toasts.push(
        'info',
        'Option is set to act as Meta',
        `⌥ sends Meta in terminals, so “${ch}” wasn’t typed. Turn it off to type your keyboard layout’s ⌥ characters (Settings → Appearance).`,
        12000,
        { action: { label: 'Turn off Option-as-Meta', run: () => ui.setTermOptionAsMeta(false) } },
      ),
  };

  function termKeyHandler(e: KeyboardEvent): boolean {
    // Keep Enter with the IME, including WebKit's compatibility key.
    if (e.isComposing || e.keyCode === 229) return e.key !== 'Enter';
    if (!readOnly) noteTerminalKey(e, optionMetaHintDeps);
    if (
      e.type === 'keydown' &&
      e.key === 'Enter' &&
      e.shiftKey &&
      !e.ctrlKey &&
      !e.metaKey &&
      !e.altKey
    ) {
      // preventDefault is essential: returning false alone stops xterm's
      // `\r`, but the browser's default Enter-in-textarea would still insert
      // a `\n` that xterm forwards — and claude reads that `\n` as submit.
      // Prevent the default so ONLY our newline sequence is sent.
      e.preventDefault();
      e.stopPropagation();
      if (!readOnly) onTermData('\x1b\r', true);
      return false; // suppress xterm's default `\r` (which would submit)
    }

    // Copy (⌘C / Ctrl+Shift+C / ⌥⌘C): mirror selection to xterm's hidden textarea
    // so native copy works without clipboard permissions; fall back to copyText.
    if (e.type === 'keydown' && (e.key === 'c' || e.key === 'C' || (e.altKey && e.code === 'KeyC'))) {
      const chord = (e.metaKey && !e.ctrlKey) || (e.ctrlKey && e.shiftKey && !e.metaKey);
      if (chord && term?.hasSelection()) {
        const sel = term.getSelection();
        if (sel) {
          const ta = term.textarea;
          if (ta && !composing && ta.value !== sel) {
            ta.value = sel;
            ta.select();
          }
          copySawEvent = false;
          e.stopPropagation();
          if (!e.metaKey || e.altKey) {
            e.preventDefault();
            try {
              document.execCommand('copy');
            } catch {
              /* fall back below */
            }
          }
          setTimeout(() => {
            if (copySawEvent) return;
            void copyText(sel).then((ok) => {
              if (!ok) {
                toasts.error(
                  'Couldn’t copy',
                  'The browser refused the clipboard write. Select the text and copy it manually with right-click → Copy.',
                );
              }
            });
          }, 80);
          return false;
        }
      }
    }

    // Paste (Ctrl+Shift+V): programmatic clipboard read (⌘V uses native paste event).
    if (e.type === 'keydown' && e.key.toLowerCase() === 'v' && e.ctrlKey && e.shiftKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      e.stopPropagation();
      pasteFromClipboard();
      return false;
    }
    return true;
  }

  function onTermData(data: string, forceUser = false): void {
    if (readOnly) return;
    const user = forceUser || !terminalReply(data);
    if (user && dormantView && exitCode !== null) {
      resumeCtl.beginResume(false);
      resumeCtl.recordInput(data, false);
      exitCode = null; dormantView = false; connect({ view: false });
      return;
    }
    if (user && typeof resumeCtl !== 'undefined' && resumeCtl.active) {
      if (resumeCtl.recordInput(data, false).action !== 'send') return;
    }
    if (user) {
      if (typeof p5Bridge !== 'undefined' && p5Bridge.isWriterReadOnly) return;
      keyLat?.input(performance.now());
      if (typeof termOutputScheduler !== 'undefined') termOutputScheduler.notifyKeystroke(paneSchedId);
      if (typeof p5Bridge !== 'undefined') p5Bridge.noteUserKeystroke(data, performance.now());
      if (typeof lastKeystrokeAt === 'number') lastKeystrokeAt = performance.now();
    }
    if (user && typeof sendTrackedUserInput === 'function') sendTrackedUserInput(data);
    else for (const frame of inputFrames(data, user, !!socketFactory)) sendJson(frame);
    if (user) resyncOnInput();
  }

  function onTermSelection(): void {
    if (!term) return;
    // The find bar drives the selection (each step selects its hit): leave
    // the textarea and the clipboard alone — the mirror's select() must not
    // compete with the find input, and copy-on-select would overwrite the
    // clipboard with every hit. closeFind re-mirrors.
    if (findOpen && document.activeElement !== term.textarea) return;
    const text = term.hasSelection() ? term.getSelection() : ''; onselection?.(text);

    // Mirror selection into xterm's hidden textarea so native ⌘C / Edit ▸ Copy works.
    const ta = term.textarea;
    if (ta && !composing) {
      ta.value = text;
      if (text) ta.select();
    }
    if (!restoringSelection && ui.termCopyOnSelect && text) void copyText(text);
  }

  function onTermBinary(data: string): void {
    if (readOnly) return;
    // raw binary path (e.g. some IME flows) — bytes are latin1 in a string
    const bytes = new Uint8Array(data.length);
    for (let i = 0; i < data.length; i++) bytes[i] = data.charCodeAt(i) & 0xff;
    sendJson({ type: 'input', data: bytesToBase64(bytes) });
  }

  // The textarea is the IME's scratch space during composition; the
  // selection mirror above must not touch it while a composition is open.
  function onCompStart(): void {
    composing = true;
  }
  function onCompEnd(): void {
    composing = false;
  }

  function onTermFocus(): void {
    keyContext.terminalFocused = true;
    keyContext.openFind = openFind;
    if (typeof termOutputScheduler !== 'undefined') termOutputScheduler.setFocused(paneSchedId);
    if (typeof p5Bridge !== 'undefined') p5Bridge.setVisibility('focused');
    // Focus can come from a sheet, tab restore or a tap to select text.
    // Only deliberate input and the takeover action move an occupied grid.
    gridSync.onWindowBack();
    // The pane the user works in renders on the GPU (L4): take a slot from
    // the least recently focused terminal when the budget is full.
    gpuClient.lastFocus = performance.now();
    flow.hold(false);
    cancelWebglIdle();
    onCompactWake();
    if (term && webglWanted && !webglAddon) {
      stealGpuSlotFor(gpuClient);
      retryWebglNow();
    }
  }
  function onTermBlur(): void {
    if (typeof termOutputScheduler !== 'undefined') termOutputScheduler.setPriority(paneSchedId, 'background');
    if (typeof p5Bridge !== 'undefined') p5Bridge.setVisibility(typeof document !== 'undefined' && document.hidden ? 'hidden' : 'visible');
    if (keyContext.openFind !== openFind) return;
    keyContext.terminalFocused = false;
    keyContext.openFind = null;
  }

  /** Attach this instance's handlers to the current xterm. */
  function bindTerm(): void {
    const t = term;
    if (!t) return;
    const linkProvider = t.registerLinkProvider(makeLinkProvider(t));
    t.attachCustomKeyEventHandler(termKeyHandler);
    commands = claimOnAttach ? commandMarks(t, (value) => { hasMarks = value; }) : undefined;
    const subs = [
      t.onData((data) => onTermData(data)),
      t.onSelectionChange(onTermSelection),
      t.onBinary(onTermBinary),
      t.onScroll(updateScrollState),
      ...(t.buffer?.onBufferChange ? [t.buffer.onBufferChange((buf) => { if (buf.type === 'normal' && pendingParkAnchor) applyPendingParkAnchor(t, false); })] : []),
      t.onBell(() => { if (p5Bridge.shouldAlertBell()) triggerBellPulse(); }),
      { dispose: guardSelection(t) },
      bindLinkOwner(t, { allowFiles: () => localFileContext().allowed, activate: activateLink, hover: hoverTerminalLink }),
      { dispose: claimUrlPress(t, () => hoveredLink?.kind === 'url') },
    ];
    updateScrollState();
    if (keyLat) subs.push(t.onRender(() => keyLat?.rendered(performance.now())));
    // The find bar's "3/12" (fires only for decorated passes — 2+ chars).
    if (search) {
      subs.push(
        search.onDidChangeResults(({ resultIndex, resultCount }) => {
          localIdx = resultIndex;
          localCount = resultCount;
        }),
      );
    }
    const textarea = t.textarea;
    textarea?.addEventListener('compositionstart', onCompStart);
    textarea?.addEventListener('compositionend', onCompEnd);
    textarea?.addEventListener('focus', onTermFocus);
    textarea?.addEventListener('blur', onTermBlur);
    // Focused before these listeners existed (auto-focus on mount): record it
    // now, or ⌃-keys, ⌘F find and terminal zoom miss the focused terminal.
    if (textarea && document.activeElement === textarea) {
      keyContext.terminalFocused = true;
      keyContext.openFind = openFind;
    }
    termBindings = () => {
      commands?.dispose(); commands = undefined;
      hoveredLink = null; cancelHoverProbe(); linkProvider.dispose(); t.attachCustomKeyEventHandler(() => true);
      for (const sub of subs) sub.dispose();
      textarea?.removeEventListener('compositionstart', onCompStart); textarea?.removeEventListener('compositionend', onCompEnd);
      textarea?.removeEventListener('focus', onTermFocus); textarea?.removeEventListener('blur', onTermBlur);
    };
  }

  function unbindTerm(): void { termBindings?.(); termBindings = null; composing = false; }

  /** Close the socket and dispose the xterm (the non-parking teardown). */
  function disposeEngine(): void {
    if (typeof unbindOutputSched === 'function') { unbindOutputSched(); unbindOutputSched = null; }
    cancelHoverProbe(); writes.dropQueued(); closedByUs = true;
    sock?.close(); sock = null;
    dropWebgl(); touchGesture.cancel();
    term?.dispose(); term = fit = search = null;
    pendingParkAnchor = null;
    parkGap = null;
    parkGapRestoring = false;
    resumeCtl.reset();
    if (typeof inputRecovery !== 'undefined') inputRecovery.reset();
  }

  /** Worth parking: a settled, live, attached stream (its first snapshot
   *  applied). Anything else simply reconnects next time. */
  function canPark(): boolean {
    return !!term?.element && !!fit && !!search && !!sock && sock.readyState === WebSocket.OPEN
      && engineIdentity === parkIdentity && connectedSid !== null && snapshotEpoch !== null && exitCode === null;
  }

  /** Hand the engine to the parking lot (caller checked canPark and already
   *  ran unbindTerm). The xterm keeps parsing, detached, with no GPU
   *  context and at most the daemon's history depth (4,000 lines); cache-budget
   *  pressure trims lowest-priority parked panes on demand and records a gap. */
  function parkEngine(): void {
    const t = term!;
    const key = connectedSid!;
    const parkAnchor = captureOrPreserveParkAnchor(t, pendingParkAnchor);
    const existingGap = parkGap;
    dropWebgl();
    const parkDepth = parkScrollbackTarget(t.options.scrollback);
    if ((t.options.scrollback ?? 0) > parkDepth) t.options.scrollback = parkDepth;
    // Park at the PTY's grid, not at whatever passing size the leaving layout
    // measured: a parked engine keeps parsing the TUI's cursor moves for
    // minutes, and at the wrong size they land on the wrong cells (G1).
    let needsCompact = localReflowed || compactDeferred;
    compactDeferred = false;
    compactQueue.cancel(compactClient);
    // A parked engine keeps parsing what arrives but stops acknowledging it
    // (perf F9): the daemon sends at most one credit window, and a session
    // that overflowed meanwhile is caught up with ONE snapshot on adopt.
    flow.hold(true);
    const parked = mirroring() && gridSync.pty ? gridSync.pty : { cols: lastCols, rows: lastRows };
    if (parked.cols > 0 && parked.rows > 0 && (t.cols !== parked.cols || t.rows !== parked.rows)) {
      try {
        t.resize(parked.cols, parked.rows);
        needsCompact = true;
      } catch {
        /* disposed mid-park */
      }
    }
    localReflowed = false;
    onTermBlur();
    t.clearSelection(); if (t.textarea) t.textarea.value = ''; onselection?.('');
    // Out of the document entirely: xterm's IntersectionObserver pauses the
    // renderer, nothing lays it out, and no page query (or e2e locator) can
    // find a second `.xterm` for the same pane.
    t.element?.remove();
    const e: ParkedEngine = {
      term: t,
      fit: fit!,
      search: search!,
      sock: sock!,
      flow,
      writes,
      compactPending,
      resyncPending,
      snapshotEpoch,
      status: null,
      exitCode,
      lastCols,
      lastRows,
      needsCompact: needsCompact && preferDom,
      grid: gridSync.pty ? { ...gridSync.pty, owner: gridSync.owner } : null, gridDirty: gridSync.owed, lastFocus: autoFocus ? Math.max(gpuClient.lastFocus, performance.now()) : gpuClient.lastFocus,
      parkAnchor,
      historyGap: existingGap,
    };
    if (typeof unbindOutputSched === 'function') { unbindOutputSched(); unbindOutputSched = null; }
    wireParked(key, e, typeof p5Bridge !== 'undefined' && p5Bridge.isBuildActive);
    termPark.put(key, e);
    term = null;
    fit = null;
    search = null;
    sock = null;
    connected = false;
    connectedSid = null;
    if (typeof dismissParkGap === 'function') dismissParkGap();
    flow = new TermFlow(flowSink);
    writes = new WriteQueue(writeSink, flow, canSendNow, (fn) => queueMicrotask(fn));
    if (typeof bindOutputScheduler === 'function') bindOutputScheduler();
    invalidateFitCache();
  }

  /** Take over the engine parked for `sid`, if any: same socket, same flow
   *  stream, same buffer — nothing to replay. */
  function adoptEngine(sid: string): boolean {
    const e = termPark.take(sid);
    if (!e) return false;
    if (e.sock.readyState !== WebSocket.OPEN || !e.term.element) {
      disposeParked(e, sid);
      return false;
    }
    invalidateFitCache();
    rowLinkCache.clear();
    term = e.term;
    fit = e.fit;
    search = e.search;
    sock = e.sock;
    flow = e.flow;
    writes = e.writes;
    if (typeof termOutputScheduler !== 'undefined') termOutputScheduler.unregister(`parked:${sid}`);
    flow.setSink(flowSink);
    writes.rebind(writeSink, canSendNow);
    if (typeof bindOutputScheduler === 'function') bindOutputScheduler();
    // Report what was parsed while parked: the daemon sends what it held,
    // or ONE snapshot if the parked stream overflowed (perf F9).
    syncAckHold();
    wireSocket(e.sock);
    compactPending = e.compactPending;
    resyncPending = e.resyncPending;
    snapshotEpoch = e.snapshotEpoch;
    exitCode = e.exitCode;
    lastCols = e.lastCols;
    lastRows = e.lastRows;
    // Reflowed before parking: the forced sync in afterAdopt compacts.
    localReflowed = e.needsCompact;
    gridSync.pty = e.grid ? { cols: e.grid.cols, rows: e.grid.rows } : null;
    gridSync.owner = e.grid?.owner ?? 'none';
    gridSync.owed = e.gridDirty;
    pendingParkAnchor = e.parkAnchor ?? null;
    parkGap = e.historyGap ?? null;
    parkGapRestoring = false;
    // A snapshot the parked socket asked for has landed (or never will):
    // don't let that request suppress the rebuild this engine owes.
    gridSync.snapshotAsked = false; gpuClient.lastFocus = Math.max(gpuClient.lastFocus, e.lastFocus);
    keyLat?.reset();
    connectedSid = sid;
    engineIdentity = parkIdentity;
    closedByUs = false;
    connected = true;
    disconnected = false;
    reconnecting = false;
    reconnectAttempts = 0;
    e.term.clearSelection(); if (e.term.textarea) e.term.textarea.value = '';
    container.appendChild(e.term.element);
    // Host options may differ from the parker's (tile ↔ pane depth, theme
    // or font changed while parked).
    e.term.options.scrollback = scrollback;
    const adoptThemeKey = `${ui.theme}:${effScheme}`;
    lastAppliedThemeKey = adoptThemeKey;
    e.term.options.theme = terminalTheme(ui.theme, effScheme);
    if (e.term.options.fontFamily !== ui.termFontStack) e.term.options.fontFamily = ui.termFontStack;
    e.term.options.macOptionIsMeta = ui.termOptionAsMeta;
    e.term.options.screenReaderMode = ui.termScreenReader;
    if (e.status) onstatus?.(e.status);
    return true;
  }

  /** After adopting: take size authority like an attach would and sync the
   *  PTY to THIS host's box once it has laid out. No snapshot request. */
  function afterAdopt(): void {
    const memo = takeFind(connectedSid); // the find bar parked with this engine
    if (memo) [findOpen, findQuery, findCaseSensitive, findRegex] = [memo.open, memo.query, !!memo.caseSensitive, !!memo.regex];
    if (memo?.open) { scheduleLocalFind(); scheduleServerSearch(memo.query); }
    if (claimOnAttach && !readOnly) sendJson({ type: 'claim' });
    const adoptedTerm = term;
    requestAnimationFrame(() => {
      if (!term || term !== adoptedTerm || !connected) return;
      // The DOM renderer xterm fell back to when the WebGL addon was dropped
      // for parking may have painted a frame while detached, caching glyph
      // widths measured as 0 (offsetWidth of a detached node). When DOM is
      // still the renderer here, make it re-measure (clears its width cache).
      if (!webglAddon) {
        try {
          (term as unknown as { _core?: { _renderService?: { handleCharSizeChanged?: () => void } } })
            ._core?._renderService?.handleCharSizeChanged?.();
        } catch {
          /* private API moved — worst case is uneven glyph spacing until a font change */
        }
      }
      safeFit();
      const sameGrid = !!measuredGrid && measuredGrid.cols === lastCols && measuredGrid.rows === lastRows && !localReflowed && !gridSync.differs();
      if (!sameGrid) sendResize(true);
      else { container?.setAttribute('data-cols', String(term.cols)); container?.setAttribute('data-rows', String(term.rows)); }
      verifyFitSoon();
      forceViewportRefresh();
      const willRebuild = gridSync.owed && !gridSync.snapshotAsked && gridSync.owner === 'other';
      if (!willRebuild && typeof applyPendingParkAnchor === 'function') applyPendingParkAnchor(term, false);
      syncViewportScroll(term);
      wheelCtl?.syncScrollbar();
      // Restore a mirror without taking the active device’s grid.
      if (willRebuild) rebuildFromServer();
      gridSync.settle();
    });
  }

  /** Session switch in a keepAlive Terminal: park the old session's engine
   *  (or close it) and adopt / build one for `sid`. The new session never
   *  replays into the old one's buffer, and switching back is instant. */
  function switchEngine(sid: string): void {
    const hadFocus = !!term?.textarea && document.activeElement === term.textarea;
    // The find bar's hits (and its ring-buffer list) belong to the old session: park them with it.
    resetFind(canPark() ? connectedSid : null);
    findQuery = ''; findCaseSensitive = findRegex = false;
    unbindTerm();
    tuiCleanup.cancel();
    if (tuiRefreshRaf !== null) {
      cancelAnimationFrame(tuiRefreshRaf);
      tuiRefreshRaf = null;
    }
    if (canPark()) parkEngine();
    else disposeEngine();
    connected = false;
    disconnected = false;
    reconnecting = false;
    exitCode = null;
    dormantView = false;
    resumeCtl.reset();
    reconnectAttempts = 0;
    reading = null;
    preferredGrid = measuredGrid = null;
    gridSync.reset();
    phoneView = 'terminal';
    const adopted = adoptEngine(sid);
    if (!adopted) buildTerm();
    bindTerm();
    attachWebgl();
    if (adopted) afterAdopt();
    else connect();
    if (hadFocus) term?.focus();
  }

  // ── Effect 1: xterm init (re-runs when renderer mode flips)
  // This effect owns the engine for the component's lifetime: it builds (or,
  // with keepAlive, adopts a parked) xterm, binds handlers, the
  // ResizeObserver and the initial WS connection. It does NOT watch
  // `sessionId` — Effect 2 below handles switches. Renderer mode (RTL /
  // phone) IS tracked so an RTL toggle or a phone↔desktop layout flip
  // rebuilds with the right backend (a keepAlive terminal parks and
  // re-adopts itself, keeping its buffer).
  $effect(() => {
    // Tracked reads — the ONLY ones: toggling RTL / phone layout re-runs this
    // effect so the terminal is rebuilt with the correct renderer (WebGL vs DOM).
    const rtl = ui.rtlBidi;
    // Screen-reader support needs the DOM renderer: a WebGL canvas exposes no
    // text to assistive tech, so toggling it rebuilds like RTL does.
    const wantDom = viewport.navDrawer || FORCE_DOM_RENDERER || ui.termScreenReader || !!socketFactory; // rooms: DOM (WebGL drew tiny glyphs; termRoom.ts)
    // Everything else is untracked. Loading the WebGL addon (and the xterm
    // callbacks it fires synchronously) reads component state such as
    // `connected`; tracked, the socket opening re-ran this effect, whose
    // cleanup parks the engine (connected = false) and whose re-run adopts it
    // back (connected = true) — an endless park/adopt loop minting a WebGL
    // context per turn until Svelte aborted it (effect_update_depth_exceeded,
    // then a fatal reload; only where WebGL loads, e.g. WebKit).
    return untrack(() => mountEngine(rtl, wantDom));
  });

  /** Effect 1's body, run untracked (see above). Returns its teardown. */
  function mountEngine(rtl: boolean, wantDom: boolean): () => void {
    // Decided once per mount: the host's intent and transport are fixed for
    // a Terminal's lifetime (props may already read as torn down in cleanup).
    const parkable = untrack(() => keepAlive && !shareToken && !socketFactory);
    const adopted = parkable && untrack(() => adoptEngine(sessionId));
    if (!adopted) untrack(buildTerm);
    untrack(bindTerm);
    // Edit ▸ Select All (⌘A) while this terminal has focus selects the whole
    // BUFFER. xterm renders only the visible rows, so a DOM-level select-all
    // would grab just what is on screen.
    const unregisterSelectAll = registerSelectAll(container, () => {
      term?.selectAll();
      return true;
    });
    if (autoFocus && !readOnly && !viewport.navDrawer && isPageActive() && canAutoFocus(container)) {
      gpuClient.lastFocus = performance.now(); term?.focus();
    }
    // Renderer selection: WebGL2 on desktop (up to MAX_WEBGL_TERMINALS), DOM on phone/RTL/screen-reader.
    webglRetries = 0;
    webglWanted = !rtl && !wantDom;
    if (webglWanted) gpuClients.add(gpuClient);
    if (gpuLimit() === 0 && liveWebgl) stealGpuSlotFor(gpuClient);
    attachWebgl();
    const onGpuWake = (): void => { if (document.visibilityState === 'visible' && isPageActive()) { cancelWebglIdle(); if (onScreen) retryWebglNow(); } else if (webglAddon) disposeWebglAfterIdle(); };
    const onPageVis = (): void => {
      syncAckHold();
      const vis = document.visibilityState === 'visible' && isPageActive() && onScreen;
      p5Bridge.setVisibility(vis ? (document.activeElement === term?.textarea ? 'focused' : 'visible') : 'hidden');
      if (vis) onCompactWake();
    };
    document.addEventListener('visibilitychange', onPageVis);
    document.addEventListener('visibilitychange', onGpuWake);
    window.addEventListener('focus', onGpuWake);
    document.addEventListener('visibilitychange', gridSync.onWindowBack);
    window.addEventListener('focus', gridSync.onWindowBack);
    const gpuIo = typeof IntersectionObserver === 'function'
      ? new IntersectionObserver((entries) => {
          onScreen = entries[entries.length - 1].isIntersecting;
          p5Bridge.setVisibility(onScreen && document.visibilityState === 'visible' ? (document.activeElement === term?.textarea ? 'focused' : 'visible') : 'hidden');
          if (onScreen) { cancelWebglIdle(); retryWebglNow(); onCompactWake(); }
          else if (webglAddon) disposeWebglAfterIdle();
        })
      : null;
    gpuIo?.observe(container);
    // Latency HUD: one probe + one HUD refresh a second while enabled.
    const releaseLoop = latencyOn ? loopMonitor.acquire() : null;
    const hudTimer = latencyOn
      ? setInterval(() => { // ui-guards: allow — diagnostics clock; must run while hidden
          if (connected && probes) sendJson({ type: 'probe', id: probes.next(performance.now()) } satisfies WsTermProbeFrame);
          refreshHud();
        }, 1000)
      : null;
    // NOTE: do NOT fit() here. The container has no real size yet on first open
    // (grid/flex layout isn't resolved this tick). The ResizeObserver below
    // fires once the pane gets its real box and performs the first valid fit,
    // and connect() is deferred until then so the PTY is sized correctly.

    // Whatever triggers the copy — the page's own ⌘C, the browser's
    // right-click ▸ Copy, or the Rune app's native Edit ▸ Copy — the bytes
    // must be the TERMINAL's selection, not whatever the mirrored textarea
    // happens to hold (it can lag a redraw, and xterm trims trailing
    // whitespace differently). Capture phase so this wins over xterm's own
    // `copy` listener, which reads the same selection but only fires when it
    // already believes there is one.
    const onCopy = (e: ClipboardEvent) => {
      const sel = term?.hasSelection() ? term.getSelection() : '';
      if (!sel) return; // nothing selected in the terminal — let the page be
      copySawEvent = true; // the native command ran; no need for the async API
      e.clipboardData?.setData('text/plain', sel);
      e.preventDefault();
    };
    container.addEventListener('copy', onCopy, true);

    // Image paste upload + multi-line paste safety guard (capture phase).
    const onPaste = (e: ClipboardEvent) => {
      if (readOnly) return;
      const items = Array.from(e.clipboardData?.items ?? []);
      const img = items.find((it) => it.kind === 'file' && it.type.startsWith('image/'));
      if (img) {
        const file = img.getAsFile();
        if (!file) return;
        e.preventDefault();
        e.stopPropagation();
        if (socketFactory) {
          if (!onImagePaste) { toasts.info('This terminal accepts text only'); return; }
          void toPngBlob(file).then(onImagePaste).catch((err) => toastError('Couldn’t paste image', err));
          return;
        }
        void uploadPastedImage(file);
        return;
      }
      const pastedText = e.clipboardData?.getData('text/plain') ?? '';
      if (!inspectPasteSafety(pastedText, { bracketedPasteMode: Boolean(term?.modes?.bracketedPasteMode) }).needsConfirm) return;
      e.preventDefault();
      e.stopPropagation();
      pasteTextWithGuard(pastedText, term, sessionId, sock, transformFrame);
    };
    container.addEventListener('paste', onPaste, true);
    wheelCtl = attachTermWheel({ host: container, getTerm: () => term, isReadOnly: () => readOnly });

    let didFirstFit = adopted;
    let refitTimer: ReturnType<typeof setTimeout> | null = null;
    const fitEntry = {
      read: () => {
        if (!isPageActive() || !term || !container) return false;
        const w = container.clientWidth, h = container.clientHeight;
        if (w < 1 || h < 1) return false;
        const curFont = term.options.fontSize ?? effFontSize;
        return !(didFirstFit && measuredGrid && w === lastFitBoxW && h === lastFitBoxH && curFont === lastFitFont && ui.termFontSize === lastFitZoom && viewport.navDrawer === lastFitPhone);
      },
      write: () => {
        if (!isPageActive()) return;
        const ok = safeFit();
        if (!ok) return;
        sendResize();
        if (!didFirstFit) { didFirstFit = true; termDidInit = true; untrack(connect); }
      },
    };
    const refit = () => { fitEntry.write(); };
    // Desktop fits on next rAF (batched read->write across panes); phone keeps 60 ms settle.
    const ro = new ResizeObserver(() => {
      if (!isPageActive()) return;
      if (didFirstFit) keepCursorVisible();
      if (!didFirstFit || !viewport.navDrawer) { scheduleFitBatch(fitEntry); return; }
      if (refitTimer !== null) clearTimeout(refitTimer);
      refitTimer = setTimeout(() => { refitTimer = null; scheduleFitBatch(fitEntry); }, 60);
    });
    ro.observe(container);
    // Belt-and-suspenders for environments where the box is already sized at
    // mount (e.g. workspace switch back): try a fit after layout settles. If
    // the container still has no size, safeFit() no-ops and the RO handles it.
    if (adopted) {
      termDidInit = true;
      untrack(afterAdopt);
    } else {
      if (container.clientWidth > 0 && container.clientHeight > 0) refit();
      if (!didFirstFit) requestAnimationFrame(() => requestAnimationFrame(refit));
    }

    // Perf-spec probe (e2e/desktop-terminal-flood-perf.spec.ts): opt-in by a
    // `window.__ottoTermProbe` array the spec installs — one property check
    // per mount otherwise. Exposes the flow backlog, scrollback depth, and a
    // renderer-agnostic view of the screen: on WebGL (3027df89) the text is
    // drawn on a canvas and there is no `.xterm-rows` DOM to read.
    const probeList = (window as unknown as { __ottoTermProbe?: unknown[] }).__ottoTermProbe;
    // Keep the probe bound to this engine so tests can inspect its buffer
    // while parked (the component clears `term` when handing it over).
    const probeTerm = term;
    const probe = Array.isArray(probeList)
      ? {
          sessionId: () => sessionId,
          pending: () => flow.pending,
          ...readingProbe(probeTerm),
          queued: () => writes.queued,
          scrollback: () => term?.options.scrollback ?? 0,
          renderer: () => (webglAddon ? 'webgl' : 'dom'),
          /** The rows currently in the viewport (parsed buffer), as text. */
          text: () => {
            const b = probeTerm?.buffer.active;
            if (!probeTerm || !b) return '';
            const rows: string[] = [];
            for (let y = b.viewportY; y < b.viewportY + probeTerm.rows; y++) rows.push(b.getLine(y)?.translateToString(true) ?? '');
            return rows.join('\n');
          },
          /** Called after each renderer pass (DOM or WebGL) — "painted". */
          onRender: (cb: () => void) => term?.onRender(cb),
          disposed: false,
        }
      : null;
    if (probe) probeList!.push(probe);

    return () => {
      if (probe) probe.disposed = true;
      ro.disconnect();
      for (const t of verifyTimers) clearTimeout(t);
      if (refitTimer) clearTimeout(refitTimer);
      cancelFitBatch(fitEntry);
      cancelResizeTimer();
      liveResizeCoalescer.dispose();
      resizeForcePending = false;
      if (resizeCompactTimer !== null) { clearTimeout(resizeCompactTimer); resizeCompactTimer = null; }
      if (reconnectTimer) { clearTimeout(reconnectTimer); reconnectTimer = null; }
      stopReconnectCountdown();
      if (bellTimer !== null) { clearTimeout(bellTimer); bellTimer = null; }
      if (tuiRefreshRaf !== null) { cancelAnimationFrame(tuiRefreshRaf); tuiRefreshRaf = null; }
      tuiCleanup.cancel();
      cancelWebglRetry();
      cancelWebglIdle();
      if (gpuClients.delete(gpuClient) && softwareGpu && gpuClients.size === 1) queueMicrotask(grantFreeGpuSlots);
      document.removeEventListener('visibilitychange', onGpuWake);
      document.removeEventListener('visibilitychange', onPageVis);
      document.removeEventListener('visibilitychange', gridSync.onWindowBack);
      window.removeEventListener('focus', gridSync.onWindowBack);
      compactQueue.cancel(compactClient);
      window.removeEventListener('focus', onGpuWake);
      gpuIo?.disconnect();
      if (hudTimer !== null) clearInterval(hudTimer);
      releaseLoop?.();
      termDidInit = false;
      unregisterSelectAll();
      container.removeEventListener('paste', onPaste, true);
      container.removeEventListener('copy', onCopy, true);
      wheelCtl?.destroy(); wheelCtl = null;
      // Search decorations live on the engine: a parked one must not come
      // back highlighted (the bar's open/query park with it; this also cancels the local find).
      resetFind(parkable && canPark() ? connectedSid : null);
      unbindTerm();
      onTermBlur();
      if (parkable && canPark()) {
        closedByUs = true;
        parkEngine();
      } else {
        disposeEngine();
      }
    };
  }

  $effect(() => {
    const active = isPageActive();
    if (!termDidInit || !term) return;
    untrack(() => {
      if (!active) { onTermBlur(); flow.hold(true); if (webglAddon) disposeWebglAfterIdle(); return; }
      syncAckHold(); cancelWebglIdle(); if (onScreen && webglWanted && !webglAddon) retryWebglNow(); onCompactWake();
      requestAnimationFrame(() => { if (!term || !isPageActive()) return; safeFit(); sendResize(); forceViewportRefresh(); syncViewportScroll(term); wheelCtl?.syncScrollbar(); });
    });
  });
  // Effect 2: reactive session-switch — retarget the WS when sessionId changes.
  $effect(() => {
    const _id = sessionId;
    touchGesture.cancel();
    if (!termDidInit || !term) return;
    if (sessionId === connectedSid) return;
    seenRestartNonce = untrack(() => restartNonce);
    if (reconnectTimer) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    stopReconnectCountdown();
    cancelResizeTimer();
    resizeForcePending = false;
    if (resizeCompactTimer !== null) {
      clearTimeout(resizeCompactTimer);
      resizeCompactTimer = null;
    }
    if (untrack(() => keepAlive && !shareToken && !socketFactory)) {
      const sid = sessionId;
      untrack(() => switchEngine(sid));
      return;
    }
    resetFind();
    findQuery = ''; findCaseSensitive = findRegex = false;
    closedByUs = true;
    sock?.close();
    sock = null;
    connected = false;
    disconnected = false;
    reconnecting = false;
    exitCode = null;
    reconnectAttempts = 0;
    term.reset();
    connect();
  });

  // Recover immediately (skip backoff) when the daemon, network, or app window
  // comes back, if we're sitting disconnected or probing after an exit.
  $effect(() => {
    const retryNow = (): void => {
      if (!termDidInit || closedByUs || (exitCode !== null && !probingAfterExit) || connected || sock?.readyState === WebSocket.CONNECTING) return;
      if (reconnectTimer) {
        clearTimeout(reconnectTimer);
        reconnectTimer = null;
      }
      reconnectAttempts = 0;
      connect({ view: !resumeOnOpen });
    };
    const onVis = (): void => {
      if (document.visibilityState === 'visible') retryNow();
    };
    window.addEventListener('online', retryNow);
    window.addEventListener('otto:daemon-ready', retryNow);
    document.addEventListener('visibilitychange', onVis);
    return () => {
      window.removeEventListener('online', retryNow);
      window.removeEventListener('otto:daemon-ready', retryNow);
      document.removeEventListener('visibilitychange', onVis);
    };
  });

  // react to terminal font-size zoom (uses the phone-floored effective size so
  // the readability floor stays applied across zoom/orientation changes too)
  $effect(() => {
    const size = effFontSize;
    if (term && term.options.fontSize !== size) {
      term.options.fontSize = size;
      if (safeFit()) sendResize();
      forceViewportRefresh(); syncViewportScroll(term); wheelCtl?.syncScrollbar();
    }
  });

  // react to a host changing the scrollback depth (tile ↔ primary pane)
  $effect(() => {
    const lines = scrollback;
    if (term && term.options.scrollback !== lines) { term.options.scrollback = lines; syncViewportScroll(term); }
  });

  // react to the ⌥-as-Meta / screen-reader settings (live options; the
  // renderer switch for screen-reader mode is Effect 1's rebuild)
  $effect(() => {
    const meta = ui.termOptionAsMeta;
    const sr = ui.termScreenReader;
    if (!term) return;
    if (term.options.macOptionIsMeta !== meta) term.options.macOptionIsMeta = meta;
    if (term.options.screenReaderMode !== sr) term.options.screenReaderMode = sr;
  });

  // react to terminal font-family choice (live, no rebuild needed)
  $effect(() => {
    const family = ui.termFontStack;
    if (term && term.options.fontFamily !== family) { term.options.fontFamily = family; invalidateFitCache(); if (safeFit()) sendResize(); forceViewportRefresh(); }
  });
  $effect(() => watchTerminalFonts(() => term, () => {
    // Release matching renderers together. The GPU grant microtask runs
    // after all listeners, without changing PTY state or selection.
    if (webglAddon) dropWebgl();
    invalidateFitCache();
    if (safeFit()) sendResize();
    forceViewportRefresh();
  }));

  // React to a parent restart: the session was respawned/resumed server-side, so
  // drop the exited overlay and reconnect to the now-live PTY. Only a nonce that
  // CHANGES after mount counts: a session restarted at some earlier point keeps
  // a non-zero nonce, and reconnecting on every mount would re-snapshot (and
  // throw away an adopted, already-live engine). The connect() is untracked so
  // this effect only re-runs on a real restart, not when sessionId churns
  // (Effect 2 owns that).
  let seenRestartNonce = untrack(() => restartNonce);
  $effect(() => {
    const n = restartNonce;
    if (!n || n === seenRestartNonce || !term) return;
    seenRestartNonce = n;
    untrack(() => {
      exitCode = null; dormantView = false; resumeCtl.reset();
      disconnected = false;
      connect();
    });
  });

  // React to real theme/scheme changes only (skip initial mount + no-op re-renders).
  $effect(() => {
    const key = `${ui.theme}:${effScheme}`;
    const theme = terminalTheme(ui.theme, effScheme);
    if (term && key !== lastAppliedThemeKey) {
      lastAppliedThemeKey = key;
      term.options.theme = theme;
      forceViewportRefresh();
    }
  });

  export function focus(): void {
    term?.focus();
  }

  /** Reconnect now if this terminal lost its socket (not one that ended):
   *  the share page calls it when its access re-check succeeds again, so a
   *  guest whose retries gave up during a long daemon restart comes back on
   *  its own (S14-303). A no-op while connected or mid-connect. */
  export function reconnect(): void {
    if (connected || exitCode !== null || closedByUs || sock?.readyState === WebSocket.CONNECTING) return;
    if (!disconnected && !reconnecting) return;
    resetRetries();
    connect({ view: false });
  }

  /** A user (or the share page) asked to try again: start a fresh ladder. */
  function resetRetries(): void {
    reconnectAttempts = 0;
    guestRefusals = 0;
    guestFirstRefusalAt = null;
  }

  /** "Redraw terminal" (pane ⋯ menu, ⌘K): sync the grid and rebuild the
   *  screen from a fresh server snapshot — the rebuild a reconnect or Reset
   *  does, without dropping the socket. One-click recovery for a garbled TUI. */
  export function redraw(): void {
    if (!term || !connected) return;
    cancelResizeTimer();
    resizeForcePending = false;
    safeFit(true);
    // A deliberate "this pane": take the size back WITH our grid. A bare
    // resize from a non-owner is ignored server-side, so the snapshot used to
    // come back at the other viewer's grid and the pane stayed broken.
    // The grid also goes as a plain resize: a room relay drops `claim` (a
    // same-size resize is free server-side).
    if (!readOnly) {
      gridSync.claim();
      const desired = preferredGrid ?? term;
      sendJson({ type: 'resize', cols: desired.cols, rows: desired.rows });
    } else if (term.cols !== lastCols || term.rows !== lastRows) {
      lastCols = term.cols;
      lastRows = term.rows;
      sendJson({ type: 'resize', cols: lastCols, rows: lastRows });
    }
    gridSync.owed = false;
    rebuildFromServer();
  }

  /** Rebuild the screen from ONE server snapshot (the redraw / grid-rebuild
   *  core): reflow state cleared, any queued compact superseded. */
  function rebuildFromServer(): void {
    if (!term || !connected) return;
    localReflowed = false;
    cancelResizeCompact();
    // Explicit redraws may be requested even while reading scrollback.
    compactPending = false;
    gridSync.snapshotAsked = true;
    sendJson({ type: 'scrollback', lines: term.options.scrollback ?? scrollback });
  }
</script>

<!-- term-outer wraps the terminal canvas + the phone-only key bar below it.
     On desktop this is just a transparent flex pass-through; on phone it stacks
     the key bar underneath the canvas so the bar doesn't overlap the scrollback. -->
<div class="term-outer" class:phone={viewport.navDrawer}>
  <div class="term-wrap" class:otto-force-dark={forceDark} class:bell-pulse={bellPulse}>
    {#if findOpen}
      <div class="find-bar" role="search" aria-label="Find in terminal">
        <input dir="auto"
          bind:this={findInput}
          value={findQuery}
          placeholder="Find in terminal"
          aria-label="Find in terminal"
          aria-controls={serverMatches.length > 0 ? `${findId}-results` : undefined}
          aria-activedescendant={serverMatches.length > 0 && serverMatchIdx >= 0 ? `${findId}-match-${serverMatchIdx}` : undefined}
          onfocus={onFindFocus}
          onblur={onFindBlur}
          oninput={(e) => { findQuery = e.currentTarget.value; refreshFind(); }}
          onkeydown={onFindKey}
        />
        {#if findQuery}
          <button class="icon-btn find-clear" onclick={clearFindQuery} title="Clear search" aria-label="Clear search">
            <Icon name="x" size={12} />
          </button>
        {/if}
        <button
          class="btn small ghost find-opt"
          class:active={findCaseSensitive}
          aria-pressed={findCaseSensitive}
          onclick={() => { findCaseSensitive = !findCaseSensitive; refreshFind(); }}
          title="Match case"
          aria-label="Match case"
        >Aa</button>
        <button
          class="btn small ghost find-opt"
          class:active={findRegex}
          aria-pressed={findRegex}
          onclick={() => { findRegex = !findRegex; refreshFind(); }}
          title="Use regular expression"
          aria-label="Use regular expression"
        >.*</button>
        <span
          class="find-status"
          class:empty={!findLocalStatus}
          aria-live="polite"
          aria-atomic="true"
          title={findQuery && localCount > 0 ? `${localCount}${localIdx < 0 ? '+' : ''} ${localCount === 1 ? 'match' : 'matches'} on screen and in the loaded scrollback` : undefined}
        >{findLocalStatus}</span>
        {#if serverSearchPending}
          <span class="find-status" title="Searching scrollback…">…</span>
        {:else if serverMatches.length > 0}
          <span class="find-status server" title="{plural(serverMatches.length, 'scrollback match', 'scrollback matches')} (↑↓ to step)">
            <Icon name="clock" size={12} />{serverMatchIdx >= 0 ? serverMatchIdx + 1 : '–'}/{serverMatches.length}
          </span>
        {/if}
        <button class="icon-btn" onclick={() => findNext(false)} title="Older match" aria-keyshortcuts="Enter" aria-label="Older match">
          <Icon name="chevronUp" size={12} />
        </button>
        <button class="icon-btn" onclick={() => findNext(true)} title="Newer match" aria-keyshortcuts="Shift+Enter" aria-label="Newer match">
          <Icon name="chevronDown" size={12} />
        </button>
        <button class="icon-btn" onclick={closeFind} title="Close find" aria-label="Close find" aria-keyshortcuts="Escape">
          <Icon name="x" size={12} />
        </button>
      </div>
      {#if serverMatches.length > 0}
        <!-- Server ring-buffer match list (≤200, the list scrolls). Clicking a
             row — or ↑↓ in the input — jumps the viewport to that line. -->
        <div class="find-results" id="{findId}-results" role="listbox" aria-label="Scrollback search results" bind:this={findResultsEl}>
          {#each serverMatches as m, i (i)}
            <!-- Picked on press (focus stays in the find input; ↑/↓ there step). -->
            <div
              id="{findId}-match-{i}"
              class="find-result-row"
              class:active={i === serverMatchIdx}
              role="option"
              aria-selected={i === serverMatchIdx}
              tabindex="-1"
              data-match={i}
              onmousedown={(e) => { e.preventDefault(); goToServerMatch(i); }}
            >
              <span class="find-result-line">{m.line + 1}</span>
              <span class="find-result-text">{m.text}</span>
            </div>
          {/each}
        </div>
      {/if}
    {/if}

    <!-- Desktop terminal toolbar: font zoom + copy-on-select toggle. Visible on
         desktop when ui.termToolbar is on; phone controls live in phone-controls
         below (unchanged). The toolbar sits flush bottom-left so it doesn't
         overlap the find-bar (top-right) or the overlay badges (also top-right). -->
    {#if hud}
      <!-- Latency HUD (opt-in diagnostics, termLatency.ts): never announced. -->
      <div class="lat-hud" aria-live="off" role="group" aria-label="Terminal latency diagnostics">
        {#each hud as row (row.k)}
          <span class="lat-k" title={row.title}>{row.k}</span><span class="lat-v">{row.v}</span>
        {/each}
      </div>
    {/if}
    {#if !viewport.navDrawer && ui.termToolbar && showToolbar}
      <div class="desk-toolbar" role="toolbar" aria-label="Terminal controls">
        <button
          class="icon-btn"
          onclick={() => ui.termZoomOut()}
          title="Zoom out" aria-keyshortcuts="Meta+-"
          aria-label="Zoom out"
        ><Icon name="minus" size={12} /></button>
        <button class="btn small ghost tb-size" onclick={() => ui.termZoomReset()}
          title="Reset terminal zoom" aria-keyshortcuts="Meta+0" aria-label="Reset terminal zoom">{fittedFontSize}px</button>
        <button
          class="icon-btn"
          onclick={() => ui.termZoomIn()}
          title="Zoom in" aria-keyshortcuts="Meta+="
          aria-label="Zoom in"
        ><Icon name="plus" size={12} /></button>
        <span class="tb-sep" aria-hidden="true"></span>
        <button
          class="btn small ghost tb-copy"
          class:tb-active={ui.termCopyOnSelect}
          onclick={() => ui.setTermCopyOnSelect(!ui.termCopyOnSelect)}
          title={ui.termCopyOnSelect ? 'Copy-on-select: on — click to disable' : 'Copy-on-select: off — click to enable'}
          aria-pressed={ui.termCopyOnSelect}
          aria-label="Copy on select"
        >Copy</button>
      </div>
    {/if}

    <!-- Task 5.3: touch-scroll — pointer events drive term.scrollLines on phone.
         onpointerdown/move/up are no-ops on desktop (we check viewport.navDrawer
         + e.pointerType inside the handlers). Desktop mouse-wheel uses xterm's
         own built-in scroll handler which is completely untouched. -->
    <!-- A narrow desktop grid can be scrolled horizontally with the keyboard
         from this region; terminal input retains its own xterm focus target. -->
    <div
      class="term-host"
      class:remote={!!foreignGrid}
      class:phone-strip={viewport.navDrawer && claimOnAttach}
      class:mirror={!!foreignGrid}
      class:local-view={localView}
      inert={viewport.navDrawer && phoneView !== 'terminal'}
      class:ro={readOnly}
      class:has-gap={!!parkGap}
      class:force-dark={forceDark}
      class:rtl-bidi={ui.rtlBidi}
      bind:this={container}
      role="region"
      aria-label="Terminal viewport"
      use:scrollFocus={horizontalOverflow}
      onpointerdown={onTouchPointerDown}
      onpointermove={onTouchPointerMove}
      onpointerup={onTouchPointerUp}
      onpointercancel={onTouchPointerCancel}
      oncontextmenu={onLinkMenu}
    ></div>

    {#if resumeOverlay.visible && (resumeOverlay.phase === 'failed' || exitCode === null)}
      <div
        class="term-overlay resume"
        data-resume-phase={resumeOverlay.phase}
        use:announceShown={{ text: `${resumeOverlay.headline} ${resumeOverlay.detail}` }}
      >
        {#if resumeOverlay.phase === 'resuming'}<span class="spinner resume-spin" aria-hidden="true"></span>{/if}
        <span class="ov-status {resumeOverlay.tone}">{resumeOverlay.headline}</span>
        <span class="ov-detail">{resumeOverlay.detail}</span>
        {#if resumeOverlay.canRetry}
          <button type="button" class="btn" onclick={retryResume}>Retry resume</button>
        {/if}
        {#if resumeOverlay.canDiscardUnsent}
          <button type="button" class="btn ghost" onclick={discardUnsentResumeInput}>Discard held</button>
        {/if}
      </div>
    {:else if exitCode !== null}
      <!-- Shared exit vocabulary (lib/status.ts): "Ended", "Suspended —
           resumes on open", or "Failed (exit N)" — never a bare "exited (0)". -->
      <!-- A dormant view (a suspended session, incl. a shell after a daemon
           restart) wakes on typing or Resume whatever its provider. -->
      {@const ex = exitState(exitCode, resumable || dormantView)}
      {@const hint = dormantView && ex.key === 'suspended' ? (readOnly ? 'Suspended' : 'Suspended — type or Resume to continue') : ex.hint}
      <div class="term-overlay">
        <span class="ov-status {ex.tone}" data-exit={ex.key} data-dormant={dormantView || undefined} title={hint}>{ex.key === 'suspended' ? hint : ex.label}</span>
        {#if (restartable || resumable || dormantView) && !readOnly}
          <button
            class="btn"
            onclick={() => triggerSuspendedResume(!(resumable || dormantView))}
            title={resumable || dormantView ? 'Resume the session where it left off' : onrestart ? 'Start the session again in this pane' : 'Reconnect to the session'}
          >{resumable || dormantView ? 'Resume' : onrestart ? 'Restart session' : 'Reconnect'}</button>
        {/if}
      </div>
    {:else if reconnecting}
      <div class="term-overlay dim">
        <span class="ov-status">{reconnectSecsLeft > 0 ? `Reconnecting in ${reconnectSecsLeft}s…` : 'Reconnecting…'}</span>
        <button class="btn" onclick={() => { resetRetries(); connect({ view: false }); }}>Reconnect now</button>
      </div>
    {:else if disconnected}
      <div class="term-overlay">
        <span class="ov-status danger">Disconnected</span>
        <button class="btn" onclick={() => { resetRetries(); connect({ view: false }); }}>Reconnect</button>
      </div>
    {:else if !connected}
      <div class="term-overlay dim"><span class="ov-status">Connecting…</span></div>
    {/if}

    {#if viewport.navDrawer || claimOnAttach}
      <TermScreenControls bind:exactGrid {localView} fontSize={effFontSize} {sessionId} {foreignGrid} {claimOnAttach} {readOnly} {connected} ended={exitCode !== null}
        terminal={() => term} connection={() => sock} relay={!!socketFactory} takeOver={() => { prepareTakeover(); gridSync.claim(); }}
        enter={() => sendSeqToTerm('\r')} {hasMarks} jump={(kind) => commands?.jump(kind) ?? false}
        bind:keybarVisible bind:phoneView />
    {/if}

    {#if !atBottom && (!viewport.navDrawer || phoneView === 'terminal')}
      <button
        class="jump-bottom"
        onclick={jumpToBottom}
        title="Jump to latest output"
        aria-label="Jump to bottom"
      >
        {#if hasUnreadOutput}<span class="jump-unread" aria-hidden="true"></span>{/if}
        <Icon name="chevronDown" size={12} />
        <span>Jump to bottom</span>
      </button>
    {/if}

    {#if readOnly}
      <!-- An in-flow strip ABOVE the output (the host is inset below it), so the
           notice never sits on top of terminal text. -->
      <div class="ro-strip" role="note">
        <Icon name="lock" size={12} />
        <span class="ro-label">Read-only</span>
        <span class="ro-why" title={readOnlyReason ?? "Your viewer role can watch this session but not type in it."}>{readOnlyReason ?? 'Your viewer role can watch this session but not type in it.'}</span>
      </div>
    {/if}

    {#if parkGap}
      <TermParkGapStrip gap={parkGap} belowRo={readOnly} {connected} restoring={parkGapRestoring} onrestore={restoreTrimmedHistory} ondismiss={dismissParkGap} />
    {/if}
    {#if inputRecoverySnap.needsDecision}
      <TermInputRecoveryBanner segments={inputRecoverySnap} onresolve={resolveInputRecovery} />
    {/if}
    <TermP5Chrome gapBanner={p5Snap.gapBanner} ptyAuthority={p5Snap.ptyAuthority ?? (foreignGrid ? gridSync.authorityView() : null)} writerOffer={p5Snap.writerOffer} bracketedPaste={p5Snap.bracketedPaste} bellState={p5Snap.bellState} commandBlocks={p5Snap.commandBlocks} commandSearchOpen={cmdSearchOpen} onreloadhistory={() => rebuildFromServer()} ondismissgap={() => p5Bridge.dismissGap()} ontakesizecontrol={() => { prepareTakeover(); gridSync.claim(); }} ontakewritecontrol={() => { sendJson({ type: 'take_write' }); }} onackbracketedpaste={() => p5Bridge.acknowledgeBracketedPaste()} onunmutebell={() => p5Bridge.unmuteBell()} onjumpcommand={(block) => { term?.scrollToLine(Math.max(0, block.startLine)); term?.focus(); }} onopencommandsearch={() => { cmdSearchOpen = true; }} onclosecommandsearch={() => { cmdSearchOpen = false; }} />
  </div>
  {#if viewport.navDrawer && keybarVisible}<TermKeysBar sendSeq={sendSeqToTerm} {readOnly} />{/if}
</div>

<style>
  .term-outer { width: 100%; height: 100%; display: contents; }
  .term-outer.phone { display: flex; flex-direction: column; }
  .term-outer.phone .term-wrap { flex: 1; min-height: 0; }
  .term-wrap { position: relative; width: 100%; height: 100%; background: var(--term-bg); overflow: hidden; contain: content; }
  .term-host { position: absolute; inset-block: 6px 4px; inset-inline: 8px 0; overflow-x: auto; overflow-y: hidden; overscroll-behavior: contain;
    direction: ltr;
    contain: strict;
    touch-action: none;
  }
  .term-host.remote { inset-block-start: 42px; }
  .term-host.phone-strip { inset-block-start: 50px; }
  .term-host.mirror { overflow: hidden; }
  .term-host.local-view { opacity: 0; }
  .term-host :global(.xterm-scrollable-element > .scrollbar.vertical) {
    transform: translateX(var(--term-vbar-x, 0px));
  }
  .term-host.force-dark {
    background: var(--term-bg);
  }
  /* Experimental RTL (ui.rtlBidi, DOM renderer only). xterm renders each run as
     a fixed-width `inline-block` span, which is atomic to the bidi algorithm —
     so words stay left-to-right. Forcing the spans back to inline flow makes the
     whole row one bidi paragraph; `unicode-bidi: plaintext` then gives each line
     a per-line base direction (RTL when it starts with Hebrew). The browser then
     lays the line out exactly like native bidi: Hebrew right-to-left with English
     embedded left-to-right. Cost: the monospace grid no longer aligns to exact
     columns (fine for prose, imperfect for TUI tables/boxes). */
  .term-host.rtl-bidi :global(.xterm-rows > div) {
    unicode-bidi: plaintext;
  }
  .term-host.rtl-bidi :global(.xterm-rows > div span) {
    display: inline !important;
    unicode-bidi: normal !important;
    width: auto !important;
    letter-spacing: 0 !important;
  }
  .find-bar {
    position: absolute;
    top: 8px;
    inset-inline-end: 16px;
    z-index: 5;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 4px 6px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    box-shadow: var(--glass-shadow);
    max-width: calc(100% - 32px);
  }
  .find-bar:focus-within {
    border-color: var(--accent-text);
    box-shadow: var(--glass-shadow), 0 0 0 3px var(--accent-soft-strong);
  }
  .find-bar input {
    width: 180px;
    min-width: 60px;
    flex: 0 1 auto;
    border: none;
    background: transparent;
    font-size: var(--fs-s);
    color: var(--text);
    outline: none;
  }
  /* Scrollback match count / spinner badge next to the input */
  .find-status {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    user-select: none;
    padding: 0 2px;
  }
  .find-status.empty {
    padding: 0;
  }
  .find-status.server {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  /* Dropdown list of server ring-buffer matches */
  .find-results {
    position: absolute;
    top: calc(8px + 30px + 2px);
    inset-inline-end: 16px;
    z-index: 5;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    box-shadow: var(--glass-shadow);
    width: 340px;
    max-width: calc(100% - 32px);
    max-height: 200px;
    overflow-y: auto;
    font-size: var(--fs-xs);
    font-family: var(--font-mono);
  }
  .find-result-row {
    display: flex;
    align-items: baseline;
    gap: 8px;
    padding: 2px 8px;
    cursor: pointer;
    color: var(--text);
  }
  .find-result-row:hover {
    background: var(--hover);
  }
  .find-result-row.active {
    background: var(--accent-soft);
    color: var(--text);
  }
  .find-result-line {
    color: var(--text-dim);
    min-width: 36px;
    text-align: end;
    flex-shrink: 0;
    font-size: var(--fs-xs);
  }
  .find-result-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1;
  }
  /* Small unobtrusive chip in the top-right — never covers the input line. */
  .term-overlay {
    position: absolute;
    top: 6px;
    inset-inline-end: 8px;
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 2px;
    padding-inline: 8px 4px;
    z-index: 6;
    background: color-mix(in srgb, var(--surface) 88%, transparent);
    border: 1px solid var(--border);
    border-radius: 999px;
    font-size: var(--fs-xs);
    opacity: 0.9;
  }
  .term-overlay.dim { opacity: 0.7; }
  .ov-status { font-size: var(--fs-xs); color: var(--text-dim); }
  .ov-status.danger { color: var(--danger); }
  .ov-status.warning { color: var(--warning); }
  .ov-status.success { color: var(--success); }
  .term-overlay.resume { flex-wrap: wrap; max-inline-size: calc(100% - 16px); border-radius: var(--radius-m); padding-block: 4px; padding-inline: 10px 8px; }
  .ov-detail { font-size: var(--fs-xs); color: var(--text-dim); }
  .resume-spin { --spinner-size: 12px; }
  .term-overlay .btn { padding: 1px 8px; font-size: var(--fs-xs); }
  .term-host.ro { inset-block-start: 30px; }
  .term-host.has-gap { inset-block-start: 32px; }
  .term-host.ro.has-gap { inset-block-start: 56px; }
  .ro-strip { position: absolute; inset-block-start: 0; inset-inline: 0; block-size: 24px; z-index: 4; display: flex; align-items: center; gap: 6px; padding-inline: 10px; font-size: var(--fs-xs); color: var(--text-dim); background: var(--surface-2); border-block-end: 1px solid var(--border); min-inline-size: 0; }
  .ro-label { font-weight: 600; color: var(--text); flex-shrink: 0; }
  .ro-why { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .lat-hud { position: absolute; top: 6px; inset-inline-start: 8px; z-index: 6; display: grid; grid-template-columns: auto auto; column-gap: 8px; padding: 4px 8px; max-width: calc(100% - 16px); background: color-mix(in srgb, var(--surface) 88%, transparent); border: 1px solid var(--border); border-radius: var(--radius-s); color: var(--text); font-family: var(--font-mono); font-size: var(--fs-xs); line-height: 1.35; pointer-events: none; }
  .lat-k { color: var(--text-dim); pointer-events: auto; }
  .lat-v { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .desk-toolbar { position: absolute; bottom: 6px; inset-inline-start: 8px; z-index: 5; display: flex; align-items: center; gap: 2px; padding: 2px 4px; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); opacity: 0.7; transition: opacity var(--dur-enter) ease-out; }
  .desk-toolbar:hover { opacity: 1; }
  .tb-copy.tb-active { color: var(--accent-text); }
  .tb-size { min-width: 28px; color: var(--text-dim); user-select: none; }
  .tb-sep { width: 1px; height: 12px; background: var(--border); margin: 0 2px; }
  .term-wrap.bell-pulse { box-shadow: inset 0 0 0 2px var(--accent-line-strong); }
  @media (prefers-reduced-motion: reduce) { .term-wrap.bell-pulse { box-shadow: none; } }
  .find-opt { font-family: var(--font-mono); font-size: var(--fs-xs); padding: 2px 4px; min-width: 22px; }
  .find-opt.active { color: var(--accent-text); background: var(--accent-soft); }
  .find-clear { opacity: 0.7; }
  .jump-bottom { position: absolute; bottom: 12px; inset-inline-end: 16px; z-index: 6; display: inline-flex; align-items: center; gap: 6px; padding: 4px 10px; border-radius: 999px; border: 1px solid var(--border-strong); background: var(--surface); color: var(--text); font-size: var(--fs-xs); box-shadow: var(--shadow-card); cursor: pointer; transition: background var(--dur-fast); }
  .jump-bottom:hover { background: var(--surface-2); }
  .jump-unread { width: 6px; height: 6px; border-radius: 50%; background: var(--accent); flex-shrink: 0; }
</style>
