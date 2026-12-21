// Terminal flow control + repaint heuristics, kept out of Terminal.svelte so
// they are unit-testable (unit/termFlow.test.ts). See docs/contracts/ws.md §1
// "Flow control" and the SA-02 / SA-03 notes in Terminal.svelte.
import type { WsTermFlowFrame } from '../api/types';

/** xterm scrollback depth (lines) for a PRIMARY terminal — the one pane the
 *  user works in (SessionView: agents main/split panes, the maximized tile,
 *  swarm/loop session panes; the share page; the DB SSH shell). Equal to the
 *  daemon emulator's depth (otto-pty EMULATOR_SCROLLBACK_LINES, perf 01 N2):
 *  every snapshot, resync or compact replaces the buffer with at most this
 *  many rows, so rows past it only lived until the next rebuild while costing
 *  ~12 B/cell (10k × 200 cols was ≈ 24 MB of JS heap; 4000 is ≈ 9.6 MB). */
export const PRIMARY_SCROLLBACK = 4000;
/** Default depth for every other Terminal: grid tiles and the embedded
 *  previews that mount several terminals at once (review/docs/analysis/run
 *  agents, assistant panels, docks, exec views). 10k there was 150–360 MB
 *  across a busy grid (SA-05); the daemon keeps 4000 rows, so maximizing or
 *  reconnecting in a primary pane still restores depth. */
export const EMBED_SCROLLBACK = 2_000;

/** Pending (handed to xterm, not yet parsed) bytes above which the client
 *  asks the server to `pause` this stream. xterm parses 5.5–8 MB/s in WebKit,
 *  so this bounds the on-screen lag after ^C to a few hundred ms. */
export const FLOW_HIGH = 2 * 1024 * 1024;
/** Pending bytes below which a paused stream is resumed. */
export const FLOW_LOW = 256 * 1024;
/** Re-send `pause` this often while still paused and above LOW: the server
 *  auto-resumes a paused stream 2 s after the last `pause` (so a lost
 *  `resume` can never freeze a pane); a slow drain keeps it paused. */
export const FLOW_PAUSE_KEEPALIVE_MS = 1000;

/** Credit window offered to the daemon (`credit` frame): it sends at most this
 *  many binary bytes we have not acknowledged, so the live-output backlog is
 *  bounded by the WINDOW, not by how fast the producer outruns a pause round
 *  trip (pause-mode peaked at 3–14 MB against a 2 MB watermark). 1 MB is
 *  ~130–190 ms of WebKit parsing — far above the ack round trip, so
 *  throughput is unchanged; the daemon holds one more window server-side
 *  before it skips to a snapshot, i.e. 2 MB lossless like pause mode. */
export const CREDIT_WINDOW = 1024 * 1024;
/** Acknowledge consumed bytes in steps this big (one write slice; smaller if
 *  the daemon grants a window under 256 KB — the contract wants ≤ window/4).
 *  The daemon only stalls at a full window and resyncs at ≤ window/4, so an
 *  unreported remainder < a step never blocks output — no timer ack needed. */
export const CREDIT_ACK_STEP = 64 * 1024;

/**
 * xterm's documented watermark pattern: `add(n)` when bytes are handed to
 * term.write(), `done(n)` from its parse callback. Sends `pause` above HIGH
 * and `resume` below LOW through `send`. `pending` is the local xterm backlog
 * itself, so it deliberately survives reconnects; `paused` is per socket
 * (`resetStream()` on every new connection — a fresh stream starts unpaused).
 *
 * Credit mode (docs/contracts/ws.md §1): `offer()` asks the daemon for a
 * credit window; once it answers (`granted()`), binary frames received on
 * that stream are tagged with `credit` (pass it as `stream` to `done`) and
 * acknowledged every CREDIT_ACK_STEP consumed (parsed or dropped), and the
 * pause/resume watermarks switch off. A daemon that never answers (older
 * build) leaves the client on the pause/resume fallback.
 */
