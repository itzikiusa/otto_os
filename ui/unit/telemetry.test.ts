import { TELEMETRY_COMPONENTS } from '../src/plugins/telemetry.ts';
import { test } from 'node:test';
import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';
import { webcrypto } from 'node:crypto';
import { performance } from 'node:perf_hooks';
import { loadSource, deferred } from './sourceHarness.ts';

function load(): Record<string, any> & { clocks: () => number } {
  let clocks = 0;
  const telemetry = loadSource(new URL('../src/lib/telemetryRuntime.ts', import.meta.url), {
    '../plugins/telemetry': { TELEMETRY_COMPONENTS },
    './telemetry': { installTelemetryRuntime() {} },
    './poll': { pollWhileVisible: () => { clocks++; return { stop: () => clocks-- }; } },
  }, { crypto: webcrypto, performance });
  return { ...telemetry, clocks: () => clocks };
}

test('initial application hooks need no runtime; an opt-in import connects the same hooks', () => {
  const hooks = loadSource(new URL('../src/lib/telemetry.ts', import.meta.url), {});
  assert.equal(hooks.startMeasurement('ui.render', 'agents'), null);
  assert.equal(hooks.apiComponent('/repos/private'), 'other');
  const runtime = loadSource(new URL('../src/lib/telemetryRuntime.ts', import.meta.url), {
    '../plugins/telemetry': { TELEMETRY_COMPONENTS },
    './telemetry': hooks,
    './poll': { pollWhileVisible: () => ({ stop() {} }) },
  });
  hooks.configureTelemetry(true, async () => {});
  assert.equal(hooks.isTelemetryEnabled(), true);
  assert.equal(hooks.apiComponent('/repos/private'), 'git');
  hooks.startMeasurement('ui.render', 'agents').finish();
  assert.equal(runtime.telemetryState().queued, 1);
  hooks.configureTelemetry(false);
  assert.equal(runtime.telemetryState().queued, 0);
});

test('opt-out creates no clock, span, queue or export; disabling drops in-flight work', async () => {
  const t = load();
  let sends = 0;
  assert.equal(t.startMeasurement('ui.render', 'agents'), null);
  assert.equal(t.clocks(), 0);
  t.configureTelemetry(true, async () => { sends++; });
  assert.equal(t.clocks(), 1);
  const stale = t.startMeasurement('ui.render', 'agents');
  t.configureTelemetry(false);
  stale.finish();
  await t.flushTelemetry();
  assert.equal(t.clocks(), 0);
  assert.equal(t.telemetryState().queued, 0);
  assert.equal(sends, 0);
});

test('queue is bounded, exports are batched and failures do not grow an offline backlog', async () => {
  const t = load();
  const batches: unknown[][] = [];
  t.configureTelemetry(true, async (batch: unknown[]) => { batches.push(batch); throw new Error('offline'); });
  for (let i = 0; i < 600; i++) t.startMeasurement('ui.render', 'agents').finish();
  assert.equal(t.telemetryState().queued, 500);
  assert.equal(t.telemetryState().dropped, 100);
  await t.flushTelemetry();
  assert.equal(batches[0].length, 100);
  assert.equal(t.telemetryState().queued, 400);
  assert.equal(t.telemetryState().dropped, 200);
  t.configureTelemetry(false);
});

