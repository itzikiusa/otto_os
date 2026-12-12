// Usage store: a range cache a stale response cannot poison, a range switch
// that says it is loading, exports named after the data they hold, a page
// report that stays slim, and a settings save that reports failure.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource, deferred } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

type Get = (path: string) => Promise<unknown>;
function store(get: Get, extra: { put?: (p: string, b: unknown) => Promise<unknown>; files?: string[] } = {}) {
  return loadSource(new URL('../src/lib/api/usage.svelte.ts', import.meta.url), {
    './client': { api: { get, put: extra.put } }, '../poll': {}, '../toast.svelte': { toasts: { error() {}, success() {} } },
    '../loadError': { loadErrorText: String },
    '../components/exporters': { exportCsv: (_: unknown, name: string) => extra.files?.push(name), downloadJson: (_: unknown, name: string) => extra.files?.push(name) },
    '../lazyModule': { announceModule() {} },
  }, { Date }).usage;
}
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
const summary = (days: number, tag: string) => ({ days, tag, providers: [], daily: [], sessions: [], models: [], by_kind: [] });

test('a summary that answers after Refresh cannot land in the refreshed range cache', async () => {
  const pending: { path: string; d: ReturnType<typeof deferred<unknown>> }[] = [];
  const usage = store((path) => {
    if (path === '/usage/status') return Promise.resolve({ available: true });
    if (!path.startsWith('/usage/summary')) return Promise.resolve({});
    const d = deferred<unknown>();
    pending.push({ path, d });
    return d.promise;
  });
  usage.status = { available: true };
  const before = usage.setDays(90); // slow 90d in flight…
  const refresh = usage.loadAll(); // …then Refresh empties the cache and asks again
  await flush();
  assert.equal(pending.length, 2);
  pending[1].d.resolve(summary(90, 'refreshed'));
  await refresh;
  pending[0].d.resolve(summary(90, 'before refresh'));
  await before;
  const away = usage.setDays(7);
  await flush();
  pending[2].d.resolve(summary(7, 'seven'));
  await away;
  await usage.setDays(90); // from the cache
  assert.equal(usage.summary.tag, 'refreshed');
});

test('switching to an unseen range says it is loading until it answers', async () => {
  const d = deferred<unknown>();
  const usage = store(() => d.promise);
  usage.status = { available: true };
  const switching = usage.setDays(180);
  assert.equal(usage.loading, true);
  d.resolve(summary(180, 'x'));
  await switching;
  assert.equal(usage.loading, false);
});

test('an export is named after the window its rows are from', () => {
  const files: string[] = [];
  const usage = store(async () => ({}), { files });
  usage.summary = summary(7, 'shown');
  usage.days = 180; // picked, not loaded yet
  usage.exportProvidersCsv();
  usage.exportSummaryJson();
  assert.deepEqual(files, ['otto-usage-providers-7d.csv', 'otto-usage-summary-7d.json']);
});

test('after an export, the page report reloads slim (no day×model table, 1000 sessions)', async () => {
  const paths: string[] = [];
  const usage = store(async (p) => { paths.push(p); return { days: 30, otto_only: true }; });
  usage.reportFull = true; // an earlier Download HTML / Show more
  await usage.loadReport();
  assert.doesNotMatch(paths[0], /include=daily_models/);
  assert.equal(usage.reportFull, false);
});

test('saveConfig resolves false when the daemon refuses, and the sheet stays open', async () => {
  const usage = store(async () => ({}), { put: async () => { throw new Error('400 bad path'); } });
  assert.equal(await usage.saveConfig({ enabled: true, retention_days: 30, metrics_interval_secs: 60, clickhouse_path: '' }), false);
  let closed = 0;
  const sheet = componentFunctions(new URL('../src/modules/usage/StorageSettings.svelte', import.meta.url), ['save'], {
    usage, onclose: () => closed++, retention: 30, interval: 60, chPath: '/bad',
  });
  await sheet.save();
  assert.equal(closed, 0);
});