export class TermFlow {
  pending = 0;
  paused = false;
  /** Non-zero while the current socket runs credit flow control: the tag of
   *  its stream (a new id per grant, so bytes from an old socket never ack). */
  credit = 0;
  private streams = 0;
  /** Credited bytes consumed on the current stream / last value acked. */
  private consumed = 0;
  private reported = 0;
  /** Ack step for the granted window (≤ window/4, per the contract). */
  private ackStep = CREDIT_ACK_STEP;
  private lastPauseAt = 0;
  /** Acks withheld (perf F9): a parked engine or a non-focused pane in a
   *  hidden window keeps parsing what already arrived but stops reporting
   *  it, so the daemon stops sending after one window and — only if output
   *  overflowed meanwhile — owes ONE snapshot. `hold(false)` reports the
   *  withheld total at once, which brings that snapshot (or the held bytes)
   *  on return. */
  held = false;
  private send: (frame: WsTermFlowFrame) => void;
  private readonly now: () => number;

  constructor(send: (frame: WsTermFlowFrame) => void, now: () => number = () => performance.now()) {
    this.send = send;
    this.now = now;
  }

  /** Route this stream's flow frames through a new sink. A parked terminal
   *  (termPark.ts) keeps its socket, xterm and THIS flow state; whoever holds
   *  it (the parking lot, then the Terminal that adopts it) re-points the
   *  sink so acks keep flowing on the same credit stream. */
  setSink(send: (frame: WsTermFlowFrame) => void): void {
    this.send = send;
  }

  /** Withhold (`true`) or resume (`false`) credit acks — see `held`.
   *  Releasing sends one cumulative ack for everything consumed meanwhile.
   *  Pause-mode streams (no grant) are unaffected. */
  hold(on: boolean): void {
    if (this.held === on) return;
    this.held = on;
    if (!on && this.credit && this.consumed > this.reported) {
      this.reported = this.consumed;
      this.send({ type: 'ack', bytes: this.consumed });
    }
  }

  /** Ask the daemon for credit flow control (first frame on a new socket).
   *  `binarySnapshots` (perf 01 N3): also take snapshots as a JSON header +
   *  ONE raw binary frame instead of base64 inside JSON. Only for a direct
   *  `/ws/term` socket — the room relay rejects unknown fields. */
  offer(binarySnapshots = false): void {
    this.send(binarySnapshots
      ? { type: 'credit', window: CREDIT_WINDOW, binary_snapshots: true }
      : { type: 'credit', window: CREDIT_WINDOW });
  }

  /** The daemon's `credit` reply (its granted `window`): count this stream's
   *  binary frames from here on (it counts from the same point — frames are
   *  ordered). */
  granted(window = CREDIT_WINDOW): void {
    this.credit = ++this.streams;
    this.ackStep = Math.max(1, Math.min(CREDIT_ACK_STEP, Math.floor(window / 4)));
    this.consumed = 0;
    this.reported = 0;
    if (this.paused) {
      // A legacy pause from before the grant would otherwise sit until the
      // daemon's 2 s auto-resume.
      this.paused = false;
      this.send({ type: 'resume' });
    }
  }

  /** Count bytes handed to the emulator. `canSend` = the socket is open. */
  add(n: number, canSend: boolean): void {
    this.pending += n;
    if (this.credit) return; // the daemon bounds the stream itself
    if (this.pending > FLOW_HIGH && !this.paused && canSend) {
      this.paused = true;
      this.lastPauseAt = this.now();
      this.send({ type: 'pause' });
    }
  }

  /** Un-count bytes the emulator finished parsing (or dropped). `stream` =
   *  the `credit` tag the bytes arrived under (0 = not credited). */
  done(n: number, stream = 0): void {
    this.pending = Math.max(0, this.pending - n);
    if (this.credit) {
      if (stream !== this.credit) return;
      this.consumed += n;
      if (!this.held && this.consumed - this.reported >= this.ackStep) {
        this.reported = this.consumed;
        this.send({ type: 'ack', bytes: this.consumed });
      }
      return;
    }
    if (!this.paused) return;
    if (this.pending < FLOW_LOW) {
      this.paused = false;
      this.send({ type: 'resume' });
    } else if (this.now() - this.lastPauseAt > FLOW_PAUSE_KEEPALIVE_MS) {
      this.lastPauseAt = this.now();
      this.send({ type: 'pause' });
    }
  }

