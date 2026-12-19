import { TELEMETRY_COMPONENTS } from '../src/plugins/telemetry.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

function fixture() {
  let expiry: () => void = () => {};
  let ttl = 0;
  const window = new EventTarget();
  const document = Object.assign(new EventTarget(), { hidden: false, hasFocus: () => true });
  const resources = deferred<unknown[]>();
  let sample = async () => {};
  const timing = loadSource(new URL('../src/lib/telemetryRuntime.ts', import.meta.url), {
    '../plugins/telemetry': { TELEMETRY_COMPONENTS },
    './telemetry': { installTelemetryRuntime() {} },
    './poll': { pollWhileVisible: () => ({ stop() {} }) },
  });
  const { recentPerformance: history, MAX_EVENTS } = loadSource(new URL('../src/modules/usage/performanceHistory.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { bg: { get: () => resources.promise } } },
    '../../lib/poll': { pollWhileVisible: (read: (tick: AbortSignal) => Promise<void>) => {
      sample = () => read(new AbortController().signal);
      return { now: sample };
    } },
    '../../lib/router.svelte': { router: { module: 'home' } },
    '../../lib/telemetryRuntime': timing,
  }, {
    document, window, setTimeout: (run: () => void, ms: number) => { ttl = ms; expiry = run; }, clearTimeout() {},
  });
  function emit(ms: number) {
    timing.startMeasurement('ui.request.queue', 'threads')?.finish('ok', { 'otto.duration_ms': ms });
  }
  return { history, timing, document, window, emit, max: MAX_EVENTS, ttl: () => ttl, expire: () => expiry(), resources, sample: () => sample() };
}

test('recent performance is independent of collector opt-in and rejects labels and old work', () => {
  const { history, timing, emit, document } = fixture();
  assert.equal(history.recording, false);
  history.start();
  assert.equal(timing.isTelemetryEnabled(), false);
  history.stop();
  timing.configureTelemetry(true, async () => {});
  const before = timing.startMeasurement('ui.navigation', 'home');
  history.start();
  before.finish();
  timing.startMeasurement('private-operation', 'home').finish();
  assert.equal(history.samples.length, 0);
  timing.startMeasurement('http.client', 'unrecognized-private-module').finish('ok', {
    'otto.duration_ms': 51, 'otto.route': 'private-route', 'otto.phase': 'private-phase',
  }, 'private-name');
  assert.deepEqual(Object.keys(history.samples[0]).sort(), ['at', 'component', 'kind', 'ms']);
  assert.equal(history.samples[0].component, 'other');
  assert.equal(history.samples[0].kind, 'Request');
  assert.doesNotMatch(JSON.stringify(history.samples), /private/);
  document.hidden = true;
  emit(400);
  document.hidden = false;
  history.stop();
  emit(404);
  assert.equal(history.samples.length, 1);
  history.clear();
  assert.equal(history.samples.length, 0);
  assert.equal(timing.isTelemetryEnabled(), true);
  timing.configureTelemetry(false);
});

test('200-event limit keeps the newest samples, with a single deadline even after pause', () => {
  const { history, timing, emit, max, ttl, expire } = fixture();
  timing.configureTelemetry(true, async () => {});
  history.start();
  const deadline = history.expires;
  assert.equal(ttl(), 15 * 60_000);
  assert.equal(max, 200);
  for (let n = 1; n <= 370; n++) emit(n);
  assert.equal(history.samples.length, max);
  assert.equal(history.samples[0].ms, 370);
  assert.equal(history.samples.at(-1).ms, 171);
  history.stop();
  history.start();
  assert.equal(history.expires, deadline);
  expire();
  emit(490);
  assert.equal(history.recording, false);
  assert.equal(history.samples.length, 0);
  timing.configureTelemetry(false);
});

test('clear on sign-out rejects a late resource read even if recording restarts', async () => {
  const { history, resources, sample, window } = fixture();
  history.start();
  const old = sample();
  window.dispatchEvent(new Event('otto:auth-changed'));
  assert.equal(history.recording, false);
  history.start();
  resources.resolve([{ ts: new Date().toISOString(), process_cpu_pct: 5, process_rss_mb: 128, extra: 'private' }]);
  await old;
  assert.equal(history.samples.length, 0);
  await sample();
  await sample();
  assert.equal(history.samples.length, 1);
  assert.deepEqual(Object.keys(history.samples[0]).sort(), ['at', 'component', 'cpu', 'kind', 'rss']);
  window.dispatchEvent(new Event('pagehide'));
  assert.equal(history.samples.length, 0);
});
