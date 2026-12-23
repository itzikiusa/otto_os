import { getDateTimeFormat } from '../intlCache.ts';
// Shared 1-second clock for relative-time labels ("3m ago") that must tick
// without each component spinning its own interval. One interval drives a single
// reactive `ms`; reading `now()` or calling `rel(ts)` inside a template/$derived
// re-renders it every second. Mirrors the singleton-store idiom in
// viewport.svelte.ts. SSR-safe: no interval when `window` is absent.

import { untrack } from 'svelte';

const UNFOCUSED_TICK_MS = 15_000;

class Clock {
  ms = $state(Date.now());
  /** Changes once a minute (A3): readers of minute-grain labels ("4h idle")
   *  re-run 60× less often than on the 1-second tick. */
  minuteMs = $state(Math.floor(Date.now() / 60_000) * 60_000);
  private timer: ReturnType<typeof setInterval> | null = null;
  private cadence = 0;

  private tick(): void {
    this.ms = Date.now();
    const m = Math.floor(this.ms / 60_000) * 60_000;
    if (m !== this.minuteMs) this.minuteMs = m;
  }

  private start(): void {
    const doc = typeof document === 'undefined' ? null : document;
    if (doc?.hidden) { this.stop(); return; }
    // Slow the timer itself when behind another app, not just its writes.
    const cadence = doc?.hasFocus?.() === false ? UNFOCUSED_TICK_MS : 1000;
    if (this.timer !== null && cadence === this.cadence) return;
    this.stop();
    this.cadence = cadence;
    this.timer = setInterval(() => {
      if (doc?.hidden) { this.stop(); return; }
      if (cadence === UNFOCUSED_TICK_MS && Date.now() - this.ms < cadence) return;
      this.tick();
    }, cadence);
  }

  private stop(): void {
    if (this.timer !== null) {
      if (typeof clearInterval === 'function') clearInterval(this.timer);
      this.timer = null;
    }
  }

  constructor() {
    if (typeof window !== 'undefined') {
      // A hidden window paints nothing, so pause the 1s interval completely and
      // tick immediately when visible again. Unfocused windows step every 15 s.
      this.start();
      window.addEventListener('blur', () => this.start());
      window.addEventListener('focus', () => {
        this.tick();
        this.start();
      });
      if (typeof document !== 'undefined') {
        document.addEventListener('visibilitychange', () => {
          if (document.hidden) {
            this.stop();
          } else {
            this.tick();
            this.start();
          }
        });
      }
    }
  }
}

const clock = new Clock();

/** Reactive current epoch-ms. Call inside a reactive context to tick every 1s. */
export function now(): number {
  return clock.ms;
}

/** Reactive epoch-ms floored to the minute: re-evaluates once a minute. Use it
 *  where a label only changes per minute, so a dozen panes don't recompute
 *  every second. */
export function nowMinute(): number {
  return clock.minuteMs;
}

function toMs(ts: number | string | Date): number {
  const n = typeof ts === 'number' ? ts : ts instanceof Date ? ts.getTime() : Date.parse(ts);
  return Number.isFinite(n) && Math.abs(n) <= 8.64e15 ? n : 0;
}

export interface RelOptions {
  /** Dense rows (agent lists, chips): drop the "ago" suffix — "3m", not
   *  "3m ago". Future deltas keep "in …" (a bare "3m" would read as past). */
  compact?: boolean;
  /** Inside a sentence: "3 min", "2 h", "4 d" instead of "3m", "2h", "4d". */
  long?: boolean;
}

/**
 * Compact relative-time label vs the shared clock: "now", "5s", "3m", "2h",
 * "4d", or an absolute date beyond ~30 days. Past deltas get "ago"; future
 * deltas get "in …". Reactive — re-evaluates as the clock ticks. This is the
 * ONE relative-time formatter (content.md §7): pass `{ compact: true }` instead
 * of writing a local "3m" ladder.
 */
const SHORT_DATE_FMT = getDateTimeFormat();

export function rel(ts: number | string | Date, opts: RelOptions = {}): string {
  const t = toMs(ts);
  if (!t) return '';
  // Subscribe only as finely as the label can change. Under a minute it flips
  // every second ("now", "5s", …), at 1 min..30 days it follows the 60 s minute
  // tick, and past 30 days the static date never changes on clock ticks.
  const cur = untrack(() => clock.ms);
  const absCur = Math.abs(cur - t);
  if (absCur >= 2_592_000_000) return SHORT_DATE_FMT.format(new Date(t));
  let nowMs: number;
  if (absCur >= 60_000) {
    void clock.minuteMs;
    nowMs = cur;
  } else {
    nowMs = clock.ms;
  }
  const diff = nowMs - t;
  const future = diff < 0;
  const s = Math.floor(Math.abs(diff) / 1000);
  const unit = (n: number, short: string, long = short): string => (opts.long ? `${n} ${long}` : `${n}${short}`);
  let body: string;
  if (s < 5) return 'now';
  if (s < 60) body = unit(s, 's');
  else if (s < 3600) body = unit(Math.floor(s / 60), 'm', 'min');
  else if (s < 86400) body = unit(Math.floor(s / 3600), 'h');
  else if (s < 2592000) body = unit(Math.floor(s / 86400), 'd');
  else return SHORT_DATE_FMT.format(new Date(t));
  if (future) return `in ${body}`;
  return opts.compact ? body : `${body} ago`;
}
