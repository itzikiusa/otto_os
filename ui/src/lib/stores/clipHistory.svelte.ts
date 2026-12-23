// Clipboard ring: the last copies made INSIDE Otto (DB result cells/rows, the
// query editor). The webview cannot read macOS clipboard history, so this is
// honest about its scope — it only ever sees what Otto itself copied.
//
// 50 entries, newest first, each ≤ 64 KB, de-duplicated (a re-copy moves the
// entry to the top). Pinned entries stay put and survive "Clear" — they act as
// snippets. Persisted in IndexedDB (`otto-clip-history`), never localStorage
// (64 KB × 50 would eat the drafts' quota). Opt-out setting (`enabled`);
// turning it off clears the ring. Copies from a masked DB tab are never
// recorded (the database store installs that guard).

export interface ClipEntry {
  text: string;
  /** Where it was copied ("Results", "Editor"…). */
  source: string;
  /** Epoch ms of the (latest) copy. */
  at: number;
  pinned: boolean;
}

const MAX_ENTRIES = 50;
const MAX_ENTRY_CHARS = 64 * 1024;
const ENABLED_KEY = 'otto_clip_history';
const DB_NAME = 'otto-clip-history';
const STORE = 'ring';
const RING_KEY = 'entries';

function loadEnabled(): boolean {
  try {
    return localStorage.getItem(ENABLED_KEY) !== '0';
  } catch {
    return true;
  }
}

/** Pure ring update (exported for tests): newest first, pinned kept, deduped. */
export function pushClip(ring: readonly ClipEntry[], text: string, source: string, at: number): ClipEntry[] {
  if (!text || text.length > MAX_ENTRY_CHARS) return [...ring];
  const prev = ring.find((e) => e.text === text);
  const rest = ring.filter((e) => e.text !== text);
  const next = [{ text, source, at, pinned: prev?.pinned ?? false }, ...rest];
  // Over the cap: drop the oldest UNPINNED entries.
  while (next.length > MAX_ENTRIES) {
    let idx = -1;
    for (let i = next.length - 1; i >= 0; i--) {
      if (!next[i].pinned) {
        idx = i;
        break;
      }
    }
    if (idx < 0) break;
    next.splice(idx, 1);
  }
  return next;
}

let dbPromise: Promise<IDBDatabase | null> | null = null;
function openDb(): Promise<IDBDatabase | null> {
  if (dbPromise) return dbPromise;
  dbPromise = new Promise((resolve) => {
    try {
      if (typeof indexedDB === 'undefined') return resolve(null);
      const req = indexedDB.open(DB_NAME, 1);
      req.onupgradeneeded = () => {
        if (!req.result.objectStoreNames.contains(STORE)) req.result.createObjectStore(STORE);
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => resolve(null);
      req.onblocked = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
  return dbPromise;
}

/** One change to the ring, applied to this window's copy at once and to the
 *  stored one when it is written. */
type RingOp = (ring: ClipEntry[]) => ClipEntry[];

function readRing(stored: unknown): ClipEntry[] {
  if (!Array.isArray(stored)) return [];
  return stored
    .filter(
      (e): e is ClipEntry =>
        !!e && typeof e.text === 'string' && typeof e.source === 'string' && typeof e.at === 'number',
    )
    .map((e) => ({ text: e.text, source: e.source, at: e.at, pinned: e.pinned === true }));
}

/** Tells Otto's other windows the stored ring changed. It carries no text: they
 *  read the ring themselves. */
function openChannel(): BroadcastChannel | null {
  try {
    return typeof BroadcastChannel === 'undefined' ? null : new BroadcastChannel(DB_NAME);
  } catch {
    return null;
  }
}

class ClipHistoryStore {
  entries: ClipEntry[] = $state.raw([]);
  enabled = $state(loadEnabled());
  private loaded: Promise<void> | null = null;
  private guard: (() => boolean) | null = null;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  /** Changes made here and not written yet. */
  private pending: RingOp[] = [];
  private readSeq = 0;
  private readonly channel = openChannel();

  constructor() {
    if (this.channel) this.channel.onmessage = () => { if (this.loaded) void this.read(); };
    // The switch is one setting for every window (localStorage tells the others).
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('storage', (e) => {
        if (e.key === ENABLED_KEY) this.followEnabled(e.newValue !== '0');
      });
    }
  }

  /** Install a "don't record now" predicate (a masked DB tab is active). */
  setGuard(fn: (() => boolean) | null): void {
    this.guard = fn;
  }

  /** Load the persisted ring once (cheap; called before the picker opens).
   *  From then on the other windows' copies arrive by themselves. */
  load(): Promise<void> {
    return (this.loaded ??= this.read());
  }

  /** The stored ring with this window's unwritten changes on top. */
  private async read(): Promise<void> {
    const seq = ++this.readSeq;
    const db = await openDb();
    if (!db) return;
    const stored = await new Promise<unknown>((resolve) => {
      try {
        const req = db.transaction(STORE, 'readonly').objectStore(STORE).get(RING_KEY);
        req.onsuccess = () => resolve(req.result ?? []);
        req.onerror = () => resolve(null);
      } catch {
        resolve(null);
      }
    });
    if (seq !== this.readSeq || !Array.isArray(stored) || !this.enabled) return;
    this.entries = this.pending.reduce((ring, op) => op(ring), readRing(stored));
  }

  private change(op: RingOp): void {
    this.entries = op([...this.entries]);
    this.pending.push(op);
    this.scheduleSave();
  }

  /** Record a copy made in Otto. No-op when disabled or guarded. */
  record(text: string, source: string): void {
    if (!this.enabled || !text.trim()) return;
    if (this.guard?.()) return;
    const at = Date.now();
    this.change((ring) => pushClip(ring, text, source, at));
    void this.load();
  }

  remove(text: string): void {
    this.change((ring) => ring.filter((e) => e.text !== text));
  }

  /** Clear every unpinned entry. */
  clear(): void {
    this.change((ring) => ring.filter((e) => e.pinned));
  }

  setEnabled(on: boolean): void {
    this.followEnabled(on);
    try {
      localStorage.setItem(ENABLED_KEY, on ? '1' : '0');
    } catch {
      /* preference only */
    }
    // Off means off: nothing copied earlier stays on disk either.
    if (!on) this.change(() => []);
  }

  /** The switch as it now stands, turned here or in another window. */
  private followEnabled(on: boolean): void {
    this.enabled = on;
    if (on) return;
    this.entries = [];
    this.pending = []; // a copy not written yet must not come back
  }

  private scheduleSave(): void {
    if (this.saveTimer !== null) clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => {
      this.saveTimer = null;
      void this.save();
    }, 500);
  }

  /** Apply this window's changes to the stored ring, in one transaction: a copy
   *  another window wrote meanwhile stays. */
  private async save(): Promise<void> {
    const db = await openDb();
    if (!db) { // nowhere to write: the ring lives as long as this window
      this.pending = [];
      return;
    }
    const ops = [...this.pending]; // a copy made during the write is the next save's
    if (ops.length === 0) return;
    try {
      const tx = db.transaction(STORE, 'readwrite');
      const store = tx.objectStore(STORE);
      const req = store.get(RING_KEY);
      req.onsuccess = () => {
        const ring = ops.reduce((r, op) => op(r), readRing(req.result));
        store.put(ring, RING_KEY);
      };
      tx.oncomplete = () => {
        this.pending = this.pending.filter((op) => !ops.includes(op));
        this.channel?.postMessage('changed');
        void this.read();
      };
    } catch {
      /* storage blocked — the in-memory ring still works this session */
    }
  }
}

export const clipHistory = new ClipHistoryStore();