test('navigation and request spans share W3C context, and arbitrary fields never leave', async () => {
  const t = load();
  let spans: any[] = [];
  t.configureTelemetry(true, async (batch: any[]) => { spans = batch; });
  const done = t.beginNavigation('git');
  const request = t.startMeasurement('http.client', t.apiComponent('/repos/private-project/prs?token=secret'), 'client');
  request.finish('ok', { 'http.request.method': 'GET', password: 'secret', url: '/private', 'http.response.status_code': 200 });
  done();
  await t.flushTelemetry();
  assert.equal(spans.length, 2);
  assert.equal(spans[0].trace_id, spans[1].trace_id);
  assert.equal(spans[0].parent_span_id, spans[1].span_id);
  assert.equal(spans[0].component, 'git');
  assert.match(request.traceparent, /^00-[a-f0-9]{32}-[a-f0-9]{16}-01$/);
  assert.ok(!JSON.stringify(spans).includes('secret'));
  assert.ok(!JSON.stringify(spans).includes('private'));
  assert.equal(t.apiComponent('/workspaces/private-project/vault/vaults/secret'), 'vault');
  assert.equal(t.apiComponent('/runtime-sessions/private-thread/events'), 'threads');
  assert.equal(t.apiComponent('/workspaces/private-project/runtime-sessions'), 'threads');
  assert.equal(t.apiComponent('/ide/projects'), 'ide');
  assert.equal(t.apiComponent('/api-client/requests'), 'api');
  assert.equal(t.apiComponent('/private-name'), 'other');
  // The navigation counts toward the sidebar's "used lately" by device class only.
  assert.equal(spans[1].name, 'ui.navigation');
  assert.deepEqual(Object.entries(spans[1].attributes), [['otto.device', 'desktop']]);
  t.configureTelemetry(false);
});

test('device class: phone ≤ 640 px, a touch screen up to 1366 px is a tablet, else desktop', () => {
  const t = load();
  assert.equal(t.deviceClass(390, true), 'phone');
  assert.equal(t.deviceClass(640, false), 'phone');
  assert.equal(t.deviceClass(834, true), 'tablet');
  assert.equal(t.deviceClass(1366, true), 'tablet');
  assert.equal(t.deviceClass(834, false), 'desktop');
  assert.equal(t.deviceClass(1440, false), 'desktop');
});

test('one flush at a time; consent revocation aborts delivery and invalidates old spans', async () => {
  const t = load();
  const pending = deferred<void>();
  let calls = 0;
  let signal: AbortSignal | undefined;
  t.configureTelemetry(true, async (_: unknown, s: AbortSignal) => { calls++; signal = s; return pending.promise; });
  t.startMeasurement('ui.render', 'agents').finish();
  const flush = t.flushTelemetry();
  t.startMeasurement('ui.render', 'agents').finish();
  await t.flushTelemetry();
  assert.equal(calls, 1);
  t.configureTelemetry(false);
  assert.equal(signal?.aborted, true);
  pending.resolve();
  await flush;
  assert.equal(t.telemetryState().queued, 0);
});


test('failed transport spans coexist with successful calls without invented HTTP status', async () => {
  const t = load();
  let spans: any[] = [];
  t.configureTelemetry(true, async (batch: any[]) => { spans = batch; });
  t.startMeasurement('http.client', 'git', 'client').finish('error', { 'http.request.method': 'GET' });
  t.startMeasurement('http.client', 'git', 'client').finish('ok', { 'http.response.status_code': 200 });
  await t.flushTelemetry();
  assert.equal(spans.length, 2);
  assert.equal(spans[0].status, 'error');
  assert.ok(!('http.response.status_code' in spans[0].attributes));
  assert.equal(spans[1].attributes['http.response.status_code'], 200);
  t.configureTelemetry(false);
});

test('production HTTP wrapper omits a nonexistent response status on rejection', async () => {
  const t = load();
  let spans: any[] = [];
  t.configureTelemetry(true, async (batch: any[]) => { spans = batch; });
  const { api } = loadSource(new URL('../src/lib/api/client.ts', import.meta.url), {
    '../telemetry': { ...t, clientSpanName: loadSource(new URL('../src/lib/telemetry.ts', import.meta.url), {}).clientSpanName },
    '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
    './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
  }, { location: { port: '7700', origin: 'http://localhost:7700' }, fetch: async () => { throw new Error('network failed'); } });
  await assert.rejects(api.get('/repos/secret/status'));
  await t.flushTelemetry();
  assert.equal(spans.length, 1);
  assert.equal(spans[0].status, 'error');
  assert.ok(!('http.response.status_code' in spans[0].attributes));
  t.configureTelemetry(false);
});