test('Show more that fails to load the full report shows no more rows', async () => {
  const view = componentFunctions(new URL('../src/modules/usage/UsageReportView.svelte', import.meta.url), ['showMore'], {
    usage: { reportFull: false, fullReport: async () => null }, SESSION_PAGE: 100, sessionLimit: 100, limit: 100,
  });
  await view.showMore();
  assert.equal(view.sessionLimit, 100);
});

test('range choice during initial status load owns the summary and never reads a root budget for an ordinary user', async () => {
  const status = deferred<unknown>();
  const paths: string[] = [];
  const usage = store(async (path) => {
    paths.push(path);
    if (path === '/usage/status') return status.promise;
    return summary(Number(new URL(path, 'https://example.test').searchParams.get('days')), 'totals');
  });
  usage.admin = false;
  const open = usage.loadAll();
  await usage.setDays(7);
  status.resolve({ available: true });
  await open;
  assert.equal(usage.summary.days, 7);
  assert.equal(paths.includes('/usage/budgets'), false);
});

test('late arrival cannot roll back a newer result in the same range cache', async () => {
  const first = deferred<unknown>();
  let calls = 0;
  const usage = store(async () => ++calls === 1 ? first.promise : summary(30, 'latest'));
  usage.status = { available: true };
  const before = usage.setDays(30);
  await usage.setDays(30);
  first.resolve(summary(30, 'superseded'));
  await before;
  await usage.setDays(30);
  assert.equal(usage.summary.tag, 'latest');
  assert.equal(calls, 2);
});

test('an aborted limits read never replaces a newer answer or makes an old answer fresh', async () => {
  const first = deferred<unknown>();
  let tick!: (s: AbortSignal) => Promise<unknown>;
  const { limits } = loadSource(new URL('../src/lib/stores/usageLimits.svelte.ts', import.meta.url), {
    '../api/client': { api: { get: () => first.promise } },
    '../loadError': { loadErrorText: String },
    '../poll': { pollWhileVisible: (fn: typeof tick) => { tick = fn; return { stop() {}, now() {} }; } },
  });
  const off = limits.mount();
  const ctl = new AbortController();
  const pending = tick(ctl.signal);
  ctl.abort();
  off();
  limits.set({ generated_at: '2026-12-12T15:00:00Z', accounts: [] });
  first.resolve({ generated_at: '2026-12-12T14:00:00Z', accounts: [] });
  await pending;
  assert.equal(limits.data.generated_at, '2026-12-12T15:00:00Z');
  limits.set({ generated_at: '2026-12-12T13:00:00Z', accounts: [] });
  assert.equal(limits.data.generated_at, '2026-12-12T15:00:00Z', 'older Claude check response');
});

test('account changes clear all cached ranges and discard in-flight user data', async () => {
  const older = deferred<unknown>();
  let previous = true;
  const usage = store(async (path) => {
    if (previous && (path.includes('days=7&') || path.startsWith('/usage/report') || path.startsWith('/usage/budgets'))) return older.promise;
    return summary(30, previous ? 'admin' : 'personal');
  });
  usage.status = { available: true };
  await usage.setDays(30);
  const pending = Promise.all([usage.setDays(7), usage.loadReport(), usage.loadBudgets()]);
  usage.resetAuthContext();
  previous = false;
  older.resolve(summary(7, 'admin'));
  await pending;
  assert.equal(usage.summary, null);
  assert.equal(usage.report, null);
  assert.equal(usage.budgets, null);
  usage.status = { available: true };
  await usage.setDays(30);
  assert.equal(usage.summary.tag, 'personal');
});

test('a cached range older than the refresh interval fetches again, even with automatic refresh disabled', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1000 });
  let reads = 0;
  const usage = store(async () => summary(30, String(++reads)));
  usage.status = { available: true };
  usage.setAutoRefresh(false);
  await usage.setDays(30);
  t.mock.timers.tick(60_001);
  await usage.setDays(30);
  assert.equal(usage.summary.tag, '2');
});
