// Parking lot for live terminals (r3-09-05). Leaving the Agents module (or
// flipping a pane to chat, or switching the pane to another session) used to
// dispose the xterm AND close its socket; coming back rebuilt both and
// replayed up to 4000 rows of snapshot per pane — ~1–2 MB of VT parsing each,
// on the main thread, for the most frequent navigation in the app.
//
// A Terminal that opts in (`keepAlive`) now PARKS instead: the xterm, its
// socket and its flow state move here, keep receiving output (parsing is
// cheap; the renderer is paused while detached/offscreen), and the next
// Terminal mounted for the same session adopts them — no snapshot, no replay.
//
// Production uses RUNTIME_PARK_* limits: up to 12 entries, at most 500
// scrollback lines each, and 64 MiB of estimated cells (~16 B/cell) across all
// buffers so >3 wide agent panes never hit an artificial eviction cliff.
// A parked socket counts as attached, so the five-minute TTL caps how long
// parking can defer idle suspend. The caller releases WebGL before parking.
// The generic defaults below preserve the original count and byte policy.
// Kept free of xterm/DOM imports so the LRU/TTL rules are unit-testable
// (unit/termPark.test.ts); Terminal.svelte owns what "dispose" means.

export const PARK_CAP = 12;
export const PARK_TTL_MS = 5 * 60 * 1000;
/** Scrollback kept by a parked xterm: the daemon emulator's depth
 *  (otto-pty EMULATOR_SCROLLBACK_LINES), i.e. no less than a re-attach. */
export const PARK_SCROLLBACK = 4000;
/** Estimated xterm heap per buffer cell (legacy default for unit tests). */
export const PARK_CELL_BYTES = 12;
/** Estimated heap the whole lot may hold (legacy default for unit tests). */
export const PARK_BUDGET_BYTES = 48 * 1024 * 1024;
/** Production runtime parking bounds used by Terminal.svelte: 12 entries,
 *  realistic ~16 B/cell xterm Uint32Array accounting, 500-line parked
 *  scrollback, and a 64 MiB total budget so 8–12 wide agent panes survive
 *  switches without evicting active sessions. */
export const RUNTIME_PARK_CAP = 12;
export const RUNTIME_PARK_SCROLLBACK = 500;
export const RUNTIME_PARK_CELL_BYTES = 16;
export const RUNTIME_PARK_BUDGET_BYTES = 64 * 1024 * 1024;

let parkedChecker: ((key: string) => boolean) | null = null;

/** Register Terminal.svelte's runtime park lookup so agents views can query
 *  `isTermParked` without statically pulling xterm into their chunk. */
export function registerTermParkChecker(fn: (key: string) => boolean): void {
  parkedChecker = fn;
}

/** True when `sessionId` currently has a live parked xterm engine in RAM. */
export function isTermParked(sessionId: string): boolean {
  return parkedChecker ? parkedChecker(sessionId) : false;
}

interface ParkedTerminal {
  cols: number;
  rows?: number;
  options?: { scrollback?: number };
  buffer: { normal: { length: number }; alternate: { length: number } };
}

/** A full-screen app may switch to the alternate screen while xterm still
 *  holds the normal screen and its history. Charge both, even offscreen. */
export function parkedTerminalBytes(term: ParkedTerminal): number {
  return term.cols * (term.buffer.normal.length + term.buffer.alternate.length) * RUNTIME_PARK_CELL_BYTES;
}

/** Scrollback depth kept when parking a live terminal: preserve up to the
 *  daemon's full history depth (4,000 lines) rather than blindly truncating on
 *  tab switch. Budget pressure trims lowest-priority parked panes on demand. */
export function parkScrollbackTarget(currentScrollback: number | undefined): number {
  const depth = typeof currentScrollback === 'number' && Number.isFinite(currentScrollback) && currentScrollback > 0
    ? currentScrollback
    : PARK_SCROLLBACK;
  return Math.min(depth, PARK_SCROLLBACK);
}

/** Shrink a parked terminal's scrollback under cache-budget pressure and return
 *  the number of history lines removed (0 if nothing was actually trimmed). */
