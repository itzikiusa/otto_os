// Usage settings saved in another window: telemetry (Diagnostics), budgets,
// storage and retention, and the plan-limit check. Untouched forms follow,
// unsaved edits stay with the newer version offered, nothing shows a loading
// state, and a change that arrives under a save here is read after it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));
const flush = async () => { for (let i = 0; i < 30; i++) await Promise.resolve(); };
const src = (p: string) => new URL(`../src/${p}`, import.meta.url);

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

// ---- The page's store --------------------------------------------------------

function usagePage() {
  const calls: string[] = [];
  const daemon: { status: Record<string, unknown>; cap: number; put: () => Promise<unknown> } = {
    status: { available: true, enabled: true, retention_days: 180, retain_session_titles: true }, cap: 10, put: async () => ({}),
  };
  const budgets = () => ({ config: { window_days: 30, workspaces: [], providers: [{ provider: 'codex', monthly_usd: daemon.cap }] }, rows: [] });
  const { usage } = loadSource(src('lib/api/usage.svelte.ts'), {
    './client': { api: {
      get: async (path: string) => {
        calls.push(path);
        if (path === '/usage/status') return { ...daemon.status };
        if (path === '/usage/budgets') return budgets();
        return { days: 30, providers: [], daily: [], sessions: [], models: [], by_kind: [] };
      },
      put: () => daemon.put(),
    } },
    '../poll': {}, '../toast.svelte': { toasts: { error() {}, success() {} } }, '../loadError': { loadErrorText: String },
    '../components/exporters': {}, '../lazyModule': { announceModule() {} },
  }, { Date });
  usage.readers = 1;
  return { usage, daemon, calls };
}

test('Usage: settings saved elsewhere show without a loading state or a new summary', async () => {
  const { usage, daemon, calls } = usagePage();
  await usage.loadAll();
  await flush();
  calls.length = 0;
  daemon.status.retention_days = 30;
  daemon.cap = 25;
  const pending = usage.follow();
  assert.equal(usage.loading, false);
  await pending;
  assert.deepEqual([usage.status.retention_days, usage.budgets.config.providers[0].monthly_usd], [30, 25]);
  assert.deepEqual(calls.filter((p) => p.startsWith('/usage/summary')), []);
});

test('Usage: the engine turned on elsewhere brings the numbers', async () => {
  const { usage, daemon } = usagePage();
  daemon.status.available = false;
  await usage.loadAll();
  assert.equal(usage.summary, null);
  daemon.status.available = true;
  await usage.follow();
  assert.equal(usage.summary?.days, 30);
});

test('Usage: a change that arrives under a save here is read after it, also when the save fails', async () => {
  const { usage, daemon, calls } = usagePage();
  await usage.loadAll();
  await flush();
  const refused = deferred<unknown>();
  daemon.put = () => refused.promise;
  const saving = usage.saveConfig({ retention_days: 7 });
  daemon.status.retention_days = 30;
  calls.length = 0;
  await usage.follow();
  assert.deepEqual(calls, []);
  refused.reject(new Error('refused'));
  assert.equal(await saving, false);
  await flush();
  assert.equal(usage.status.retention_days, 30);
});

// ---- The sheets --------------------------------------------------------------

function budgetSheet(cap: number) {
  const cfg = (n: number) => ({ window_days: 30, providers: [{ provider: 'codex', monthly_usd: n }] });
  const usage = { budgets: { config: cfg(cap) }, savingBudgets: false };
  const s: Record<string, any> = componentFunctions(src('modules/usage/BudgetsEditor.svelte'), ['followSaved', 'showSaved'], {
    usage, makeInitialConfig: () => plain(usage.budgets.config),
    budgetCfg: cfg(cap), base: JSON.stringify(cfg(cap)), before: null, newer: false, budgetsDirty: false, budgetValidated: false,
  });
  // The sheet's effect.
  const run = () => s.followSaved(JSON.stringify(usage.budgets.config), usage.savingBudgets, s.budgetsDirty);
  return { s, usage, run, cap: () => s.budgetCfg.providers[0].monthly_usd, saved: (n: number) => { usage.budgets = { config: cfg(n) }; run(); } };
}

test('Budgets: an untouched sheet follows; typed caps stay with the saved version offered', () => {
  const { s, run, cap, saved } = budgetSheet(10);
  saved(25);
  assert.deepEqual([cap(), s.newer], [25, false]);
  s.budgetCfg.providers[0].monthly_usd = 99;
  s.budgetsDirty = true;
  run();
  saved(40);
  assert.deepEqual([cap(), s.newer], [99, true]);
  s.showSaved();
  assert.deepEqual([cap(), s.newer, s.budgetsDirty], [40, false, false]);
});