test('configuration fetch retries a temporary failure and never reactivates after disposal', async () => {
  let calls = 0;
  const timers = new Map<number, () => void>();
  let id = 0;
  const states: boolean[] = [];
  const boot = loadSource(new URL('../src/lib/telemetryBoot.ts', import.meta.url), {
    './telemetryRuntime': {},
    './api/client': { api: { get: async () => { if (++calls === 1) throw new Error('temporary'); return { enabled: true }; } }, baseUrl: () => '', getToken: () => 'fixture' },
    './telemetry': { configureTelemetry: (active: boolean) => states.push(active), beginNavigation: () => () => {}, finishNavigationPaint: (_c: string, done: (s?: string) => void) => done() },
  }, {
    window: { addEventListener() {}, removeEventListener() {} },
    requestAnimationFrame: (fn: () => void) => fn(),
    setTimeout: (fn: () => void) => { timers.set(++id, fn); return id; },
    clearTimeout: (key: number) => timers.delete(key),
  });
  const stop = boot.bootTelemetry('agents');
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 1);
  assert.equal(timers.size, 1, 'a failed initial request schedules recovery');
  const retry = [...timers.values()][0]; timers.clear(); retry();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 2);
  assert.equal(states.at(-1), true);
  stop();
  assert.equal(states.at(-1), false);
  assert.equal(timers.size, 0);
});

test('hiding a view during paint discards render and navigation instead of recording timeout latency', async () => {
  const listeners = new Map<string, () => void>();
  const doc = { hidden: false, addEventListener: (name: string, fn: () => void) => listeners.set(name, fn), removeEventListener: (name: string) => listeners.delete(name) };
  let frame: (() => void) | undefined;
  const t = loadSource(new URL('../src/lib/telemetryRuntime.ts', import.meta.url), {
    '../plugins/telemetry': { TELEMETRY_COMPONENTS },
    './telemetry': { installTelemetryRuntime() {} },
    './poll': { pollWhileVisible: () => ({ stop() {} }) },
  }, { crypto: webcrypto, performance, document: doc, requestAnimationFrame: (fn: () => void) => { frame = fn; return 1; }, cancelAnimationFrame: () => { frame = undefined; } });
  t.configureTelemetry(true, async () => {});
  const finish = t.beginNavigation('git');
  t.finishNavigationPaint('git', finish);
  assert.ok(frame);
  doc.hidden = true; listeners.get('visibilitychange')?.();
  assert.equal(t.telemetryState().queued, 0);
  assert.equal(frame, undefined);
  assert.equal(listeners.size, 0);
  t.configureTelemetry(false);
});

for (const pendingPhase of ['config', 'runtime'] as const) {
  test(`disposal during pending ${pendingPhase} cannot activate collection`, async () => {
    const config = deferred<{ enabled: boolean }>();
    const runtime = deferred<object>();
    const states: boolean[] = [];
    const timers = new Set<unknown>();
    const boot = loadSource(new URL('../src/lib/telemetryBoot.ts', import.meta.url), {
      './api/client': { api: { get: () => config.promise }, baseUrl: () => '', getToken: () => 'fixture' },
      // Keep the deferred module promise intact through TypeScript's __importStar.
      './telemetryRuntime': Object.assign(runtime.promise, { __esModule: true }),
      './telemetry': { configureTelemetry: (active: boolean) => states.push(active), beginNavigation: () => () => {}, finishNavigationPaint: (_c: string, done: (s?: string) => void) => done() },
    }, {
      window: { addEventListener() {}, removeEventListener() {} },
      requestAnimationFrame: (fn: () => void) => fn(),
      setTimeout: (fn: unknown) => { timers.add(fn); return fn; },
      clearTimeout: (key: unknown) => timers.delete(key),
    });
    const stop = boot.bootTelemetry('agents');
    if (pendingPhase === 'runtime') {
      config.resolve({ enabled: true });
      await new Promise((resolve) => setImmediate(resolve));
    }
    stop();
    config.resolve({ enabled: true });
    runtime.resolve({});
    await new Promise((resolve) => setImmediate(resolve));
    assert.ok(!states.includes(true));
    assert.equal(states.at(-1), false);
    assert.equal(timers.size, 0);
  });
}