export function trimParkedTerminalScrollback(
  term: ParkedTerminal,
  minScrollback = RUNTIME_PARK_SCROLLBACK,
): number {
  if (!term.options) return 0;
  const current = term.options.scrollback ?? PARK_SCROLLBACK;
  if (current <= minScrollback) return 0;
  const before = term.buffer.normal.length;
  term.options.scrollback = minScrollback;
  const after = term.buffer.normal.length;
  if (after < before) return before - after;
  // Some test stubs do not resize `buffer.normal.length` inside the `options.scrollback`
  // setter; still report lines beyond `minScrollback + rows` as trimmed if applicable.
  const rows = term.rows ?? 0;
  return before > minScrollback + rows ? before - (minScrollback + rows) : 0;
}

// ── Inspected-line & selection anchor preservation across park/adopt ────────

export interface AnchorCellLike {
  getWidth(): number;
  getCode(): number;
}

export interface AnchorLineLike {
  length: number;
  isWrapped?: boolean;
  translateToString(trimRight?: boolean): string;
  getCell?(col: number): AnchorCellLike | undefined;
}

export interface AnchorBufferLike {
  type: string;
  length: number;
  baseY: number;
  viewportY: number;
  getLine(y: number): AnchorLineLike | undefined;
}

export interface AnchorTerminalLike {
  cols: number;
  rows?: number;
  buffer: { active: AnchorBufferLike };
  hasSelection(): boolean;
  getSelection(): string;
  getSelectionPosition(): { start: { x: number; y: number }; end: { x: number; y: number } } | undefined;
  scrollToLine(line: number): void;
  select(col: number, row: number, length: number): void;
  clearSelection(): void;
}

export interface ParkLineRef {
  text: string;
  contextBefore: string | null;
  contextAfter: string | null;
  cells: number;
  lineIndex: number;
  distanceFromBottom: number;
}

export interface ParkAnchor {
  bufferLength: number;
  atBottom: boolean;
  viewport: ParkLineRef | null;
  selection: {
    start: ParkLineRef;
    end: ParkLineRef;
    text: string;
  } | null;
}

export interface ParkHistoryGap {
  reason: 'budget' | 'scrollback-overflow';
  trimmedLines: number;
  lostSelection: boolean;
  lostViewport: boolean;
  anchorPreview: string;
  exhausted?: boolean;
}

export interface ParkAnchorRestoreResult {
  viewportRestored: boolean;
  selectionRestored: boolean;
  lostViewport: boolean;
  lostSelection: boolean;
  /** True when the terminal is currently in the alternate screen, so the
   *  normal-buffer anchor must be retained until the normal buffer returns. */
  deferred?: boolean;
}

function anchorWrapPadding(line: AnchorLineLike | undefined, next: AnchorLineLike | undefined): number {
  if (!line || !next?.isWrapped || !line.getCell || !next.getCell) return 0;
  if (next.getCell(0)?.getWidth() !== 2) return 0;
  const last = line.getCell(line.length - 1);
  return last?.getWidth() === 1 && last.getCode() === 0 ? 1 : 0;
}

function logicalLineAt(b: AnchorBufferLike, cols: number, y: number): {
  first: number;
  last: number;
  text: string;
} {
  let first = Math.max(0, Math.min(y, Math.max(0, b.length - 1)));
  while (first > 0 && b.getLine(first)?.isWrapped) first--;
  let last = first;
  let text = b.getLine(first)?.translateToString(true) ?? '';
  while (last + 1 < b.length && b.getLine(last + 1)?.isWrapped) {
    last++;
    text += b.getLine(last)?.translateToString(true) ?? '';
  }
  return { first, last, text };
}

