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
    './usageExport': loadSource(new URL('../src/lib/api/usageExport.ts', import.meta.url), {
      '../components/exporters': { exportCsv: (_: unknown, name: string) => extra.files?.push(name), downloadJson: (_: unknown, name: string) => extra.files?.push(name) },
    }),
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

test('an export is named after the window its rows are from', async () => {
  const files: string[] = [];
  const usage = store(async () => ({}), { files });
  usage.summary = summary(7, 'shown');
  usage.summaryAt = Date.parse('2026-12-12T13:00:00Z');
  usage.days = 180; // picked, not loaded yet
  // The writer loads on the first export: name and rows are the click's.
  const saves = [usage.exportProvidersCsv(), usage.exportSummaryJson()];
  usage.summary = summary(180, 'arrived meanwhile');
  await Promise.all(saves);
  assert.deepEqual(files, ['otto-usage-providers-7d-otto-2026-12-12.csv', 'otto-usage-summary-7d-otto-2026-12-12.json']);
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
    usage, onclose: () => closed++, retention: 30, retainTitles: false, interval: 60, chPath: '/bad',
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
    './now.svelte': { nowMinute: () => Date.now() },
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

test('a pending journal does not advance the confirmed time or replace the previous window', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1000 });
  let pending = false;
  const usage = store(async (path) => {
    if (path === '/usage/status') return { available: true };
    if (pending) throw new Error('Recent usage is still pending.');
    return summary(30, 'confirmed');
  });
  usage.admin = false;
  await usage.loadAll();
  t.mock.timers.tick(20_000);
  pending = true;
  await usage.loadAll();
  assert.equal(usage.summaryAt, 1000);
  assert.equal(usage.summary.tag, 'confirmed');
  assert.match(usage.summaryError, /pending/);
  pending = false;
  await usage.loadAll();
  assert.equal(usage.summaryAt, 21_000);
  assert.equal(usage.summaryError, null);
});

test('an unfocused minute advances the reset clock without a read or suppressing the focus refresh', async () => {
  let minute = Date.now();
  let tick!: (s: AbortSignal) => Promise<unknown>;
  let count = 0;
  const { limits } = loadSource(new URL('../src/lib/stores/usageLimits.svelte.ts', import.meta.url), {
    './now.svelte': { nowMinute: () => minute },
    '../api/client': { api: { get: async () => { count++; return { generated_at: new Date().toISOString(), accounts: [] }; } } },
    '../loadError': { loadErrorText: String },
    '../poll': { pollWhileVisible: (fn: typeof tick) => { tick = fn; return { stop() {}, now() {} }; } },
  }, { document: { hasFocus: () => false } });
  const off = limits.mount();
  await tick(new AbortController().signal);
  const successful = limits.lastReadAt;
  minute = successful + 60_000;
  await tick(new AbortController().signal);
  assert.equal(limits.now, minute);
  assert.equal(limits.lastReadAt, successful);
  assert.equal(count, 1);
  off();
});

test('a newer envelope cannot roll back a profile, restore a removed account or outlive sign-out', () => {
  const { limits } = loadSource(new URL('../src/lib/stores/usageLimits.svelte.ts', import.meta.url), {
    './now.svelte': { nowMinute: () => Date.now() },
    '../api/client': { api: {} }, '../loadError': { loadErrorText: String }, '../poll': {},
  });
  const time = (hour: number) => new Date(Date.UTC(2026, 11, 12, hour)).toISOString();
  const row = (key: string, hour: number) => ({ key, provider: 'codex', source: 'account', account_id: key, taken_at: time(hour), status: 'ok' });
  limits.set({ generated_at: time(14), accounts: [row('work', 14), row('home', 13)] });
  limits.set({ generated_at: time(15), accounts: [row('work', 12)] });
  assert.equal(limits.data.accounts.length, 1);
  assert.equal(limits.data.accounts[0].taken_at, time(14));
  assert.equal(limits.data.accounts[0].status, 'stale');
  limits.resetAuthContext();
  assert.equal(limits.data, null);
  limits.set({ generated_at: time(16), accounts: [row('work', 12)] });
  assert.equal(limits.data.accounts[0].taken_at, time(12));
});