test('a newer disabled configuration wins over a pending runtime import', async () => {
  const runtime = deferred<object>();
  const states: boolean[] = [];
  let calls = 0;
  let refresh: (() => void) | undefined;
  const boot = loadSource(new URL('../src/lib/telemetryBoot.ts', import.meta.url), {
    './api/client': { api: { get: async () => ({ enabled: ++calls === 1 }) }, baseUrl: () => '', getToken: () => 'fixture' },
    // Keep the deferred module promise intact through TypeScript's __importStar.
      './telemetryRuntime': Object.assign(runtime.promise, { __esModule: true }),
    './telemetry': { configureTelemetry: (active: boolean) => states.push(active), beginNavigation: () => () => {}, finishNavigationPaint: (_c: string, done: (s?: string) => void) => done() },
  }, {
    window: { addEventListener: (_: string, fn: () => void) => { refresh = fn; }, removeEventListener() {} },
    requestAnimationFrame: (fn: () => void) => fn(),
  });
  const stop = boot.bootTelemetry('agents');
  await new Promise((resolve) => setImmediate(resolve));
  refresh?.();
  await new Promise((resolve) => setImmediate(resolve));
  runtime.resolve({});
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 2);
  assert.deepEqual(states, [false]);
  stop();
});

test('actual HTTP producer conforms to the shared ingest contract without exporting route identities', async () => {
  const contract = JSON.parse(readFileSync(new URL('../../crates/otto-telemetry/fixtures/ui-ingest.json', import.meta.url), 'utf8'));
  const hooks = loadSource(new URL('../src/lib/telemetry.ts', import.meta.url), {});
  const t = load();
  let spans: any[] = [];
  t.configureTelemetry(true, async (batch: any[]) => { spans = batch; });
  const { api } = loadSource(new URL('../src/lib/api/client.ts', import.meta.url), {
    '../telemetry': { ...t, clientSpanName: hooks.clientSpanName },
    '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
    './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
  }, { location: { port: '7700', origin: 'http://localhost:7700' }, fetch: async () => new Response('{}', { headers: { 'x-otto-route': current.route } }) });
  let current = contract.requests[0];
  const done = t.beginNavigation('git');
  for (current of contract.requests) {
    const path = current.route.replace(/^\/api\/v1/, '').replace('{id}', 'private-project');
    if (current.method === 'POST') await api.post(path);
    else await api.get(path);
  }
  t.startMeasurement('ui.render', 'git').finish();
  t.startMeasurement('ui.thread.open', 'threads').finish();
  t.startMeasurement('ui.thread.send', 'threads').finish();
  done();
  await t.flushTelemetry();
  const clients = spans.filter((span) => span.kind === 'client');
  assert.deepEqual(Array.from(clients, (span) => span.name), contract.requests.map((request: any) => request.name));
  assert.deepEqual(Array.from(clients, (span) => span.component), contract.requests.map((request: any) => request.component));
  const navigation = spans.find((span) => span.name === 'ui.navigation');
  assert.ok(navigation);
  assert.ok(clients.every((span) => span.parent_span_id === navigation.span_id));
  assert.ok(!JSON.stringify(spans).includes('private'));
  t.configureTelemetry(false);
});