function buildLineRef(b: AnchorBufferLike, cols: number, y: number, x = 0): ParkLineRef {
  const { first, last, text } = logicalLineAt(b, cols, y);
  let cells = x;
  for (let i = first + 1; i <= y && i < b.length && b.getLine(i)?.isWrapped; i++) {
    cells += cols - anchorWrapPadding(b.getLine(i - 1), b.getLine(i));
  }
  const contextBefore = first > 0 ? logicalLineAt(b, cols, first - 1).text : null;
  const contextAfter = last + 1 < b.length ? logicalLineAt(b, cols, last + 1).text : null;
  return {
    text,
    contextBefore,
    contextAfter,
    cells,
    lineIndex: first,
    distanceFromBottom: b.length - first,
  };
}

function locateLineRef(b: AnchorBufferLike, cols: number, ref: ParkLineRef): { y: number; x: number } | null {
  if (b.length === 0) return null;
  const guess = Math.max(0, Math.min(b.length - 1, b.length - ref.distanceFromBottom));
  let bestRow = -1;
  let bestScore = -1;
  let bestDist = Infinity;

  for (let y = 0; y < b.length; y++) {
    if (b.getLine(y)?.isWrapped) continue;
    const cur = logicalLineAt(b, cols, y);
    if (cur.text !== ref.text) continue;
    let score = 0;
    if (ref.contextBefore !== null && cur.first > 0 && logicalLineAt(b, cols, cur.first - 1).text === ref.contextBefore) score++;
    if (ref.contextAfter !== null && cur.last + 1 < b.length && logicalLineAt(b, cols, cur.last + 1).text === ref.contextAfter) score++;
    const dist = Math.abs(cur.first - guess);
    if (score > bestScore || (score === bestScore && dist < bestDist)) {
      bestScore = score;
      bestDist = dist;
      bestRow = cur.first;
    }
  }

  if (bestRow < 0) return null;
  let row = bestRow;
  let x = ref.cells;
  while (row + 1 < b.length && b.getLine(row + 1)?.isWrapped) {
    const width = cols - anchorWrapPadding(b.getLine(row), b.getLine(row + 1));
    if (width <= 0 || x < width) break;
    x -= width;
    row++;
  }
  return { y: row, x };
}

/** Capture the inspected viewport line and active selection before parking a
 *  terminal so adoption can recover both after new output or a resize. */
export function captureParkAnchor(term: AnchorTerminalLike | null | undefined): ParkAnchor | null {
  const b = term?.buffer?.active;
  if (!term || !b || b.type !== 'normal' || b.length === 0) return null;
  const atBottom = b.baseY - b.viewportY <= 1;
  const viewport = !atBottom ? buildLineRef(b, term.cols, b.viewportY, 0) : null;
  const selPos = term.hasSelection?.() ? term.getSelectionPosition?.() : undefined;
  const selText = selPos ? term.getSelection?.() : '';
  const selection = selPos && selText
    ? {
        start: buildLineRef(b, term.cols, selPos.start.y, selPos.start.x),
        end: buildLineRef(b, term.cols, selPos.end.y, selPos.end.x),
        text: selText,
      }
    : null;
  if (!viewport && !selection) return null;
  return {
    bufferLength: b.length,
    atBottom,
    viewport,
    selection,
  };
}

/** Capture the normal-buffer anchor before parking, or preserve a deferred
 *  normal-buffer anchor if the terminal is currently parked while on the
 *  alternate screen (OT-05.07). */
export function captureOrPreserveParkAnchor(
  term: AnchorTerminalLike | null | undefined,
  pendingAnchor: ParkAnchor | null | undefined,
): ParkAnchor | null {
  const b = term?.buffer?.active;
  if (b && b.type !== 'normal') return pendingAnchor ?? null;
  return captureParkAnchor(term);
}

/** Re-anchor viewport scroll position and selection after adopting a parked
 *  terminal. Reports explicitly when either anchor fell outside the buffer,
 *  or marks `deferred: true` when the alternate screen is currently active. */
