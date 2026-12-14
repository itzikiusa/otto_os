import { installTelemetryRuntime, type UiSpan, type Measurement, type SpanParent } from './telemetry';
import { pollWhileVisible, type Poller } from './poll';
/** Bounded, opt-in application measurements. No URLs, payloads or user text. */

export const TELEMETRY_COMPONENTS = [
  'agents', 'threads', 'ide', 'workbench', 'connections', 'history', 'assistant', 'home', 'git', 'database', 'api', 'vault',
  'mission-control', 'rooms', 'workflows', 'scheduled-tasks', 'personal-agents',
  'loops', 'swarm', 'product', 'design', 'canvas', 'browser', 'run-with-otto',
  'mcp', 'brokers', 'kubernetes', 'containers', 'ci', 'aws', 'insights', 'usage', 'skills-eval',
  'proof', 'settings', 'walkthroughs', 'plugin', 'snip', 'shell', 'other',
] as const;
const components = new Set<string>(TELEMETRY_COMPONENTS);
export function telemetryComponent(value: string): string {
  return components.has(value) ? value : 'other';
}

function segmentComponent(seg: string | undefined): string {
  if (seg === 'sessions') return 'agents';
  if (seg === 'runtime-sessions') return 'threads';
  if (seg === 'repos') return 'git';
  if (seg === 'connections' || seg === 'db') return 'database';
  if (seg === 'k8s') return 'kubernetes';
  if (seg === 'api-client') return 'api';
  return telemetryComponent(seg ?? 'other');
}

/** Never retain a path segment unless it is a known, static module name. */
export function apiComponent(path: string): string {
  const parts = path.split('?')[0].split('/').filter(Boolean);
  const offset = parts[0] === 'api' && parts[1] === 'v1' ? 2 : 0;
  const root = parts[offset];
  if (root === 'workspaces') return segmentComponent(parts[offset + 2]);
  return segmentComponent(root);
}

const SAFE_NAME = /^[a-z0-9._-]{1,96}$/;

type Sender = (spans: UiSpan[], signal: AbortSignal) => Promise<void>;

type Context = { traceId: string; spanId: string };
const MAX_QUEUE = 500;
const BATCH_SIZE = 100;
const FLUSH_INTERVAL_MS = 30_000;
const VISIBILITY_RESUME_GRACE_MS = 1000;
let enabled = false;
let generation = 0;
let queue: UiSpan[] = [];
let sender: Sender | null = null;
let timer: Poller | null = null;
let pending: AbortController | null = null;
let observer: PerformanceObserver | null = null;
let navigation: Context | null = null;
let navGeneration = 0;
let activeModule = 'shell';
let lastVisibleAt = -Infinity;
let visibilityBound = false;
let dropped = 0;
let flushScheduled = false;
// Independent, window-local Diagnostics preview. Pass only numeric timing
// and fixed component/operation labels, never span attributes or identifiers.
type TimingListener = (component: string, name: string, start: number, ms: number) => void;
let preview: TimingListener | null = null;
export function observeTimings(listener: TimingListener): () => void {
  preview = listener;
  return () => { if (preview === listener) preview = null; };
}

function onVisibilityResume(): void {
  if (typeof document !== 'undefined' && !document.hidden) {
    lastVisibleAt = performance.now();
  }
}

function id(bytes: number): string {
  return Array.from(crypto.getRandomValues(new Uint8Array(bytes)), (n) => n.toString(16).padStart(2, '0')).join('');
}

export function isTelemetryEnabled(): boolean { return enabled; }

export function telemetryState(): { enabled: boolean; queued: number; dropped: number } {
  return { enabled, queued: queue.length, dropped };
}

export function configureTelemetry(active: boolean, send?: Sender): void {
  if (send) sender = send;
  if (active === enabled) return;
  enabled = active;
  generation++;
  if (!active) {
    queue = [];
    navigation = null;
    pending?.abort();
    pending = null;
    timer?.stop();
    timer = null;
    observer?.disconnect();
    observer = null;
    if (visibilityBound && typeof document !== 'undefined' && typeof document.removeEventListener === 'function') {
      document.removeEventListener('visibilitychange', onVisibilityResume);
      visibilityBound = false;
    }
    lastVisibleAt = -Infinity;
    return;
  }
  if (!visibilityBound && typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
    document.addEventListener('visibilitychange', onVisibilityResume);
    visibilityBound = true;
  }
  timer = pollWhileVisible(async (signal) => { await flushTelemetry(); await sampleFrameDelay(signal); }, { ms: FLUSH_INTERVAL_MS, immediate: false });
  // WebKit does not currently implement longtask. Absence means unsupported.
  if (typeof PerformanceObserver !== 'undefined' && PerformanceObserver.supportedEntryTypes.includes('longtask')) {
    observer = new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        const measure = startMeasurement('ui.long_task', activeModule, 'internal', entry.startTime);
        measure?.finish('ok', { 'otto.duration_ms': entry.duration });
      }
    });
    observer.observe({ type: 'longtask' });
  }
}