test('provider projections stay Otto-only after scope changes and a budget save clears the stale status', async () => {
  const cap = { rows: [{ scope: 'provider', key: 'codex' }], config: { window_days: 30 } };
  const calls: string[] = [];
  const usage = store(async path => {
    calls.push(path);
    if (path === '/usage/status') return { available: true };
    if (path === '/usage/budgets') return cap;
    return { ...summary(30, 'confirmed'), daily_models: [{ provider: 'codex', cost_usd: path.includes('otto_only=true') ? 10 : 910 }] };
  }, { put: async () => cap });
  await usage.loadAll();
  assert.equal(usage.budgetHistory[0].cost_usd, 10);
  await usage.setOttoOnly(false);
  assert.equal(usage.summary.daily_models[0].cost_usd, 910);
  await usage.loadAll();
  await flush();
  assert.equal(usage.budgetHistory[0].cost_usd, 10);
  assert.equal(calls.filter(path => path.includes('otto_only=true')).length, 2);
  usage.budgetsError = 'unavailable';
  await usage.saveBudgets(cap.config);
  assert.equal(usage.budgetsError, null);
});

test('a recovering database keeps the last confirmed reading, but disabling it or changing accounts clears it', async () => {
  let status: { available: boolean; enabled: boolean; outage_since?: string } = { available: true, enabled: true };
  const usage = store(async path => path === '/usage/status' ? status : summary(path.includes('days=7&') ? 7 : 30, 'confirmed'));
  usage.admin = false;
  await usage.loadAll();
  const at = usage.summaryAt;
  status = { available: false, enabled: true, outage_since: new Date().toISOString() };
  await usage.loadAll();
  assert.equal(usage.summary.days, 30);
  assert.equal(usage.summaryAt, at);
  assert.match(usage.summaryError, /unavailable/);
  status = { available: true, enabled: true };
  await usage.setDays(7);
  assert.equal(usage.summaryError, null);
  assert.equal(usage.summary.days, 7);
  status = { available: false, enabled: false };
  await usage.loadAll();
  assert.equal(usage.summary, null);
  assert.equal(usage.summaryAt, null);
  status = { available: true, enabled: true };
  await usage.loadAll();
  usage.resetAuthContext();
  assert.equal(usage.summary, null);
  assert.equal(usage.summaryAt, null);
});

test('anonymous provider roots may change and must trust the daemon’s home-scoped snapshot', () => {
  const { limits } = loadSource(new URL('../src/lib/stores/usageLimits.svelte.ts', import.meta.url), {
    './now.svelte': { nowMinute: () => Date.now() },
    '../api/client': { api: {} }, '../loadError': { loadErrorText: String }, '../poll': {},
  });
  const home = { key: 'codex:default', provider: 'codex', source: 'default', account_id: null, status: 'ok' };
  limits.set({ generated_at: '2026-12-12T15:00:00Z', accounts: [{ ...home, taken_at: '2026-12-12T14:30:00Z' }] });
  limits.set({ generated_at: '2026-12-12T16:00:00Z', accounts: [{ ...home, taken_at: '2026-12-12T12:30:00Z' }] });
  assert.equal(limits.data.accounts[0].taken_at, '2026-12-12T12:30:00Z');
});

test('opting out cannot expose an old title through a stale summary or report if the replacement fails', async () => {
  const status = { available: true, retain_session_titles: false };
  const usage = store(async path => {
    if (path === '/usage/status') return status;
    throw new Error('offline');
  }, { put: async () => status });
  usage.status = { available: true };
  usage.summary = usage.report = { sessions: [{ title: 'Sensitive name', historical: true }] };
  assert.equal(await usage.saveConfig({ retain_session_titles: false }), true);
  assert.equal(usage.summary, null);
  assert.equal(usage.report, null);
});

test('a pending overview reply does not adopt a later Report scope', async () => {
  const req = deferred<any>();
  const usage = store(async path => path.includes('/report') ? { days: 90, otto_only: false } : req.promise);
  usage.status = { available: true };
  const pending = usage.setDays(90);
  const close = usage.watchReport();
  await usage.setOttoOnly(false);
  req.resolve(summary(90, 'otto'));
  await pending;
  close();
  assert.equal(usage.summaryOttoOnly, true);
  assert.match(usage.exportName('summary'), /-otto-/);
});