  /** A new socket: its server stream starts unpaused and uncredited. */
  resetStream(): void {
    this.paused = false;
    this.credit = 0;
  }
}

/** Largest slice handed to xterm in one `write()` (A3). */
export const WRITE_SLICE = 64 * 1024;
/** Bytes allowed INSIDE xterm (handed over, not yet parsed). The rest waits in
 *  [`WriteQueue`], where it can still be dropped: xterm has no API to cancel
 *  queued writes, so everything handed to it will parse — 2 MB of it after ^C
 *  was ~0.35 s of scrolling. Two slices keep its parser busy (one parses while
 *  the next waits), so throughput is unchanged. */
export const WRITE_INFLIGHT = 2 * WRITE_SLICE;
/** Queued (not yet handed to xterm) bytes above which a keystroke drops the
 *  queue and asks the server for a `resync` snapshot instead of making the
 *  user watch it scroll by. Below this the backlog drains in ≲ 40 ms anyway. */
export const RESYNC_ON_INPUT = 256 * 1024;

interface Pending {
  bytes: Uint8Array;
  /** Runs once this frame's LAST byte has been parsed. */
  onParsed?: () => void;
  /** `TermFlow.credit` when the frame arrived (0 = not credited). */
  stream: number;
}

/**
 * A byte queue in front of xterm (A3). Frames are fed to `write` in slices of
 * at most WRITE_SLICE while at most WRITE_INFLIGHT bytes are inside the
 * emulator; each parse callback refills. Every byte is counted in `flow`
 * (TermFlow watermarks) from arrival until parsed or dropped, so pause/resume
 * see the whole backlog. `dropQueued()` discards what xterm has not been
 * handed yet — safe only when a snapshot that supersedes it follows (a
 * `resync` reply, or a snapshot frame already received).
 */
export class WriteQueue {
  private q: Pending[] = [];
  private head = 0;
  /** Bytes waiting here (droppable). */
  queued = 0;
  /** Bytes handed to xterm and not yet parsed. */
  inflight = 0;
  private write: (bytes: Uint8Array, done: () => void) => void;
  private readonly flow: TermFlow;
  private canSend: () => boolean;
  private schedulePump?: (run: () => void) => void;
  private budgetedNotify?: () => void;
  private pumpScheduled = false;

  constructor(
    write: (bytes: Uint8Array, done: () => void) => void,
    flow: TermFlow,
    canSend: () => boolean = () => true,
    schedulePump?: (run: () => void) => void,
  ) {
    this.write = write;
    this.flow = flow;
    this.canSend = canSend;
    this.schedulePump = schedulePump;
  }

  /** Attach or detach a frame-budgeted output scheduler (OT-05.02).
   *  When set, `push()` and parse callbacks notify the scheduler instead of
   *  pumping unboundedly, and the scheduler drains slices via `pumpSlice()`. */
  setBudgetedNotifier(notify?: () => void): void {
    this.budgetedNotify = notify;
    this.pumpScheduled = false;
  }

  /** True when queued bytes can be handed to xterm right now. */
  get hasPending(): boolean {
    return this.head < this.q.length && this.inflight < WRITE_INFLIGHT;
  }

  /** Re-point the emulator/socket callbacks (park → adopt, see
   *  `TermFlow.setSink`). Queued and in-flight bytes keep their accounting:
   *  a slice already inside xterm settles through its own `done`. */
  rebind(write: (bytes: Uint8Array, done: () => void) => void, canSend: () => boolean): void {
    this.write = write;
    this.canSend = canSend;
  }

  /** Whole local backlog (queued + inside xterm). */
  get backlog(): number {
    return this.queued + this.inflight;
  }