function scheduleFullBatch(): void {
  if (!enabled || pending || flushScheduled || queue.length < BATCH_SIZE) return;
  flushScheduled = true;
  queueMicrotask(() => { flushScheduled = false; void flushTelemetry(); });
}

export async function flushTelemetry(): Promise<void> {
  if (!enabled || pending || !sender || !queue.length) return;
  const controller = new AbortController();
  pending = controller;
  const batch = queue.splice(0, BATCH_SIZE);
  const epoch = generation;
  const timeout = setTimeout(() => controller.abort(), 3000);
  let accepted = false;
  try {
    await sender(batch, controller.signal);
    accepted = true;
  } catch {
    // Best effort, never a retry storm or an unbounded offline backlog.
    if (epoch === generation) dropped += batch.length;
  } finally {
    clearTimeout(timeout);
    if (pending === controller) pending = null;
    if (accepted && epoch === generation) scheduleFullBatch();
  }
}

const attributesAllowed = new Set(['http.request.method', 'http.response.status_code', 'otto.lane', 'otto.phase', 'otto.device', 'otto.route']);

/** The device class a navigation is counted under (desktop / phone / tablet),
 *  by the same viewport tiers the shell lays out for. Nothing more specific. */
export function deviceClass(width: number, coarse: boolean): 'desktop' | 'phone' | 'tablet' {
  if (width <= 640) return 'phone';
  return coarse && width <= 1366 ? 'tablet' : 'desktop';
}
function startUnixNano(start: number): string {
  const totalMs = performance.timeOrigin + start;
  const wholeMs = Math.floor(totalMs);
  const subNs = Math.round((totalMs - wholeMs) * 1_000_000);
  return (BigInt(wholeMs) * 1_000_000n + BigInt(subNs)).toString();
}

export function startMeasurement(
  name: string,
  component: string,
  kind = 'internal',
  start = performance.now(),
  parent?: SpanParent,
): Measurement | null {
  if (!enabled) return null;
  const epoch = generation;
  const resolved = parent ?? navigation;
  const context = { traceId: resolved?.traceId ?? id(16), spanId: id(8) };
  const parentId = resolved?.spanId ?? null;
  let done = false;
  return {
    traceparent: `00-${context.traceId}-${context.spanId}-01`,
    traceId: context.traceId,
    spanId: context.spanId,
    finish(status = 'ok', attributes = {}, rename?: string) {
      if (done || !enabled || generation !== epoch) return;
      done = true;
      if (status === 'canceled') return;
      if (queue.length >= MAX_QUEUE) { dropped++; return; }
      const safe: Record<string, string | number> = {};
      for (const [key, value] of Object.entries(attributes)) {
        if (attributesAllowed.has(key) && (typeof value === 'number' ? Number.isFinite(value) : value.length <= 64)) safe[key] = value;
      }
      const duration = typeof attributes['otto.duration_ms'] === 'number'
        ? attributes['otto.duration_ms'] : performance.now() - start;
      if (!Number.isFinite(duration) || duration < 0) return;
      if (preview && (name === 'ui.request.queue' || name === 'ui.navigation' || name === 'ui.frame_delay' || name === 'http.client')) {
        preview(telemetryComponent(component), name, start, duration);
      }
      queue.push({ trace_id: context.traceId, span_id: context.spanId, parent_span_id: parentId,
        name: rename && SAFE_NAME.test(rename) ? rename : name, component: telemetryComponent(component), kind,
        // Exact u64 decimal string (accepted by Rust `deserialize_nano` in otto-telemetry/src/types.rs)
        // to avoid float64 truncation above Number.MAX_SAFE_INTEGER (~8 bits lost).
        start_unix_nano: startUnixNano(start) as unknown as number,
        duration_ms: Math.min(duration, 3600000), status: status === 'ok' ? 'ok' : 'error', attributes: safe });
      scheduleFullBatch();
    },
  };
}

