// Bounded-window live-tail cursor for CloudWatch Logs: drains every
// continuation token within `[windowStart, windowEnd]` before advancing the
// watermark, so dense or equal-timestamp bursts never skip or stall.

export interface TailRequestWindow {
  start: number;
  end: number;
  token: string | null;
}

export interface TailStepOutcome {
  /** True while more continuation pages remain in the active bounded window. */
  draining: boolean;
  /** Updated watermark timestamp (ms). */
  watermark: number;
}

export class LogsTailCursor {
  private watermark: number;
  private activeWindow: { start: number; end: number; token: string; maxTs: number; sawEvents: boolean } | null = null;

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
  recordPage(
    req: TailRequestWindow,
    timestamps: readonly number[],
    nextToken: string | null | undefined,
  ): TailStepOutcome {
    let maxTs = this.activeWindow?.maxTs ?? -1;
    let sawEvents = this.activeWindow?.sawEvents ?? false;
    for (const ts of timestamps) {
      sawEvents = true;
      if (ts > maxTs) maxTs = ts;
    }
    const tok = nextToken && nextToken.length > 0 ? nextToken : null;
    if (tok) {
      this.activeWindow = {
        start: req.start,
        end: req.end,
        token: tok,
        maxTs,
        sawEvents,
      };
      return { draining: true, watermark: this.watermark };
    }
    // Window fully drained: advance watermark safely past equal-timestamp bursts.
    this.activeWindow = null;
    if (sawEvents && maxTs >= this.watermark) {
      this.watermark = maxTs + 1;
    } else {
      // No events matched in this window: keep a 5 s ingestion-lag cushion
      // without ever moving the watermark backwards.
      this.watermark = Math.max(this.watermark, req.end - 5_000);
    }
    return { draining: false, watermark: this.watermark };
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