export function restoreParkAnchor(
  term: AnchorTerminalLike | null | undefined,
  anchor: ParkAnchor | null | undefined,
): ParkAnchorRestoreResult {
  const result: ParkAnchorRestoreResult = {
    viewportRestored: false,
    selectionRestored: false,
    lostViewport: false,
    lostSelection: false,
  };
  const b = term?.buffer?.active;
  if (!term || !anchor || !b) return result;
  if (b.type !== 'normal') {
    result.deferred = true;
    return result;
  }

  let selectionRow: number | null = null;
  if (anchor.selection) {
    const a = locateLineRef(b, term.cols, anchor.selection.start);
    const z = locateLineRef(b, term.cols, anchor.selection.end);
    if (a && z) {
      const length = (z.y - a.y) * term.cols + (z.x - a.x);
      if (length > 0) {
        term.select(a.x, a.y, length);
        if (term.getSelection() === anchor.selection.text) {
          result.selectionRestored = true;
          selectionRow = a.y;
        } else {
          term.clearSelection();
          result.lostSelection = true;
        }
      } else {
        result.lostSelection = true;
      }
    } else {
      result.lostSelection = true;
    }
  }

  if (anchor.viewport) {
    const found = locateLineRef(b, term.cols, anchor.viewport);
    if (found) {
      term.scrollToLine(found.y);
      result.viewportRestored = true;
    } else if (selectionRow !== null) {
      // Viewport top rolled off, but the inspected selected line is still present: keep it in view.
      term.scrollToLine(Math.max(0, selectionRow));
      result.viewportRestored = true;
    } else {
      result.lostViewport = true;
    }
  } else if (selectionRow !== null && !anchor.atBottom) {
    term.scrollToLine(Math.max(0, selectionRow));
    result.viewportRestored = true;
  } else if (anchor.atBottom) {
    result.viewportRestored = true;
  }

  return result;
}

/** Combine `restoreParkAnchor` with existing gap metadata and snapshot status
 *  to produce the next `{ nextAnchor, nextGap, selectionRestored }` state. */
export function resolveParkAnchorRestore(
  term: AnchorTerminalLike,
  anchor: ParkAnchor,
  existingGap: ParkHistoryGap | null,
  fromSnapshot: boolean,
): { nextAnchor: ParkAnchor | null; nextGap: ParkHistoryGap | null; selectionRestored: boolean } {
  const res = restoreParkAnchor(term, anchor);
  if (res.deferred) {
    return {
      nextAnchor: anchor,
      nextGap: existingGap,
      selectionRestored: false,
    };
  }
  if (res.lostSelection || res.lostViewport) {
    return {
      nextAnchor: fromSnapshot ? null : anchor,
      nextGap: {
        reason: existingGap?.reason ?? 'scrollback-overflow',
        trimmedLines: existingGap?.trimmedLines ?? 0,
        lostSelection: res.lostSelection,
        lostViewport: res.lostViewport,
        anchorPreview: anchor.selection?.text ?? anchor.viewport?.text ?? existingGap?.anchorPreview ?? '',
        exhausted: fromSnapshot ? true : undefined,
      },
      selectionRestored: res.selectionRestored,
    };
  }
  return {
    nextAnchor: null,
    nextGap: fromSnapshot ? null : existingGap,
    selectionRestored: res.selectionRestored,
  };
}

/** Trim a parked entry's scrollback under budget pressure, recording any lost
 *  lines in `entry.historyGap`. Returns true if scrollback was lowered. */
export function trimParkedEntry<T extends { term: ParkedTerminal; parkAnchor: ParkAnchor | null; historyGap: ParkHistoryGap | null }>(
  entry: T,
  minScrollback = RUNTIME_PARK_SCROLLBACK,
): boolean {
  const prevSb = entry.term.options?.scrollback ?? PARK_SCROLLBACK;
  if (prevSb <= minScrollback) return false;
  const trimmed = trimParkedTerminalScrollback(entry.term, minScrollback);
  if (trimmed > 0) {
    entry.historyGap = {
      reason: 'budget',
      trimmedLines: (entry.historyGap?.trimmedLines ?? 0) + trimmed,
      lostSelection: entry.historyGap?.lostSelection ?? false,
      lostViewport: entry.historyGap?.lostViewport ?? false,
      anchorPreview: entry.parkAnchor?.selection?.text ?? entry.parkAnchor?.viewport?.text ?? entry.historyGap?.anchorPreview ?? '',
    };
  }
  return true;
}

