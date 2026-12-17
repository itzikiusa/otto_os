// Shared by the shell and the JSON, text and stream transports. A healthy
// supervisor report is authoritative on desktop: while it is replacing the
// binary even a successful response could belong to the previous process.
// Only GET/HEAD are safe to resume. Never retain a write to send after restart.
const RETRIES = [150, 350, 750, 1_250];
const WARM_MS = 6_000;
const HOLD_MS = 15_000;
const BOOT_READ = /^\/(?:auth\/capabilities|workspaces(?:\/[^/?]+(?:\/sessions)?)?)(?:\?|$)/;
// Cold `/meta` probes drive the explicit offline backoff loop in App.svelte;
// keeping `/meta` out of the post-boot `warming()` retry window ensures an
// unreachable daemon surfaces `'offline'` promptly while every shell/tray/page
// startup read gets bounded transient retries.
const COLD_PROBE_READ = /^\/meta(?:\?|$)/;
export const transientStatus = (status: number): boolean => [500, 502, 503, 504].includes(status);

class DaemonReads {
  private epoch = 0;
  private suspended = false;
  private warmUntil = 0;
  private bootUntil = 0;
  private wake = new Set<() => void>();

  /** Speculative discovery can fail before authentication succeeds. */
  boot(): void {
    this.bootUntil = Date.now() + WARM_MS;
  }

  /** WebSocket reconnect can also mean a proxy outage. Keep HTTP available
   *  unless the native supervisor explicitly says it's swapping processes. */
  warming(): void {
    this.warmUntil = Date.now() + WARM_MS;
  }

  suspend(): void {
    if (!this.suspended) this.epoch++;
    this.suspended = true;
  }

  resume(): void {
    this.warming();
    this.suspended = false;
    for (const wake of this.wake) wake();
  }

  private wait(ms: number, signal?: AbortSignal | null): Promise<void> {
    return new Promise((resolve, reject) => {
      const finish = () => {
        clearTimeout(timer);
        this.wake.delete(finish);
        signal?.removeEventListener('abort', finish);
        if (signal?.aborted) reject(signal.reason ?? new DOMException('Canceled', 'AbortError'));
        else resolve();
      };
      const timer = setTimeout(finish, ms);
      this.wake.add(finish);
      signal?.addEventListener('abort', finish, { once: true });
      if (signal?.aborted) finish();
    });
  }

  async read(path: string, signal: AbortSignal | null | undefined, current: () => boolean, send: () => Promise<Response>): Promise<Response> {
    const started = Date.now();
    const boot = started < this.bootUntil && BOOT_READ.test(path);
    const coldProbe = COLD_PROBE_READ.test(path);
    for (let attempt = 0; ; attempt++) {
      if (this.suspended) {
        await this.wait(Math.max(0, HOLD_MS - (Date.now() - started)), signal);
        if (this.suspended) throw new TypeError('Otto is still starting.');
      }
      if (!current() || signal?.aborted) throw signal?.reason ?? new DOMException('Canceled', 'AbortError');
      const epoch = this.epoch;
      const retryable = () => attempt < RETRIES.length && !signal?.aborted &&
        (boot || this.suspended || epoch !== this.epoch || (!coldProbe && Date.now() < this.warmUntil));
      try {
        const response = await send();
        const stale = epoch !== this.epoch;
        if (!stale && !transientStatus(response.status)) return response;
        if (!retryable() && !stale) return response;
        void response.body?.cancel().catch(() => {});
        if (!retryable()) throw new TypeError('Otto is still starting.');
      } catch (error) {
        // Fetch rejects connection refusals with TypeError. An aborted or
        // otherwise failed operation retains its original semantics.
        if (!(error instanceof TypeError) || !retryable()) throw error;
      }
      if (!this.suspended) await this.wait(RETRIES[attempt], signal);
    }
  }
}

export const daemonReads = new DaemonReads();