test('frame-delay probe records a stalled frame, not a throttled 30 Hz cadence', async () => {
  let clock = 0;
  const frames: Array<() => void> = [];
  const doc = { hidden: false, addEventListener() {}, removeEventListener() {} };
  const t = loadSource(new URL('../src/lib/telemetryRuntime.ts', import.meta.url), {
    '../plugins/telemetry': { TELEMETRY_COMPONENTS },
    './telemetry': { installTelemetryRuntime() {} },
    './poll': { pollWhileVisible: () => ({ stop() {} }) },
  }, {
    crypto: webcrypto,
    performance: { now: () => clock, timeOrigin: 0 },
    document: doc,
    requestAnimationFrame: (fn: () => void) => { frames.push(fn); return frames.length; },
    cancelAnimationFrame() {},
    setTimeout: () => 0,
    clearTimeout() {},
  });
  const batches: Array<Array<{ name: string; duration_ms: number }>> = [];
  t.configureTelemetry(true, async (batch: Array<{ name: string; duration_ms: number }>) => { batches.push(batch); });
  const probe = async (gaps: [number, number]) => {
    const done = t.sampleFrameDelay(new AbortController().signal);
    clock += gaps[0]; frames.shift()!();
    clock += gaps[1]; frames.shift()!();
    await done;
  };
  // Throttled 30 Hz: ~59 ms end to end, but every frame is on time.
  await probe([26, 33]);
  assert.equal(t.telemetryState().queued, 0);
  // A 120 ms main-thread stall before the first frame is real delay.
  await probe([120, 16]);
  assert.equal(t.telemetryState().queued, 1);
  await t.flushTelemetry();
  assert.equal(batches[0][0].name, 'ui.frame_delay');
  assert.equal(batches[0][0].duration_ms, 120);
  assert.equal(t.worstFrameGap(0, [10, 90]), 80);
  t.configureTelemetry(false);
});

test('the 30 s config re-check waits while the window is hidden (the tray polled all day)', async () => {
  let calls = 0;
  const timers = new Map<number, () => void>();
  let id = 0;
  let onVisible: (() => void) | undefined;
  const doc = { hidden: true, addEventListener: (_: string, fn: () => void) => { onVisible = fn; }, removeEventListener: () => { onVisible = undefined; } };
  const boot = loadSource(new URL('../src/lib/telemetryBoot.ts', import.meta.url), {
    './telemetryRuntime': {},
    './api/client': { api: { get: async () => (++calls, { enabled: true }) }, baseUrl: () => '', getToken: () => 'fixture' },
    './telemetry': { configureTelemetry() {}, beginNavigation: () => () => {}, finishNavigationPaint: (_c: string, done: (s?: string) => void) => done() },
  }, {
    document: doc,
    window: { addEventListener() {}, removeEventListener() {} },
    requestAnimationFrame: (fn: () => void) => fn(),
    setTimeout: (fn: () => void) => { timers.set(++id, fn); return id; },
    clearTimeout: (key: number) => timers.delete(key),
  });
  const stop = boot.bootTelemetry('tray');
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 1);
  const tick = [...timers.values()][0]; timers.clear(); tick();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 1, 'no request while hidden');
  doc.hidden = false; onVisible?.();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 2, 'the owed re-check runs when the window shows');
  stop();
});

test('an abandoned thread open is dropped as canceled, not recorded as an error', () => {
  // telemetryRuntime drops only the exact status 'canceled'; 'cancelled' was
  // recorded as an ui.thread.open error (2 of 27 in the field).
  const src = readFileSync(new URL('../src/modules/threads/runtime/runtimeView.svelte.ts', import.meta.url), 'utf8');
  assert.doesNotMatch(src, /finish\('cancelled'\)/);
  assert.match(src, /openSpan\.finish\('canceled'\)/);
});