type TimerId = ReturnType<typeof setTimeout>;

interface Slot<T> {
  value: T;
  timer: TimerId;
}

export class TermPark<T> {
  private readonly slots = new Map<string, Slot<T>>();
  private readonly dispose: (value: T, key: string) => void;
  private readonly cap: number;
  private readonly ttl: number;
  private readonly setT: (fn: () => void, ms: number) => TimerId;
  private readonly clearT: (id: TimerId) => void;
  private readonly sizeOf: (value: T) => number;
  private readonly budget: number;
  private readonly strictBudget: boolean;
  private readonly priorityOf?: (value: T) => number;
  private readonly trim?: (value: T, key: string, excessBytes: number) => boolean;

  constructor(
    dispose: (value: T, key: string) => void,
    cap = PARK_CAP,
    ttl = PARK_TTL_MS,
    setT: (fn: () => void, ms: number) => TimerId = (fn, ms) => setTimeout(fn, ms),
    clearT: (id: TimerId) => void = (id) => clearTimeout(id),
    /** Estimated bytes an entry holds (default: none — count bound only).
     *  Read at every `put`: a parked engine keeps growing to PARK_SCROLLBACK. */
    sizeOf: (value: T) => number = () => 0,
    budget = PARK_BUDGET_BYTES,
    /** Optional eviction priority (higher = keep longer, e.g. last-focused
     *  timestamp). Absent = FIFO/oldest-parked first. */
    priorityOf?: (value: T) => number,
    /** Reject a single engine larger than the total, even if parked last. */
    strictBudget = false,
    /** Optional budget-pressure trimmer called on lowest-priority entries before
     *  evicting them (returns true when scrollback was trimmed). */
    trim?: (value: T, key: string, excessBytes: number) => boolean,
  ) {
    this.dispose = dispose;
    this.cap = cap;
    this.ttl = ttl;
    this.setT = setT;
    this.clearT = clearT;
    this.sizeOf = sizeOf;
    this.budget = budget;
    this.priorityOf = priorityOf;
    this.strictBudget = strictBudget;
    this.trim = trim;
  }

  /** Estimated bytes held by every parked entry right now. */
  get bytes(): number {
    let total = 0;
    for (const slot of this.slots.values()) total += this.sizeOf(slot.value);
    return total;
  }

  get size(): number {
    return this.slots.size;
  }

  has(key: string): boolean {
    return this.slots.has(key);
  }

  /** Pick the entry to evict (never `excludeKey`). With `priorityOf`, drops
   *  the lowest-priority entry (ties broken by oldest insertion order); else
   *  the oldest entry. */
  private victimKey(excludeKey: string): string | null {
    if (!this.priorityOf) {
      for (const k of this.slots.keys()) if (k !== excludeKey) return k;
      return null;
    }
    let bestKey: string | null = null;
    let bestPri = Infinity;
    for (const [k, slot] of this.slots) {
      if (k === excludeKey) continue;
      const pri = this.priorityOf(slot.value);
      if (bestKey === null || pri < bestPri) {
        bestKey = k;
        bestPri = pri;
      }
    }
    return bestKey;
  }

  /** Park `value` under `key`. An entry already parked under the key is
   *  disposed (one parked engine per session); past the cap or the byte
   *  budget the lowest-priority / oldest go. The last entry stays unless strictBudget is set. */
  put(key: string, value: T): void {
    this.evict(key);
    if (this.strictBudget && this.sizeOf(value) > this.budget) {
      if (this.trim) this.trim(value, key, this.sizeOf(value) - this.budget);
      if (this.sizeOf(value) > this.budget) {
        this.dispose(value, key);
        return;
      }
    }
    const timer = this.setT(() => this.evict(key), this.ttl);
    this.slots.set(key, { value, timer });
    while (this.slots.size > this.cap) {
      const victim = this.victimKey(key);
      if (!victim) break;
      this.evict(victim);
    }
    this.enforceBudget(key);
  }