test('Budgets: a save here is never "elsewhere"; a refused one keeps the notice', () => {
  const { s, usage, run, cap, saved } = budgetSheet(10);
  s.budgetCfg.providers[0].monthly_usd = 99;
  s.budgetsDirty = true;
  saved(40);
  usage.savingBudgets = true;
  run();
  usage.savingBudgets = false;
  run();
  assert.deepEqual([cap(), s.newer], [99, true]);
  usage.savingBudgets = true;
  run();
  usage.savingBudgets = false;
  saved(99);
  assert.deepEqual([cap(), s.newer], [99, false]);
});

test('Storage: an untouched sheet follows; typed values stay with the saved version offered', () => {
  const status = (days: number) => ({ retention_days: days, retain_session_titles: true, metrics_interval_secs: 60, binary: '/bin/ch' });
  const keyOf = (s: ReturnType<typeof status>) => JSON.stringify([s.retention_days, s.retain_session_titles, s.metrics_interval_secs, s.binary]);
  const s: Record<string, any> = componentFunctions(src('modules/usage/StorageSettings.svelte'), ['followSaved', 'showSaved'], {
    keyOf, base: keyOf(status(180)), retention: 180, retainTitles: true, interval: 60, chPath: '/bin/ch', newer: false,
  });
  s.followSaved(status(30));
  assert.deepEqual([s.retention, s.newer], [30, false]);
  s.interval = 15;
  s.followSaved(status(90));
  assert.deepEqual([s.retention, s.interval, s.newer], [30, 15, true]);
  s.showSaved(status(90));
  assert.deepEqual([s.retention, s.interval, s.newer], [90, 60, false]);
});

test('Unattended work: follows quietly, keeps a draft, and waits for a save here', async () => {
  let reserve = 20;
  let reads = 0;
  const answer = (n: number) => ({ config: { reserve_percent: n }, windows: [], checked_at: 'now' });
  const s: Record<string, any> = componentFunctions(src('modules/usage/UnattendedEditor.svelte'), ['follow', 'reset'], {
    path: '/usage/budgets/unattended', api: { get: async () => (reads++, answer(reserve)) }, initialBudget: () => ({}),
    report: answer(20), draft: { reserve_percent: 20 }, original: '', saveError: '',
    loadSeq: 0, loading: false, saving: false, confirming: false, destroyed: false, dirty: false, owed: false, newer: false,
  });
  reserve = 30;
  await s.follow();
  assert.deepEqual([s.draft.reserve_percent, s.newer, s.loading], [30, false, false]);
  s.draft = { reserve_percent: 55 };
  s.dirty = true;
  reserve = 40;
  await s.follow();
  assert.deepEqual([s.draft.reserve_percent, s.report.config.reserve_percent, s.newer], [55, 40, true]);
  s.saving = true;
  reads = 0;
  await s.follow();
  assert.deepEqual([reads, s.owed], [0, true]);
});

// ---- Plan limits -------------------------------------------------------------

test('Plan limits: a check switched elsewhere is read at once, also in an unfocused window', async () => {
  let run!: (signal: AbortSignal) => Promise<unknown>;
  let cue!: { kinds: string[]; ignoreOwn: boolean; refetch: () => void };
  let stopped = 0;
  const calls: string[] = [];
  const nows: unknown[] = [];
  const { limits } = loadSource(src('lib/stores/usageLimits.svelte.ts'), {
    './now.svelte': { nowMinute: () => Date.now() },
    '../api/client': { api: { get: async (path: string) => (calls.push(path), { generated_at: new Date().toISOString(), accounts: [] }) } },
    '../loadError': { loadErrorText: String },
    '../poll': { pollWhileVisible: (fn: typeof run) => { run = fn; return { stop() {}, now: (o: unknown) => nows.push(o) }; } },
    '../resourceSync': { syncResource: (o: typeof cue) => { cue = o; return { stop: () => { stopped++; }, resume() {} }; } },
  }, { document: { hasFocus: () => false } });
  const off = limits.mount();
  const tick = () => run(new AbortController().signal);
  await tick();
  await tick();
  assert.equal(calls.length, 1, 'an unfocused tick keeps the recent answer');
  assert.deepEqual([plain(cue.kinds), cue.ignoreOwn], [['usage_limits'], true]);
  cue.refetch();
  assert.deepEqual(plain(nows), [{ background: true }]);
  assert.equal(limits.loading, false);
  await tick();
  assert.deepEqual(calls, ['/usage/limits', '/usage/limits'], 'a passive read: no provider is asked again');
  off();
  assert.equal(stopped, 1);
});
