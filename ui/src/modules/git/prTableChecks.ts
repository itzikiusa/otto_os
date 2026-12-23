// The table's Checks column. A pull request list carries no checks, and one
// read can cost the forge several requests, so only OPEN rows ON SCREEN ask,
// a few at a time, once per commit; what comes back is kept by the daemon and
// by prChecksCache. Later re-reads are the list's own (ciRecheck).
import type { PrSummary } from '../../lib/api/types';

export const CHECKS_BATCH = 6;
/** Asked, and still no answer in the row (the read was cut short): try again after this. */
const RETRY_MS = 60_000;

export class PrChecksQueue {
  #visible = new Set<number>();
  #running = false;
  #disposed = false;
  #io: IntersectionObserver | null = null;
  #els = new WeakMap<Element, number>();
  readonly #rows: () => readonly PrSummary[];
  readonly #askedAt: (pr: PrSummary) => number;
  readonly #read: (batch: PrSummary[]) => Promise<void>;

  constructor(rows: () => readonly PrSummary[], askedAt: (pr: PrSummary) => number, read: (batch: PrSummary[]) => Promise<void>) {
    this.#rows = rows;
    this.#askedAt = askedAt;
    this.#read = read;
    if (typeof IntersectionObserver !== 'undefined') {
      this.#io = new IntersectionObserver((entries) => {
        for (const e of entries) {
          const n = this.#els.get(e.target);
          if (n === undefined) continue;
          if (e.isIntersecting) this.#visible.add(n);
          else this.#visible.delete(n);
        }
        void this.kick();
      });
    }
  }

  /** Attachment for a row element. */
  observe = (n: number) => (el: Element): (() => void) => {
    this.#els.set(el, n);
    if (this.#io) this.#io.observe(el);
    else {
      this.#visible.add(n);
      void this.kick();
    }
    return () => {
      this.#io?.unobserve(el);
      this.#visible.delete(n);
    };
  };

  #next(): PrSummary[] {
    const now = Date.now();
    return this.#rows()
      .filter((p) => p.state === 'open' && !p.ci_status && this.#visible.has(p.number) && now - this.#askedAt(p) >= RETRY_MS)
      .slice(0, CHECKS_BATCH);
  }

  /** Read what the rows on screen still miss. Safe to call at any time. */
  async kick(): Promise<void> {
    if (this.#running || this.#disposed) return;
    this.#running = true;
    try {
      let batch = this.#next();
      while (batch.length > 0 && !this.#disposed) {
        const first = batch[0].number;
        await this.#read(batch);
        const rest = this.#next();
        // The reader was busy with something else: the next kick tries again.
        if (rest[0]?.number === first) return;
        batch = rest;
      }
    } finally {
      this.#running = false;
    }
  }

  dispose(): void {
    this.#disposed = true;
    this.#io?.disconnect();
    this.#visible.clear();
  }
}