test('returning to a cached dashboard selection retires a pending different range', async () => {
  const req = deferred<any>();
  const usage = store(async path => path.includes('/status') ? { available: true }
    : path.includes('days=30') ? summary(30, 'cached') : req.promise);
  usage.admin = false;
  await usage.loadAll();
  const pending = usage.setDays(90);
  usage.days = 30;
  await usage.loadAll({ force: false });
  req.resolve(summary(90, 'old'));
  await pending;
  assert.equal(usage.summary.days, 30);
});

test('saving title retention while viewing Report reloads the open table even with auto refresh off', async () => {
  const status = { available: true, retain_session_titles: false };
  let reads = 0;
  const usage = store(async path => {
    if (path === '/usage/status') return status;
    if (path.startsWith('/usage/report')) return { days: 30, revision: ++reads };
    return summary(30, 'totals');
  }, { put: async () => status });
  usage.status = { available: true, retain_session_titles: true };
  usage.setAutoRefresh(false);
  const close = usage.watchReport();
  await flush();
  assert.equal(usage.report.revision, 1);
  await usage.saveConfig({ retain_session_titles: false });
  await flush();
  assert.equal(usage.report?.revision, 2);
  close();
});

test('fresh budget measurements do not reuse an expired provider history from a previous day', async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 1000 });
  let cost = 1;
  const usage = store(async path => {
    if (path === '/usage/status') return { available: true };
    if (path === '/usage/budgets') return { rows: [{ scope: 'provider', key: 'a' }], config: { window_days: 30 } };
    return { ...summary(30, 'confirmed'), daily_models: [{ provider: 'a', cost_usd: cost }] };
  });
  await usage.loadAll();
  assert.equal(usage.budgetHistory[0].cost_usd, 1);
  t.mock.timers.tick(86_400_000);
  cost = 9;
  await usage.loadBudgets();
  await flush();
  assert.equal(usage.budgetHistory[0].cost_usd, 9);
});

test('settings refresh cannot join report or status reads started before the title opt-out', async () => {
  const pending = new Map<string, ReturnType<typeof deferred<any>>>();
  const optedIn = { available: true, retain_session_titles: true };
  const optedOut = { available: true, retain_session_titles: false };
  let saved = false;
  const usage = store(async (path, _signal?: AbortSignal, options?: { noDedupe?: boolean }) => {
    if (!saved) {
      const request = deferred<any>();
      pending.set(path, request);
      return request.promise;
    }
    if (!options?.noDedupe && pending.has(path)) return pending.get(path)!.promise;
    return path === '/usage/status' ? optedOut : summary(30, 'updated');
  }, { put: async () => { saved = true; return optedOut; } });
  usage.status = optedIn;
  const close = usage.watchReport();
  const old = usage.loadStatus();
  const saving = usage.saveConfig({ retain_session_titles: false });
  await flush();
  for (const [path, req] of pending) req.resolve(path === '/usage/status' ? optedIn : summary(30, 'old title'));
  await Promise.all([old, saving]);
  close();
  assert.equal(usage.report?.tag, 'updated');
  assert.equal(usage.status.retain_session_titles, false);
});

test('returning to a previous range after opting out cannot rejoin a pre-save summary', async () => {
  const pending = deferred<any>();
  const status = { available: true, retain_session_titles: false };
  let saved = false;
  const usage = store(async (path, _signal?: AbortSignal, options?: { noDedupe?: boolean }) => {
    if (path === '/usage/status') return status;
    if (path.includes('days=7') && (!saved || !options?.noDedupe)) return pending.promise;
    return summary(path.includes('days=7') ? 7 : 30, 'updated');
  }, { put: async () => { saved = true; return status; } });
  usage.status = { available: true, retain_session_titles: true };
  const old = usage.setDays(7);
  await usage.setDays(30);
  await usage.saveConfig({ retain_session_titles: false });
  const back = usage.setDays(7);
  pending.resolve(summary(7, 'old title'));
  await Promise.all([old, back]);
  assert.equal(usage.summary.tag, 'updated');
});
