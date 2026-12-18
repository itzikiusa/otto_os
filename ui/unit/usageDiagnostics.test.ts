import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';

function metricsStore(get: (path: string) => Promise<unknown>) {
  return loadSource(new URL('../src/lib/api/usage.svelte.ts', import.meta.url), {
    './client': { api: { get, bg: { get } } },
    '../poll': {}, '../toast.svelte': { toasts: {} },
    '../loadError': { loadErrorText: String }, '../components/exporters': {},
    '../lazyModule': { announceModule() {} },
  }).usage;
}

test('failed system refresh labels the last sample stale until a successful retry', async () => {
  let fail = true;
  const usage = metricsStore(async () => {
    if (fail) throw new Error('sample unavailable');
    return [{ process_cpu_pct: 0 }];
  });
  usage.metrics = [{ process_cpu_pct: 2 }];
  await usage.loadMetrics();
  assert.match(usage.metricsError, /sample unavailable/);
  assert.equal(usage.metrics[0].process_cpu_pct, 2);
  fail = false;
  await usage.loadMetrics();
  assert.equal(usage.metricsError, null);
  assert.equal(usage.metrics[0].process_cpu_pct, 0);
});

test('a background metrics read does not leak a previous identity’s data or error after reset', async () => {
  const first = deferred<unknown>();
  const second = deferred<unknown>();
  let calls = 0;
  const usage = metricsStore(() => (++calls === 1 ? first : second).promise);
  usage.status = { available: true };
  const stop = usage.watchMetrics();
  usage.applyMetricsTick();
  assert.equal(calls, 1);
  usage.resetAuthContext();
  usage.admin = true;
  const next = usage.loadMetrics();
  assert.equal(calls, 2);
  first.resolve([{ process_cpu_pct: 99 }]);
  await first.promise;
  assert.equal(usage.metrics.length, 0);
  second.reject(new Error('fresh read failed'));
  await next;
  assert.match(usage.metricsError, /fresh read failed/);
  stop();
});

test('a late window cannot relabel measurements and unsaved retention edits leave the applied scope intact', async () => {
  const older = deferred<unknown>();
  const started = deferred<void>();
  const { ottoTelemetry: t } = loadSource(new URL('../src/modules/usage/ottoTelemetryStore.svelte.ts', import.meta.url), {
    '../../lib/announce.svelte': { announce() {} }, '../../lib/poll': {},
    '../../lib/pageActive.svelte': { syncPollerWithPageActive: () => () => {} },
    '../../lib/loadError': { loadErrorText: String }, '../../lib/plural': {},
    '../../lib/telemetryBoot': {},
    '../../lib/api/client': { api: { async get(path: string) {
      if (path === '/telemetry/config') return { traces_days: 2, slow_threshold_ms: 200 };
      if (path === '/telemetry/status') return { enabled: true, collector_ready: true };
      if (path === '/telemetry/suggestions') return [];
      if (path === '/telemetry/overview?hours=1') {
        started.resolve();
        return older.promise;
      }
      if (path === '/telemetry/overview?hours=168') return { hours: 72, operations: [] };
      throw new Error(path);
    } } },
  });
  t.hours = 1;
  const first = t.load();
  await started.promise;
  t.hours = 168;
  await t.load();
  older.resolve({ hours: 1, operations: [] });
  await first;
  assert.equal(t.overview.hours, 72);
  assert.equal(t.operationHours, 48);
  t.config.traces_days = 1;
  t.config.slow_threshold_ms = 10;
  await t.load(true); // Retry from a failed refresh while editing settings
  assert.equal(t.config.traces_days, 1);
  assert.equal(t.config.slow_threshold_ms, 10);
  assert.equal(t.dirty, true);
  assert.equal(t.overview.hours, 72);
  assert.equal(t.operationHours, 48);
  assert.equal(t.slowThresholdMs, 200);
});

test('operation filtering precedes pagination and uses p95, including the threshold', () => {
  const { operationTable } = loadSource(new URL('../src/modules/usage/telemetryOperations.ts', import.meta.url), {});
  const rows = Array.from({ length: 60 }, (_, n) => ({ component: 'git', name: String(n), p95_ms: 60, max_ms: 600 }));
  rows.push({ component: 'threads', name: 'send', p95_ms: 100, max_ms: 200 });
  rows.push({ component: 'threads', name: 'open', p95_ms: 99, max_ms: 500 });
  const selected = operationTable(rows, 'threads', 100, 1);
  assert.equal(selected.pages, 1);
  assert.equal(selected.page, 0);
  assert.deepEqual([...selected.modules], ['git', 'threads']);
  assert.deepEqual(selected.rows.map((r: { name: string }) => r.name), ['send']);
  const all = operationTable(rows, '', null, 1);
  assert.equal(all.pages, 2);
  assert.equal(all.rows.length, 12);
  const absent = operationTable(rows, 'ide', null, 0);
  assert.equal(absent.rows.length, 0);
  assert.ok(absent.modules.includes('ide'));
});