  /** Enqueue one received frame. `onParsed` fires after its last byte parses.
   *  `stream` = the credit tag of a live binary frame (`flow.credit`); leave
   *  0 for snapshots and local writes, which the daemon does not count. */
  push(bytes: Uint8Array, onParsed?: () => void, stream = 0): void {
    const n = bytes.byteLength;
    if (n === 0) {
      onParsed?.();
      return;
    }
    this.flow.add(n, this.canSend());
    this.q.push({ bytes, onParsed, stream });
    this.queued += n;
    if (this.budgetedNotify) {
      this.budgetedNotify();
      return;
    }
    const schedule = this.schedulePump;
    if (schedule) {
      if (!this.pumpScheduled) {
        this.pumpScheduled = true;
        schedule(() => {
          this.pumpScheduled = false;
          this.pump();
        });
      }
    } else {
      this.pump();
    }
  }

  private dequeueHead(): Pending {
    const item = this.q[this.head++];
    if (this.head >= this.q.length) {
      this.q.length = 0;
      this.head = 0;
    } else if (this.head > 64 && this.head * 2 >= this.q.length) {
      this.q = this.q.slice(this.head);
      this.head = 0;
    }
    return item;
  }

  /** Hand at most ONE coalesced slice (≤ `maxBytes`) to xterm. Used directly
   *  by the frame-budgeted multi-pane scheduler (`termOutputScheduler.ts`). */
  pumpSlice(maxBytes = WRITE_SLICE): { bytesWritten: number; hasMore: boolean } {
    this.pumpScheduled = false;
    const bytesWritten = this.pumpOne(maxBytes);
    return { bytesWritten, hasMore: this.hasPending };
  }

  /** Hand slices to xterm while there is room inside it, coalescing
   *  consecutive queued chunks of the same stream up to WRITE_SLICE into one
   *  `term.write()` call instead of scheduling dozens of separate callbacks. */
  private pump(): void {
    while (this.pumpOne(WRITE_SLICE) > 0) {
      /* drain up to WRITE_INFLIGHT */
    }
  }

  private pumpOne(maxBytes: number): number {
    if (this.head >= this.q.length || this.inflight >= WRITE_INFLIGHT) return 0;
    const limit = Math.min(Math.max(1, maxBytes), WRITE_SLICE, WRITE_INFLIGHT - this.inflight);
    const rem = this.q.length - this.head;
    const head = this.q[this.head];
    const stream = head.stream;
    let slice: Uint8Array;
    let hook: (() => void) | undefined;
    if (head.bytes.byteLength < limit && rem > 1 && this.q[this.head + 1].stream === stream) {
      let total = head.bytes.byteLength;
      let count = 1;
      while (
        count < rem &&
        this.q[this.head + count].stream === stream &&
        total + this.q[this.head + count].bytes.byteLength <= limit
      ) {
        total += this.q[this.head + count].bytes.byteLength;
        count++;
      }
      if (count > 1) {
        const merged = new Uint8Array(total);
        const hooks: (() => void)[] = [];
        let off = 0;
        for (let i = 0; i < count; i++) {
          const item = this.dequeueHead();
          merged.set(item.bytes, off);
          off += item.bytes.byteLength;
          if (item.onParsed) hooks.push(item.onParsed);
        }
        slice = merged;
        if (hooks.length === 1) hook = hooks[0];
        else if (hooks.length > 1) {
          hook = () => {
            for (const fn of hooks) fn();
          };
        }
      } else {
        this.dequeueHead();
        slice = head.bytes;
        hook = head.onParsed;
      }
    } else if (head.bytes.byteLength <= limit) {
      this.dequeueHead();
      slice = head.bytes;
      hook = head.onParsed;
    } else {
      slice = head.bytes.subarray(0, limit);
      head.bytes = head.bytes.subarray(limit);
    }
    const n = slice.byteLength;
    this.queued -= n;
    this.inflight += n;
    let settled = false;
    const done = (): void => {
      if (settled) return;
      settled = true;
      this.inflight = Math.max(0, this.inflight - n);
      this.flow.done(n, stream);
      hook?.();
      if (this.budgetedNotify) {
        if (this.hasPending) this.budgetedNotify();
      } else {
        this.pump();
      }
    };
    try {
      this.write(slice, done);
    } catch {
      // xterm throws (dropping the data) past its discard watermark; the
      // callback never fires — un-count it or the gate would stay shut.
      done();
    }
    return n;
  }

