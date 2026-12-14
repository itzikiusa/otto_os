import { api } from '../../lib/api/client';
import type { MetricPoint } from '../../lib/api/types/usage';
import { pollWhileVisible } from '../../lib/poll';
import { router } from '../../lib/router.svelte';
import { observeTimings, telemetryComponent, worstFrameGap } from '../../lib/telemetryRuntime';

export const MAX_EVENTS = 200;
const WINDOW_MS = 15 * 60_000;
const STALL_MS = 50;
type Timing = 'Interaction' | 'Frame stall' | 'Request queue' | 'Navigation' | 'Request';
type Sample = { at: number; component: string } & (
  | { kind: Timing; ms: number; queue?: number }
  | { kind: 'Daemon'; cpu: number; rss: number }
);

class RecentPerformance {
  recording = $state(false);
  expires = $state(0);
  samples = $state.raw<Sample[]>([]);
  resourceError = $state(false);
  private dispose?: () => void;
  private expiry?: ReturnType<typeof setTimeout>;
  private retryMetrics?: () => void;

  private push(sample: Sample): void {
    if (Date.now() >= this.expires) { this.clear(); return; }
    this.samples = [sample, ...this.samples.slice(0, MAX_EVENTS - 1)];
  }

  retry(): void { this.retryMetrics?.(); }

  // Keep no storage, no content, no URL and no imported traces. The same
  // 15-minute deadline applies even if the user pauses and resumes.
  start(): void {
    if (this.recording) return;
    if (!this.expires || Date.now() >= this.expires) {
      this.clear();
      this.expires = Date.now() + WINDOW_MS;
      this.expiry = setTimeout(this.clear, WINDOW_MS);
      window.addEventListener('otto:auth-changed', this.clear);
      window.addEventListener('pagehide', this.clear);
    }
    this.recording = true;
    const life = new AbortController();
    const { signal } = life;
    const visible = () => !signal.aborted && !document.hidden && document.hasFocus();
    let since = performance.now();
    let frame: number | null = null;
    const reset = () => {
      if (frame !== null) cancelAnimationFrame(frame);
      frame = null;
      since = performance.now();
      if (Date.now() >= this.expires) this.clear();
    };
    document.addEventListener('visibilitychange', reset, { signal });
    window.addEventListener('blur', reset, { signal });
    window.addEventListener('focus', reset, { signal });

    // Coalesce repeated input while waiting for the next frame. No persistent
    // animation loop. Only read the event timestamp, never keys or values.
    const input = (event: Event) => {
      if (!visible() || frame !== null || (event.target instanceof Element && event.target.closest('[data-performance-panel]'))) return;
      const component = telemetryComponent(router.module);
      const start = performance.now();
      const queue = start - event.timeStamp;
      const delay = queue >= 0 && queue <= WINDOW_MS ? Math.round(queue) : undefined;
      frame = requestAnimationFrame(() => {
        const first = performance.now();
        frame = requestAnimationFrame(() => {
          frame = null;
          if (!visible()) return;
          const worst = worstFrameGap(start, [first, performance.now()]);
          const slow = worst > STALL_MS;
          this.push({ at: Date.now(), component, kind: slow ? 'Frame stall' : 'Interaction',
            ms: Math.round(slow ? worst : first - start), queue: delay });
        });
      });
    };
    for (const type of ['click', 'keydown', 'wheel']) {
      window.addEventListener(type, input, { signal, capture: true, passive: true });
    }

    // Existing application spans contribute only when that separate option
    // is already enabled. Starting a preview never enables the collector.
    const unsubscribe = observeTimings((component, name, start, ms) => {
      if (!visible() || start < since || !Number.isFinite(ms) || ms < 0) return;
      const kind = name === 'ui.request.queue' ? 'Request queue' : name === 'ui.navigation' ? 'Navigation'
        : name === 'ui.frame_delay' ? 'Frame stall' : name === 'http.client' && ms >= STALL_MS ? 'Request' : null;
      if (kind) this.push({ at: Date.now(), component: telemetryComponent(component), kind, ms: Math.round(ms) });
    });

    let latest = 0;
    const resources = pollWhileVisible(async tick => {
      try {
        const point = (await api.bg.get<MetricPoint[]>('/usage/metrics?minutes=1', tick)).at(-1);
        if (signal.aborted || tick.aborted || document.hidden) return;
        this.resourceError = false;
        if (!point) return;
        const at = Date.parse(point.ts);
        if (!Number.isFinite(at) || at <= latest || !Number.isFinite(point.process_cpu_pct) ||
            !Number.isFinite(point.process_rss_mb) || point.process_rss_mb <= 0 || point.process_cpu_pct < 0) return;
        latest = at;
        this.push({ at, component: 'Otto', kind: 'Daemon', cpu: point.process_cpu_pct, rss: point.process_rss_mb });
      } catch {
        if (!signal.aborted && !tick.aborted) this.resourceError = true;
        return false;
      }
    }, { ms: 30_000, signal, lane: 'bg' });
    this.retryMetrics = () => resources.now();
    this.dispose = () => {
      life.abort();
      unsubscribe();
      if (frame !== null) cancelAnimationFrame(frame);
    };
  }

  stop(): void {
    this.dispose?.();
    this.dispose = undefined;
    this.retryMetrics = undefined;
    this.resourceError = false;
    this.recording = false;
  }

  clear = (): void => {
    this.stop();
    clearTimeout(this.expiry);
    window.removeEventListener('otto:auth-changed', this.clear);
    window.removeEventListener('pagehide', this.clear);
    this.samples = [];
    this.expires = 0;
  };
}

export const recentPerformance = new RecentPerformance();
