// Re-reading something already on screen because it may have changed outside
// this view: at most one run at a time and one per `gapMs` (the last request
// is never lost), nothing while the view is hidden (one run when it shows
// again), and a failed run keeps what is shown until the next request.

export class QuietRefresh {
  private readonly run: () => unknown;
  private readonly visible: () => boolean;
  private readonly gapMs: number;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private last = -Infinity;
  private running = false;
  private owed = false;
  private stopped = false;

  constructor(run: () => unknown, visible: () => boolean, gapMs = 4_000) {
    this.run = run;
    this.visible = visible;
    this.gapMs = gapMs;
  }

  request(): void {
    if (this.stopped) return;
    if (this.running || !this.visible()) {
      this.owed = true;
      return;
    }
    if (this.timer !== null) return;
    const wait = this.last + this.gapMs - Date.now();
    if (wait <= 0) return void this.fire();
    this.timer = setTimeout(() => {
      this.timer = null;
      if (this.visible()) void this.fire();
      else this.owed = true;
    }, wait);
  }

  /** The view shows again: pay an owed run. */
  resume(): void {
    if (this.owed && !this.running && this.visible()) {
      this.owed = false;
      this.request();
    }
  }

  stop(): void {
    this.stopped = true;
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
  }

  private async fire(): Promise<void> {
    this.running = true;
    this.owed = false;
    this.last = Date.now();
    try {
      await this.run();
    } catch {
      /* quiet: the shown data stays */
    } finally {
      this.running = false;
      this.resume();
    }
  }
}
