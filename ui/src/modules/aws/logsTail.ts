// Bounded-window live-tail cursor for CloudWatch Logs: drains every
// continuation token within `[windowStart, windowEnd]` before advancing the
// watermark, so dense or equal-timestamp bursts never skip or stall.

export interface TailRequestWindow {
  start: number;
  end: number;
  token: string | null;
}

export interface TailEvent {
  id: string;
  timestamp: number;
}

export interface TailStepOutcome {
  /** True while more continuation pages remain in the active bounded window. */
  draining: boolean;
  /** Updated watermark timestamp (ms). */
  watermark: number;
  /** Events of this page not already delivered at the watermark millisecond. */
  fresh: TailEvent[];
}

export class LogsTailCursor {
  private watermark: number;
  /** Ids already delivered whose timestamp equals the watermark: the next
   *  window restarts AT the watermark (CloudWatch ingests late events with an
   *  equal timestamp), so these are the only rows it may legitimately repeat. */
  private seenAtWatermark = new Set<string>();
  private activeWindow: {
    start: number;
    end: number;
    token: string;
    maxTs: number;
    sawEvents: boolean;
    idsAtMax: Set<string>;
  } | null = null;

  constructor(initialWatermark: number) {
    this.watermark = initialWatermark;
  }

  /** Compute the next bounded `FilterLogEvents` request window. */
  nextRequest(nowMs: number): TailRequestWindow | null {
    if (this.activeWindow) {
      return {
        start: this.activeWindow.start,
        end: this.activeWindow.end,
        token: this.activeWindow.token,
      };
    }
    const end = Math.max(nowMs, this.watermark);
    if (end < this.watermark) return null;
    return { start: this.watermark, end, token: null };
  }

  /** Record a page returned for `req` and decide whether to keep draining or
   *  advance the watermark past the completed window. */
  recordPage<E extends TailEvent>(
    req: TailRequestWindow,
    events: readonly E[],
    nextToken: string | null | undefined,
  ): TailStepOutcome & { fresh: E[] } {
    let maxTs = this.activeWindow?.maxTs ?? -1;
    let sawEvents = this.activeWindow?.sawEvents ?? false;
    const idsAtMax = this.activeWindow?.idsAtMax ?? new Set<string>();
    const fresh: E[] = [];
    for (const ev of events) {
      if (ev.timestamp === this.watermark && this.seenAtWatermark.has(ev.id)) continue;
      fresh.push(ev);
      sawEvents = true;
      if (ev.timestamp > maxTs) {
        maxTs = ev.timestamp;
        idsAtMax.clear();
      }
      if (ev.timestamp === maxTs) idsAtMax.add(ev.id);
    }
    const tok = nextToken && nextToken.length > 0 ? nextToken : null;
    if (tok) {
      this.activeWindow = {
        start: req.start,
        end: req.end,
        token: tok,
        maxTs,
        sawEvents,
        idsAtMax,
      };
      return { draining: true, watermark: this.watermark, fresh };
    }
    // Window fully drained: resume AT the newest timestamp (not maxTs + 1) so a
    // late event ingested with the same millisecond is still fetched; the ids
    // already delivered at that millisecond are skipped on the next window.
    this.activeWindow = null;
    if (sawEvents && maxTs >= this.watermark) {
      if (maxTs === this.watermark) {
        for (const id of idsAtMax) this.seenAtWatermark.add(id);
      } else {
        this.watermark = maxTs;
        this.seenAtWatermark = new Set(idsAtMax);
      }
    } else if (req.end - 5_000 > this.watermark) {
      // No new events matched: keep a 5 s ingestion-lag cushion without ever
      // moving the watermark backwards.
      this.watermark = req.end - 5_000;
      this.seenAtWatermark = new Set();
    }
    return { draining: false, watermark: this.watermark, fresh };
  }

  /** Abandon a stale/expired continuation token without losing the watermark. */
  resetActiveWindow(): void {
    this.activeWindow = null;
  }

  get currentWatermark(): number {
    return this.watermark;
  }

  get isDraining(): boolean {
    return this.activeWindow !== null;
  }
}