/** Scope the next navigation; async API spans inherit its trace until first paint. */
export function beginNavigation(module: string, route?: string): (status?: string) => void {
  activeModule = telemetryComponent(module);
  if (!enabled) return () => {};
  const seq = ++navGeneration;
  navigation = null;
  const measure = startMeasurement('ui.navigation', module);
  if (measure) {
    navigation = { traceId: measure.traceId, spanId: measure.spanId };
  }
  const device = typeof window === 'undefined' ? 'desktop' : deviceClass(window.innerWidth, window.matchMedia?.('(pointer: coarse)').matches ?? false);
  return (status = 'ok') => {
    const attrs: Record<string, string | number> = { 'otto.device': device };
    if (route) attrs['otto.route'] = route;
    measure?.finish(status, attrs);
    if (seq === navGeneration) navigation = null;
  };
}


/** Complete only foreground, focused frame samples; background/unfocused throttling is not latency. */
function afterFrames(signal: AbortSignal | undefined, complete: (painted: boolean, frames: number[]) => void): void {
  const unfocused = (): boolean => typeof document !== 'undefined' && typeof document.hasFocus === 'function' && !document.hasFocus();
  if (signal?.aborted || typeof requestAnimationFrame === 'undefined' || typeof document === 'undefined' || document.hidden || unfocused()) { complete(false, []); return; }
  let frame = 0;
  let finished = false;
  const frames: number[] = [];
  const hasWindow = typeof window !== 'undefined' && typeof window.addEventListener === 'function';
  const finish = (painted: boolean) => {
    if (finished) return;
    finished = true;
    cancelAnimationFrame(frame);
    clearTimeout(timeout);
    signal?.removeEventListener('abort', canceled);
    document.removeEventListener('visibilitychange', visibility);
    if (hasWindow) window.removeEventListener('blur', canceled);
    complete(painted && !document.hidden && !unfocused() && !signal?.aborted, frames);
  };
  const canceled = () => finish(false);
  const visibility = () => { if (document.hidden) canceled(); };
  const timeout = setTimeout(canceled, 1000);
  signal?.addEventListener('abort', canceled, { once: true });
  document.addEventListener('visibilitychange', visibility);
  if (hasWindow) window.addEventListener('blur', canceled, { once: true });
  frame = requestAnimationFrame(() => { frames.push(performance.now()); frame = requestAnimationFrame(() => { frames.push(performance.now()); finish(true); }); });
}

export function finishNavigationPaint(component: string, done: (status?: string) => void, route?: string): void {
  if (!enabled) { done('canceled'); return; }
  const render = startMeasurement('ui.render', component);
  afterFrames(undefined, (painted) => {
    render?.finish(painted ? 'ok' : 'canceled', route ? { 'otto.route': route } : {});
    done(painted ? 'ok' : 'canceled');
  });
}

/** Main-thread delay worth recording: a 30 Hz frame is 33 ms, so a gap over
 *  this is a stalled frame at any refresh rate WebKit throttles to. */
const FRAME_DELAY_MS = 50;

/** The longest single wait of a two-frame probe started at `start`: probe →
 *  first frame, or first → second frame. Not their SUM: two frames at a
 *  throttled 30 Hz (an unfocused window, Low Power Mode) take 33–67 ms end to
 *  end with an idle main thread, which recorded a constant ≈59 ms "delay". */
export function worstFrameGap(start: number, frames: number[]): number {
  let prev = start;
  let worst = 0;
  for (const at of frames) {
    worst = Math.max(worst, at - prev);
    prev = at;
  }
  return worst;
}

/** One two-frame latency probe per export tick; no perpetual 60 Hz monitor. */
export function sampleFrameDelay(signal: AbortSignal): Promise<void> {
  if (!enabled || signal.aborted) return Promise.resolve();
  const start = performance.now();
  if (start - lastVisibleAt < VISIBILITY_RESUME_GRACE_MS) return Promise.resolve();
  return new Promise((resolve) => afterFrames(signal, (painted, frames) => {
    if (!painted || !enabled || performance.now() - lastVisibleAt < VISIBILITY_RESUME_GRACE_MS) { resolve(); return; }
    const worst = worstFrameGap(start, frames);
    // The span covers only the stalled gap, so its duration is the delay.
    if (worst > FRAME_DELAY_MS) startMeasurement('ui.frame_delay', activeModule, 'internal', performance.now() - worst)?.finish();
    resolve();
  }));
}

installTelemetryRuntime({ configureTelemetry, isTelemetryEnabled, telemetryState, apiComponent, startMeasurement, beginNavigation, finishNavigationPaint, flushTelemetry });