  /** Ordered keys from lowest priority / oldest to highest priority (with
   *  `excludeKey` placed last so the most recently parked entry trims last). */
  private trimOrder(excludeKey: string): string[] {
    const others: Array<{ key: string; pri: number; idx: number }> = [];
    let idx = 0;
    let hasExcluded = false;
    for (const [k, slot] of this.slots) {
      if (k === excludeKey) {
        hasExcluded = true;
        continue;
      }
      others.push({ key: k, pri: this.priorityOf ? this.priorityOf(slot.value) : idx, idx });
      idx++;
    }
    others.sort((a, b) => a.pri - b.pri || a.idx - b.idx);
    const keys = others.map((o) => o.key);
    if (hasExcluded) keys.push(excludeKey);
    return keys;
  }

  /** Re-measure parked entries and trim or evict lowest-priority / oldest ones
   *  past `budget`. Strict mode also drops oversized entries, even `excludeKey`. */
  enforceBudget(excludeKey = ''): void {
    let total = 0;
    // A detached engine can grow after parking. Try trimming an oversized
    // engine first; if still larger than the whole budget, drop it before
    // choosing any normal-sized victims by priority.
    for (const [key, slot] of [...this.slots]) {
      let size = this.sizeOf(slot.value);
      if (this.strictBudget && size > this.budget && this.trim) {
        this.trim(slot.value, key, size - this.budget);
        size = this.sizeOf(slot.value);
      }
      if (this.strictBudget && size > this.budget) this.evict(key);
      else total += size;
    }
    if (total > this.budget && this.trim) {
      for (const key of this.trimOrder(excludeKey)) {
        if (total <= this.budget) break;
        const slot = this.slots.get(key);
        if (!slot) continue;
        const before = this.sizeOf(slot.value);
        if (this.trim(slot.value, key, total - this.budget)) {
          const after = this.sizeOf(slot.value);
          total -= Math.max(0, before - after);
        }
      }
    }
    while (total > this.budget && this.slots.size > 1) {
      const victim = this.victimKey(excludeKey);
      if (!victim) break;
      total -= this.sizeOf(this.slots.get(victim)!.value);
      this.evict(victim);
    }
  }

  /** Remove and return the parked value (the caller now owns it). */
  take(key: string): T | null {
    const slot = this.slots.get(key);
    if (!slot) return null;
    this.clearT(slot.timer);
    this.slots.delete(key);
    return slot.value;
  }

  /** Drop `key` if parked, disposing its value. Only disposes `value` when
   *  given and it is the one parked (a stale socket close must not evict a
   *  newer engine parked under the same session). */
  evict(key: string, value?: T): void {
    const slot = this.slots.get(key);
    if (!slot || (value !== undefined && slot.value !== value)) return;
    this.clearT(slot.timer);
    this.slots.delete(key);
    this.dispose(slot.value, key);
  }

  clear(): void {
    for (const key of [...this.slots.keys()]) this.evict(key);
  }
}

export interface RuntimeParkedEntry {
  term: ParkedTerminal;
  lastFocus: number;
  parkAnchor: ParkAnchor | null;
  historyGap: ParkHistoryGap | null;
}

/** Production runtime parking lot used by Terminal.svelte (OT-05.07):
 *  adapts the TermPark trim callback so `trimParkedEntry` only ever receives
 *  the entry and a numeric scrollback target — never the session-id key. */
export function createRuntimeTermPark<T extends RuntimeParkedEntry>(
  dispose: (value: T, key: string) => void,
  opts?: {
    setT?: (fn: () => void, ms: number) => TimerId;
    clearT?: (id: TimerId) => void;
    minScrollback?: number;
  },
): TermPark<T> {
  const minScrollback = opts?.minScrollback ?? RUNTIME_PARK_SCROLLBACK;
  return new TermPark<T>(
    dispose,
    RUNTIME_PARK_CAP,
    PARK_TTL_MS,
    opts?.setT,
    opts?.clearT,
    (e) => parkedTerminalBytes(e.term),
    RUNTIME_PARK_BUDGET_BYTES,
    (e) => e.lastFocus,
    true,
    (e) => trimParkedEntry(e, minScrollback),
  );
}