test('a failed config read retries only once the hidden window shows', async () => {
  let calls = 0;
  const timers: (() => void)[] = [];
  let onVisible: (() => void) | undefined;
  const doc = { hidden: true, addEventListener: (_: string, fn: () => void) => { onVisible = fn; }, removeEventListener: () => { onVisible = undefined; } };
  const boot = loadSource(new URL('../src/lib/telemetryBoot.ts', import.meta.url), {
    './telemetryRuntime': {},
    './api/client': { api: { get: async () => { calls++; throw new Error('daemon down'); } }, baseUrl: () => '', getToken: () => 'fixture' },
    './telemetry': { configureTelemetry() {}, beginNavigation: () => () => {}, finishNavigationPaint: (_c: string, done: (s?: string) => void) => done() },
  }, {
    document: doc,
    window: { addEventListener() {}, removeEventListener() {} },
    requestAnimationFrame: (fn: () => void) => fn(),
    setTimeout: (fn: () => void) => (timers.push(fn), timers.length),
    clearTimeout: () => {},
  });
  const stop = boot.bootTelemetry('tray');
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 1);
  timers.at(-1)!();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 1, 'no retry while hidden');
  doc.hidden = false; onVisible?.();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 2);
  stop();
});

test('unfocused window and visibility resume grace suppress false ui.frame_delay; focused stall attributes to active module', async () => {
  let clock = 10_000;
  let focused = false;
  const frames: Array<() => void> = [];
  const docListeners = new Map<string, Set<() => void>>();
  const winListeners = new Map<string, Set<() => void>>();
  const doc = {
    hidden: false,
    hasFocus: () => focused,
    addEventListener: (name: string, fn: () => void) => {
      if (!docListeners.has(name)) docListeners.set(name, new Set());
      docListeners.get(name)!.add(fn);
    },
    removeEventListener: (name: string, fn: () => void) => { docListeners.get(name)?.delete(fn); },
  };
  const win = {
    innerWidth: 1440,
    addEventListener: (name: string, fn: () => void) => {
      if (!winListeners.has(name)) winListeners.set(name, new Set());
      winListeners.get(name)!.add(fn);
    },
    removeEventListener: (name: string, fn: () => void) => { winListeners.get(name)?.delete(fn); },
  };
  let pollMs = 0;
  const t = loadSource(new URL('../src/lib/telemetryRuntime.ts', import.meta.url), {
    '../plugins/telemetry': { TELEMETRY_COMPONENTS },
    './telemetry': { installTelemetryRuntime() {} },
    './poll': { pollWhileVisible: (_fn: unknown, opts: { ms: number }) => { pollMs = opts.ms; return { stop() {} }; } },
  }, {
    crypto: webcrypto,
    performance: { now: () => clock, timeOrigin: 0 },
    document: doc,
    window: win,
    requestAnimationFrame: (fn: () => void) => { frames.push(fn); return frames.length; },
    cancelAnimationFrame() {},
    setTimeout: () => 0,
    clearTimeout() {},
  });
  let spans: any[] = [];
  t.configureTelemetry(true, async (batch: any[]) => { spans = batch; });
  assert.equal(pollMs, 30_000);
  // Active module attribution + route template.
  const doneNav = t.beginNavigation('database', '/database');
  doneNav();
  // Unfocused: probe exits without queuing frames or spans.
  await t.sampleFrameDelay(new AbortController().signal);
  assert.equal(frames.length, 0);
  // Focused, but window blurs mid-probe -> canceled.
  focused = true;
  const blurred = t.sampleFrameDelay(new AbortController().signal);
  clock += 300;
  for (const fn of [...(winListeners.get('blur') ?? [])]) fn();
  await blurred;
  frames.length = 0;
  // Visibility resume within 1s grace -> ignored.
  for (const fn of [...(docListeners.get('visibilitychange') ?? [])]) fn();
  clock += 500;
  await t.sampleFrameDelay(new AbortController().signal);
  assert.equal(frames.length, 0);
  // After grace period, a real focused stall is attributed to the active module ('database').
  clock += 2000;
  const real = t.sampleFrameDelay(new AbortController().signal);
  clock += 120; frames.shift()!();
  clock += 16; frames.shift()!();
  await real;
  await t.flushTelemetry();
  const nav = spans.find((s) => s.name === 'ui.navigation');
  assert.equal(nav.attributes['otto.route'], '/database');
  const delay = spans.find((s) => s.name === 'ui.frame_delay');
  assert.ok(delay);
  assert.equal(delay.component, 'database');
  assert.equal(delay.duration_ms, 120);
  t.configureTelemetry(false);
});

