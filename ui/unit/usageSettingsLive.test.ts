// Usage settings saved in another window: telemetry (Diagnostics), budgets,
// storage and retention, and the plan-limit check. Untouched forms follow,
// unsaved edits stay with the newer version offered, nothing shows a loading
// state, and a change that arrives under a save here is read after it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));

// ---- Telemetry (Diagnostics) ----------------------------------------------

const telemetryConfig = (over: Record<string, unknown> = {}) => ({ enabled: false, traces_days: 3, slow_threshold_ms: 200, ...over });
function telemetry() {
  const daemon = { config: telemetryConfig(), put: async (_: string, body: unknown): Promise<unknown> => (daemon.config = body as typeof daemon.config) };
  const { ottoTelemetry: t } = loadSource(new URL('../src/modules/usage/ottoTelemetryStore.svelte.ts', import.meta.url), {
    '../../lib/announce.svelte': { announce() {} }, '../../lib/poll': {}, '../../lib/pageActive.svelte': {}, '../../lib/loadError': { loadErrorText: (e: Error) => e.message },
    '../../lib/plural': {}, '../../lib/telemetryBoot': { telemetrySettingsChanged() {} },
    '../../lib/api/client': { api: {
      get: async (path: string) => (path === '/telemetry/config' ? { ...daemon.config } : path === '/telemetry/status' ? { enabled: daemon.config.enabled, collector_ready: true } : path === '/telemetry/suggestions' ? [] : { hours: 24 }),
      put: (path: string, body: unknown) => daemon.put(path, body),
    } },
  });
  return { t, daemon };
}

test('Telemetry: collection turned on elsewhere shows, with no loading state', async () => {
  const { t, daemon } = telemetry();
  await t.load();
  daemon.config = telemetryConfig({ enabled: true, traces_days: 9 });
  const pending = t.follow();
  assert.equal(t.loading, false);
  await pending;
  assert.deepEqual([t.config.enabled, t.config.traces_days, t.status.enabled, t.newer], [true, 9, true, null]);
});

test('Telemetry: unsaved edits stay; the switch follows; the newer version is offered', async () => {
  const { t, daemon } = telemetry();
  await t.load();
  t.config = { ...t.config, slow_threshold_ms: 50 };
  daemon.config = telemetryConfig({ enabled: true });
  await t.follow();
  assert.deepEqual([t.config.enabled, t.config.slow_threshold_ms, t.newer, t.dirty], [true, 50, null, true]);
  daemon.config = telemetryConfig({ enabled: true, traces_days: 9 });
  await t.follow();
  assert.deepEqual([t.config.traces_days, t.config.slow_threshold_ms, t.newer.traces_days], [3, 50, 9]);
  t.discardChanges();
  assert.deepEqual([t.config.traces_days, t.config.slow_threshold_ms, t.newer, t.dirty], [9, 200, null, false]);
});

test('Telemetry: under a refused save it waits, then reads; a stale read cannot flip the switch back', async () => {
  const { t, daemon } = telemetry();
  await t.load();
  const refused = deferred<unknown>();
  daemon.put = () => refused.promise;
  const stale = t.load();
  const saving = t.toggleEnabled(true);
  await stale;
  assert.equal(t.config.enabled, true);
  daemon.config = telemetryConfig({ traces_days: 9 });
  await t.follow();
  assert.equal(t.config.traces_days, 3);
  refused.reject(new Error('refused'));
  await saving;
  for (let i = 0; i < 20; i++) await Promise.resolve();
  assert.deepEqual([t.config.enabled, t.config.traces_days, t.error], [false, 9, 'refused']);
});
void plain;
