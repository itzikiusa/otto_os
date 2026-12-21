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
  buffer: { normal: { length: number }; alternate: { length: number } };
}

/** A full-screen app may switch to the alternate screen while xterm still
 *  holds the normal screen and its history. Charge both, even offscreen. */
export function parkedTerminalBytes(term: ParkedTerminal): number {
  return term.cols * (term.buffer.normal.length + term.buffer.alternate.length) * RUNTIME_PARK_CELL_BYTES;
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
      this.dispose(value, key);
      return;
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

  /** Re-measure parked entries and evict lowest-priority / oldest ones past
   *  `budget`. Strict mode also drops oversized entries, even `excludeKey`. */
  enforceBudget(excludeKey = ''): void {
    let total = 0;
    // A detached engine can grow after parking. Drop an oversized engine
    // before choosing any normal-sized victims by priority.
    for (const [key, slot] of this.slots) {
      const size = this.sizeOf(slot.value);
      if (this.strictBudget && size > this.budget) this.evict(key);
      else total += size;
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