  /**
   * User input over a big queue (A3): when more than RESYNC_ON_INPUT bytes
   * wait here, call `requestResync` (send the `resync` frame) and THEN drop
   * the queue — dropping can un-pause the stream (`resume`), and the server
   * must see `resync` (which opens its gate itself) first, or a resume
   * snapshot and the resync snapshot would both rebuild. `true` = resynced.
   */
  resyncOnInput(requestResync: () => void): boolean {
    if (this.queued <= RESYNC_ON_INPUT) return false;
    requestResync();
    this.dropQueued();
    return true;
  }

  /** Discard everything not yet handed to xterm. Returns the bytes dropped.
   *  Dropped credited bytes count as consumed (acked) — the daemon only needs
   *  to know they no longer occupy the window. */
  dropQueued(): number {
    const n = this.queued;
    if (n === 0) return 0;
    const dropped = this.head > 0 ? this.q.slice(this.head) : this.q;
    this.q = [];
    this.head = 0;
    this.queued = 0;
    // One `done` per stream (normally one), so a pause-mode drop still sends
    // a single resume and never an interleaved keep-alive.
    const byStream = new Map<number, number>();
    for (const p of dropped) byStream.set(p.stream, (byStream.get(p.stream) ?? 0) + p.bytes.byteLength);
    for (const [stream, bytes] of byStream) this.flow.done(bytes, stream);
    return n;
  }
}

/**
 * True when a frame repositions the cursor or erases — the redraws (↑
 * history, prompt rewrites, progress bars) that leave WebGL partial-update
 * ghosts. Plain appended lines (typing echo, `tail -f`, build logs) paint
 * correctly through xterm's dirty-row tracking and need no full repaint.
 * Scans for ESC M / ESC 8 / ESC c and CSI sequences (ESC [ params /
 * intermediates, then a cursor-move, erase, insert/delete or scroll final).
 */
export function hasCursorOrErase(bytes: Uint8Array): boolean {
  const n = bytes.byteLength;
  for (let i = 0; i < n - 1; i++) {
    if (bytes[i] !== 0x1b) continue;
    const next = bytes[i + 1];
    // ESC M (reverse index), ESC 8 (restore cursor), ESC c (reset).
    if (next === 0x4d || next === 0x38 || next === 0x63) return true;
    if (next !== 0x5b) continue;
    let j = i + 2;
    while (j < n && bytes[j] >= 0x20 && bytes[j] <= 0x3f) j++;
    if (j >= n) return false;
    switch (bytes[j]) {
      case 0x41: case 0x42: case 0x43: case 0x44: // A B C D — cursor moves
      case 0x45: case 0x46: case 0x47: // E F G — next/prev line, column
      case 0x48: case 0x66: case 0x64: // H f d — absolute position
      case 0x4a: case 0x4b: // J K — erase display / line
      case 0x4c: case 0x4d: case 0x50: case 0x58: // L M P X — insert/delete/erase
      case 0x53: case 0x54: // S T — scroll
        return true;
    }
    i = j;
  }
  return false;
}

/** Prefix a snapshot with RIS (ESC c) so the emulator resets IN ORDER, after
 *  output still queued inside it, instead of a synchronous term.reset() that
 *  lets the stale backlog parse on top of the rebuild. */
export function withInOrderReset(snapshot: Uint8Array): Uint8Array {
  const framed = new Uint8Array(snapshot.byteLength + 2);
  framed[0] = 0x1b;
  framed[1] = 0x63; // 'c'
  framed.set(snapshot, 2);
  return framed;
}

/** Agent-TUI ghost clean-up (full viewport repaint): after output has been
 *  quiet this long… */
export const TUI_CLEANUP_QUIET_MS = 250;
/** …or at the latest this long after the first un-cleaned frame, so a TUI
 *  that never goes quiet (a spinner ticking every 100 ms) still gets cleaned
 *  ~1×/s — not the 5×/s full repaint the old leading throttle forced. */
export const TUI_CLEANUP_MAX_WAIT_MS = 1000;

type TimerId = ReturnType<typeof setTimeout>;