test('telemetryBoot skips beginNavigation while document is hidden', async () => {
  let navCalls = 0;
  const doc = { hidden: true, addEventListener() {}, removeEventListener() {} };
  const boot = loadSource(new URL('../src/lib/telemetryBoot.ts', import.meta.url), {
    './telemetryRuntime': {},
    './api/client': { api: { get: async () => ({ enabled: true }) }, baseUrl: () => '', getToken: () => 'fixture' },
    './telemetry': {
      configureTelemetry() {},
      beginNavigation: () => { navCalls++; return () => {}; },
      finishNavigationPaint: (_c: string, done: (s?: string) => void) => done(),
    },
  }, {
    document: doc,
    window: { addEventListener() {}, removeEventListener() {} },
    setTimeout: () => 0,
    clearTimeout() {},
  });
  const stop = boot.bootTelemetry('tray');
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(navCalls, 0);
  stop();
});

test('client spans treat 404 as ok, drop AbortError as canceled, and gate decode/queue spans with parent linking', async () => {
  let clock = 100;
  const t = loadSource(new URL('../src/lib/telemetryRuntime.ts', import.meta.url), {
    '../plugins/telemetry': { TELEMETRY_COMPONENTS },
    './telemetry': { installTelemetryRuntime() {} },
    './poll': { pollWhileVisible: () => ({ stop() {} }) },
  }, { crypto: webcrypto, performance: { now: () => clock, timeOrigin: 0 } });
  let spans: any[] = [];
  t.configureTelemetry(true, async (batch: any[]) => { spans = batch; });
  const hooks = loadSource(new URL('../src/lib/telemetry.ts', import.meta.url), {});
  const { api } = loadSource(new URL('../src/lib/api/client.ts', import.meta.url), {
    '../telemetry': { ...t, clientSpanName: hooks.clientSpanName },
    '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
    './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
  }, {
    location: { port: '7700', origin: 'http://localhost:7700' },
    performance: { now: () => clock, timeOrigin: 0 },
    fetch: async (url: string, init?: RequestInit) => {
      if (url.includes('/abort')) throw new DOMException('aborted', 'AbortError');
      if (url.includes('/missing')) return new Response('{"code":"not_found","message":"nope"}', { status: 404 });
      if (url.includes('/slow-decode')) {
        return {
          ok: true,
          status: 200,
          headers: new Headers(),
          text: async () => { clock += 12; return '{"ok":true}'; },
        } as unknown as Response;
      }
      if (init?.signal?.aborted) throw new DOMException('aborted', 'AbortError');
      return new Response('{"fast":true}', { status: 200 });
    },
  });
  await assert.rejects(api.get('/abort'));
  await assert.rejects(api.get('/missing'));
  await api.get('/fast-decode');
  await api.get('/slow-decode');
  await t.flushTelemetry();
  // Aborted call was dropped ('canceled'); 404 is 'ok' with status 404; only slow-decode emitted ui.response.decode linked to its http.client span.
  const clients = spans.filter((s) => s.name === 'http.client');
  assert.equal(clients.length, 3);
  const notFound = clients.find((s) => s.attributes['http.response.status_code'] === 404);
  assert.equal(notFound?.status, 'ok');
  const decodes = spans.filter((s) => s.name === 'ui.response.decode');
  assert.equal(decodes.length, 1);
  assert.equal(decodes[0].trace_id, clients[2].trace_id);
  assert.equal(decodes[0].parent_span_id, clients[2].span_id);
  assert.equal(decodes[0].duration_ms, 12);
  t.configureTelemetry(false);
});
