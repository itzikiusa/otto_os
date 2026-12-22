// Insights keeps itself current: a report or a run made elsewhere shows on the
// open page without taking over what is being read, and Settings follows a
// schedule changed elsewhere without touching an edit in progress.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

const day = (d: string) => ({ kind: 'daily', period_start: d, period_end: d, html_path: `/r/${d}.html`, summary: '', created_at: `${d}T01:00:00Z` });
const KEY = 'daily:20261123_20261123';

function fixture(api: Record<string, any>) {
  let tick: (() => Promise<void>) | null = null;
  const said: string[] = [];
  const { insightsStore: store } = loadSource(new URL('../src/modules/insights/insightsStore.svelte.ts', import.meta.url), {
    '../../lib/api/insights': { insightsApi: { readText: async () => '{}', getConfig: async () => ({ daily: true }), activeRuns: async () => [], ...api } },
    '../../lib/confirm.svelte': { confirmer: { ask: async () => true } },
    '../../lib/toast.svelte': { toasts: { info: (t: string) => said.push(t), success: (t: string) => said.push(t) } },
    '../../lib/toastError': { toastError: assert.fail },
    './capabilities': { capabilitiesApi: { list: async () => [] } },
  }, { setTimeout: (fn: () => Promise<void>) => { tick = fn; return 1; }, clearTimeout() {} }, { relative: true });
  return { store, said, tick: () => tick!() };
}

test('a report published elsewhere joins the list without a loading state or a new selection', async () => {
  let reports = [day('2026-11-23')];
  const { store } = fixture({ listReports: async () => reports });
  await store.load();
  store.selectedKey = KEY;
  reports = [day('2026-11-24'), day('2026-11-23')];
  const pending = store.follow(null);
  assert.equal(store.loading, false);
  await pending;
  assert.equal(store.reports.length, 2);
  assert.equal(store.selectedKey, KEY);
});

test('a failed refresh keeps the reports and the schedule', async () => {
  let down = false;
  const answer = <T>(v: T) => async () => { if (down) throw new Error('offline'); return v; };
  const { store } = fixture({ listReports: answer([day('2026-11-23')]), getConfig: answer({ daily: true }), activeRuns: answer([]) });
  await store.load();
  down = true;
  await store.follow(null);
  assert.equal(store.reports.length, 1);
  assert.equal(store.loadError, null);
  assert.equal(store.schedule.daily, true);
});

test('a schedule changed elsewhere shows on the page', async () => {
  let daily = false;
  const { store } = fixture({ listReports: async () => [day('2026-11-23')], getConfig: async () => ({ daily }) });
  await store.load();
  daily = true;
  await store.follow(null);
  assert.equal(store.schedule.daily, true);
});

test('a run started elsewhere shows as running, and its report never takes over the reading pane', async () => {
  let runs: object[] = [];
  let reports = [day('2026-11-23')];
  const { store, said, tick } = fixture({
    listReports: async () => reports,
    activeRuns: async () => runs,
    reportStatus: async () => ({ complete: true, completed_run_id: 'r1', html_revision: 'v1', report: day('2026-11-24') }),
  });
  await store.load();
  store.selectedKey = KEY;
  store.filter = 'daily';
  runs = [{ run_id: 'r1', report_key: 'daily:20261124_20261124', started_at: '2026-11-25T00:00:00Z' }];
  await store.follow(null);
  assert.equal(store.pollRunId, 'r1');
  reports = [day('2026-11-24'), day('2026-11-23')];
  await tick();
  assert.equal(store.pollRunId, null);
  assert.equal(store.reports.length, 2);
  assert.equal(store.selectedKey, KEY);
  assert.equal(store.filter, 'daily');
  assert.deepEqual(said, []);
});

test('a run stopped elsewhere just ends here', async () => {
  let runs: object[] = [{ run_id: 'r1', report_key: 'daily:20261124_20261124', started_at: '2026-11-25T00:00:00Z' }];
  const { store, tick } = fixture({ listReports: async () => [day('2026-11-23')], activeRuns: async () => runs, reportStatus: async () => ({ complete: false }) });
  await store.load();
  await store.follow(null);
  runs = [];
  await tick();
  await tick();
  assert.equal(store.pollRunId, null);
  assert.equal(store.runFailKind, null, 'no failure banner for a run nobody started here');
});

test('an older report opened from a link stays open while the list refreshes', async () => {
  const page = Array.from({ length: 200 }, (_, i) => day(new Date(Date.UTC(2026, 10, 23) - i * 86_400_000).toISOString().slice(0, 10)));
  const old = day('2020-01-01');
  const seen: number[] = [];
  const { store } = fixture({ listReports: async () => page, reportStatus: async () => { seen.push(store.reports.length); return { report: old }; } });
  const key = 'daily:20200101_20200101';
  await store.load(key);
  store.selectedKey = key;
  await store.follow(key);
  assert.equal(store.reports.at(-1).period_start, '2020-01-01');
  assert.deepEqual(seen, [200], 'never dropped and fetched again');
});

function settings(state: Record<string, unknown>, next: object | Error) {
  return componentFunctions(new URL('../src/modules/settings/InsightsSettings.svelte', import.meta.url), ['followSaved'], {
    cfg: { daily: false, provider: 'claude', model: '' }, modelDraft: '', saving: false, queuedAgent: null, failedAgent: null, modelSaveTimer: null,
    recheck: false, destroyed: false, load() {},
    insightsApi: { getConfig: async () => { if (next instanceof Error) throw next; return next; } }, ...state,
  });
}

test('Settings shows a schedule and report agent changed elsewhere', async () => {
  const s = settings({}, { daily: true, provider: 'codex', model: 'gpt' });
  await s.followSaved();
  assert.equal(s.cfg.daily, true);
  assert.equal(s.cfg.provider, 'codex');
  assert.equal(s.modelDraft, 'gpt');
});

test('Settings leaves an edit in progress alone and reads afterwards', async () => {
  for (const busy of [{ saving: true }, { queuedAgent: { model: 'x' } }, { failedAgent: { model: 'x' } }, { modelSaveTimer: 1 }]) {
    const s = settings({ modelDraft: 'typing', ...busy }, { daily: true, provider: 'codex', model: 'gpt' });
    await s.followSaved();
    assert.equal(s.modelDraft, 'typing');
    assert.equal(s.cfg.daily, false);
    assert.equal(s.recheck, true);
  }
});

test('Settings keeps what it shows when the read fails', async () => {
  const s = settings({}, new Error('offline'));
  await s.followSaved();
  assert.equal(s.cfg.provider, 'claude');
});
