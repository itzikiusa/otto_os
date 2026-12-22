// Insights keeps itself current: a report or a run made elsewhere shows on the
// open page without taking over what is being read, and Settings follows a
// schedule changed elsewhere without touching an edit in progress.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { importRunes, svelteClient } from './runesHarness.ts';
import { deferred, loadSource } from './sourceHarness.ts';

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

test('a failed refresh keeps the reports and the schedule, and says so above them', async () => {
  let down = false;
  const answer = <T>(v: T) => async () => { if (down) throw new Error('offline'); return v; };
  const { store } = fixture({ listReports: answer([day('2026-11-23')]), getConfig: answer({ daily: true }), activeRuns: answer([]) });
  await store.load();
  down = true;
  assert.equal(await store.follow(null), false);
  assert.equal(store.reports.length, 1);
  assert.equal(store.schedule.daily, true);
  assert.equal(store.loading, false);
  assert.match(store.loadError, /offline/);
  down = false;
  assert.equal(await store.follow(null), true);
  assert.equal(store.loadError, null, 'gone with the next good read');
});

test('a failed refresh says so to the poll, which then backs off', async () => {
  let down = '';
  const answer = <T>(name: string, v: T) => async () => { if (down === name) throw new Error('offline'); return v; };
  const { store } = fixture({ listReports: answer('reports', [day('2026-11-23')]), getConfig: answer('config', { daily: true }) });
  await store.load();
  assert.equal(await store.follow(null), true);
  for (down of ['reports', 'config']) assert.equal(await store.follow(null), false, down);
  down = '';
  assert.equal(await store.follow(null), true);
  let run: (() => unknown) | undefined;
  const { useInsightsLive } = loadSource(new URL('../src/modules/insights/insightsLive.svelte.ts', import.meta.url), {
    '../../lib/pagePoll.svelte': { usePageLiveQuery: (o: { run: () => unknown }) => { run = o.run; } },
    '../../lib/resourceSync': { cueMatches: () => true },
  });
  useInsightsLive(async () => false);
  assert.equal(await run!(), false, 'handed on to the poll');
});

test('a published report, and a reconnect, read the open page once', async (t) => {
  const lib = (f: string) => new URL(`../src/lib/${f}`, import.meta.url);
  const lane = { inLane: (_: string, fn: () => unknown) => fn(), tagSignal() {} };
  const live = loadSource(lib('live.ts'), { './poll': loadSource(lib('poll.ts'), { './api/lane': lane }) });
  const source = new live.LiveRegistry();
  source.setConnected(true);
  const fast = { immediate: false, debounceMs: 5, resyncSpreadMs: 0 };
  let query: { stop(): void } | undefined;
  t.after(() => query?.stop());
  const { cueMatches } = loadSource(lib('resourceSync.ts'), { './live': live, './api/lane': lane, './api/origin': { CLIENT_ORIGIN: 'me' } });
  const { useInsightsLive } = loadSource(new URL('../src/modules/insights/insightsLive.svelte.ts', import.meta.url), {
    '../../lib/pagePoll.svelte': { usePageLiveQuery: (o: object) => (query = live.liveQuery({ ...o, ...fast }, source)) },
    '../../lib/resourceSync': { cueMatches },
  });
  let reads = 0;
  useInsightsLive(async () => { reads++; return true; });
  const settle = () => new Promise((r) => setTimeout(r, 30));
  source.dispatch({ type: 'insight_ready', period: 'daily' });
  source.dispatch({ type: 'resource_changed', kind: 'insight_report', op: 'created' });
  await settle();
  assert.equal(reads, 1);
  source.resync();
  await settle();
  assert.equal(reads, 2);
  source.dispatch({ type: 'resource_changed', kind: 'insights_config', op: 'updated' });
  await settle();
  assert.equal(reads, 3, 'the schedule was saved elsewhere');
  source.dispatch({ type: 'resource_changed', kind: 'vault_doc', op: 'updated' });
  await settle();
  assert.equal(reads, 3);
});

test('a failed quiet refresh does not lock "Run now"; a list that never loaded does', async () => {
  let down = true;
  const runs: string[] = [];
  const { store } = fixture({
    listReports: async () => { if (down) throw new Error('offline'); return [day('2026-11-23')]; },
    run: async () => { runs.push('run'); return { started: true, run_id: 'x' }; },
  });
  await store.load();
  assert.equal(store.runLocked, true, 'nothing is known yet: Retry comes first');
  await store.runNow(true);
  assert.equal(runs.length, 0);
  down = false;
  await store.load();
  assert.equal(store.runLocked, false);
  down = true;
  await store.follow(null);
  assert.match(store.loadError, /offline/);
  assert.equal(store.runLocked, false);
  await store.runNow(true);
  assert.equal(runs.length, 1);
  assert.equal(store.runLocked, true, 'a run is on its way');
});

test('a refresh keeps an unchanged report the same object, and replaces a rewritten one', async () => {
  let reports = [day('2026-11-24'), day('2026-11-23')];
  const { store } = fixture({ listReports: async () => reports.map((r) => ({ ...r })) });
  await store.load();
  const [newer, older] = store.reports;
  reports = [{ ...reports[0], created_at: '2026-11-25T09:00:00Z' }, reports[1]];
  await store.follow(null);
  assert.equal(store.reports[1], older);
  assert.notEqual(store.reports[0], newer);
  assert.equal(store.reports[0].created_at, '2026-11-25T09:00:00Z');
});