/**
 * Trailing debounce with a max wait. `poke()` on every output frame; `run`
 * fires once output has been quiet for `quiet` ms, or `maxWait` ms after the
 * first poke of a burst, whichever comes first. One repaint per burst
 * instead of one per throttle window.
 */
export class QuietRepaint {
  private timer: TimerId | null = null;
  private firstAt = 0;
  private readonly run: () => void;
  private readonly quiet: number;
  private readonly maxWait: number;
  private readonly now: () => number;
  private readonly setT: (fn: () => void, ms: number) => TimerId;
  private readonly clearT: (id: TimerId) => void;

  constructor(
    run: () => void,
    quiet = TUI_CLEANUP_QUIET_MS,
    maxWait = TUI_CLEANUP_MAX_WAIT_MS,
    now: () => number = () => performance.now(),
    setT: (fn: () => void, ms: number) => TimerId = (fn, ms) => setTimeout(fn, ms),
    clearT: (id: TimerId) => void = (id) => clearTimeout(id),
  ) {
    this.run = run;
    this.quiet = quiet;
    this.maxWait = maxWait;
    this.now = now;
    this.setT = setT;
    this.clearT = clearT;
  }

  get pending(): boolean {
    return this.timer !== null;
  }

  poke(): void {
    const t = this.now();
    if (this.timer === null) this.firstAt = t;
    else this.clearT(this.timer);
    const due = Math.max(0, Math.min(this.quiet, this.firstAt + this.maxWait - t));
    this.timer = this.setT(() => {
      this.timer = null;
      this.run();
    }, due);
  }

  cancel(): void {
    if (this.timer !== null) this.clearT(this.timer);
    this.timer = null;
  }
}

/**
 * What a stability-confirmed grid does (Terminal.svelte `confirmResizeStep`).
 *
 * `send`: push `resize` to the PTY — when the grid differs from the last one
 * SENT, or on a forced (attach / focus / adopt) sync, which the daemon drops
 * for free when the PTY already has that size.
 *
 * `compact`: NEVER request a 4,000-line full scrollback re-dump on mere
 * container resizes (sidebar toggle / window widen) — sending `resize` lets
 * the live PTY reflow cleanly without resetting xterm or flashing scrollback.
 * Only an A→B→A local reflow where the PTY grid did NOT change (`!sentChanged
 * && localReflowed`) requests a compact (no SIGWINCH will fire to repaint).
 */
export function resizeDecision(o: {
  sentChanged: boolean;
  localReflowed: boolean;
  force: boolean;
  preferDom: boolean;
  prev?: { cols: number; rows: number };
  next?: { cols: number; rows: number };
}): { send: boolean; compact: boolean } {
  return {
    send: o.sentChanged || o.force,
    compact: o.preferDom && !o.sentChanged && o.localReflowed,
  };
}

/** Row change (either way) below which a confirmed resize does not compact. */
export const COMPACT_ROW_DELTA = 2;

/** Grace window before tearing down a WebGL2 context after hiding/switching
 *  tabs, so brief Cmd+Tab / tab switches never wipe the glyph atlas. */
export const WEBGL_HIDE_GRACE_MS = 30_000;

/** Small bounded LRU cache for unwrapped single-row link scan results keyed by
 *  `(allowFiles, lineText)`, so hovering across repeated or scrolled terminal
 *  lines avoids re-running all URL and path regexes. */
export class RowLinkCache<T> {
  private readonly map = new Map<string, T>();
  private readonly max: number;
  constructor(max = 256) {
    this.max = max;
  }
  get(key: string): T | undefined {
    return this.map.get(key);
  }
  set(key: string, value: T): void {
    this.map.set(key, value);
    if (this.map.size > this.max) {
      const oldest = this.map.keys().next().value;
      if (oldest !== undefined) this.map.delete(oldest);
    }
  }
  clear(): void {
    this.map.clear();
  }
}

export {
  BRACKETED_PASTE_MAX_CHARS,
  BRACKETED_PASTE_MAX_LINES,
  exposeInvisibleChars,
  inspectPasteSafety,
  pasteReviewDialog,
  type PasteSafetyOptions,
  type PasteSafetyReason,
  type PasteSafetyResult,
} from './termPasteSafety.ts';