test('a ledger row opened in a report stays open when the report is read again', async () => {
  type Rows = { has(i: number): boolean; toggle(i: number): void };
  const { useLedgerRows } = await importRunes<{ useLedgerRows: (r: () => object) => Rows }>(new URL('../src/modules/insights/ledgerRows.svelte.ts', import.meta.url));
  const $ = await svelteClient();
  const report = $.state(day('2026-11-23'));
  let rows!: Rows;
  const stop = $.effectRoot(() => { rows = useLedgerRows(() => $.get(report)); });
  $.flushSync();
  rows.toggle(2);
  $.flushSync();
  $.set(report, { ...day('2026-11-23'), created_at: '2026-11-25T09:00:00Z' });
  $.flushSync();
  assert.equal(rows.has(2), true);
  $.set(report, day('2026-11-24'));
  $.flushSync();
  assert.equal(rows.has(2), false, 'another report starts closed');
  stop();
});

const archive = (n: number, skip = 0) => Array.from({ length: n }, (_, i) => day(new Date(Date.UTC(2026, 10, 23) - (i + skip) * 86_400_000).toISOString().slice(0, 10)));

test('a refresh during "Load older" lets the older page land', async () => {
  for (const cueFirst of [false, true]) {
    const older = deferred<object[]>();
    const head = deferred<object[]>();
    let first = true;
    const { store } = fixture({ listReports: (offset?: number) => {
      if (offset) return older.promise;
      if (first) { first = false; return Promise.resolve(archive(200)); }
      return head.promise;
    } });
    await store.load();
    let paging: Promise<void>;
    let refresh: Promise<boolean>;
    if (cueFirst) { refresh = store.follow(null); paging = store.loadOlderReports(200, 200); }
    else { paging = store.loadOlderReports(200, 200); refresh = store.follow(null); }
    head.resolve([day('2026-11-24'), ...archive(199)]);
    await new Promise((r) => setImmediate(r));
    assert.equal(store.loadingMore, true, 'still loading older reports');
    // The archive had already grown by one when this page was cut.
    older.resolve(archive(50, 199));
    await Promise.all([paging, refresh]);
    assert.equal(store.loadingMore, false);
    assert.equal(store.reports.length, 250, 'both the new report and the older page');
    assert.equal(store.archiveOffset, 250, 'the next page starts right after');
  }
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
    agentChanged: false, recheck: false, destroyed: false, load() {},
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
  for (const busy of [{ saving: true }, { queuedAgent: { model: 'x' } }, { modelSaveTimer: 1 }]) {
    const s = settings({ modelDraft: 'typing', ...busy }, { daily: true, provider: 'codex', model: 'gpt' });
    await s.followSaved();
    assert.equal(s.modelDraft, 'typing');
    assert.equal(s.cfg.daily, false);
    assert.equal(s.recheck, true);
  }
});

test('Settings shows a change made elsewhere under a report agent that waits for Retry', async () => {
  const failedAgent = { provider: 'claude', model: 'mine' };
  const s = settings({ modelDraft: 'mine', failedAgent }, { daily: true, provider: 'claude', model: '' });
  await s.followSaved();
  assert.equal(s.cfg.daily, true, 'the schedule is the saved one: Retry sends it back unchanged');
  assert.equal(s.failedAgent, failedAgent);
  assert.equal(s.modelDraft, 'mine');
  assert.equal(s.recheck, false);
  assert.equal(s.agentChanged, false);

  const other = settings({ modelDraft: 'mine', failedAgent }, { daily: true, provider: 'codex', model: 'gpt' });
  await other.followSaved();
  assert.equal(other.modelDraft, 'mine');
  assert.equal(other.agentChanged, true, 'Retry would replace an agent saved elsewhere: say so');
});

test('Retry sends the unsaved report agent on top of the schedule saved elsewhere', async () => {
  const sent: object[] = [];
  const s = componentFunctions(new URL('../src/modules/settings/InsightsSettings.svelte', import.meta.url), ['followSaved', 'retryAgent', 'saveAgent', 'drainQueuedAgent'], {
    cfg: { daily: false, provider: 'claude', model: '' }, modelDraft: 'mine', saving: false, queuedAgent: null, failedAgent: { provider: 'claude', model: 'mine' },
    modelSaveTimer: null, agentChanged: false, agentSaveError: 'offline', recheck: false, destroyed: false, load() {}, flashSaved() {}, toastError: assert.fail,
    insightsApi: { getConfig: async () => ({ daily: true, provider: 'codex', model: 'gpt' }), putConfig: async (c: object) => { sent.push(c); return c; } },
  });
  await s.followSaved();
  await s.retryAgent();
  assert.deepEqual({ ...sent[0] }, { daily: true, provider: 'claude', model: 'mine' });
  assert.equal(s.agentChanged, false);
  assert.equal(s.agentSaveError, '');
});

test('Settings keeps what it shows when the read fails', async () => {
  const s = settings({}, new Error('offline'));
  await s.followSaved();
  assert.equal(s.cfg.provider, 'claude');
});
