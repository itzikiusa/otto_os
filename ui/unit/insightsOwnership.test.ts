import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

const report = { kind: 'daily', period_start: '2026-11-23', period_end: '2026-11-23',
  html_path: '/r/report-daily-20261123_20261123.html', summary: '', created_at: '2026-11-24T00:00:00Z' };

function fixture(api: Record<string, any>) {
  let tick!: () => Promise<void>;
  const { insightsStore: store, capabilitiesStore: health } = loadSource(new URL('../src/modules/insights/insightsStore.svelte.ts', import.meta.url), {
    '../../lib/api/insights': { insightsApi: { readText: async () => '{}', getConfig: async () => null, ...api } },
    '../../lib/confirm.svelte': { confirmer: { ask: async () => true } },
    '../../lib/toast.svelte': { toasts: { info() {}, success() {} } },
    '../../lib/toastError': { toastError: assert.fail },
    './capabilities': { capabilitiesApi: { list: api.listCapabilities } },
  }, { setTimeout: (fn: typeof tick) => { tick = fn; return 1; }, clearTimeout() {} }, { relative: true });
  return { store, health, tick: () => tick() };
}

test('archive follows the end of the visible range to page three', async () => {
  const all = archive();
  const { store } = fixture({ listReports: async (offset = 0) => all.slice(offset, offset + 200) });
  await store.load();
  const page = componentFunctions(new URL('../src/modules/insights/InsightsPage.svelte', import.meta.url), ['loadOlderReports'], { s: store });
  for (const end of [200, 400]) {
    Object.assign(page, { windowEnd: end, filtered: store.reports, shownRows: store.reports.slice(end - 200, end) });
    await page.loadOlderReports();
  }
  assert.equal(store.reports.length, 401);
  assert.equal(store.hasMoreReports, false);
  assert.equal(store.reports[400].period_start, all[400].period_start);
});

test('new summary revision supersedes an unfinished read for the same period', async () => {
  const slow = deferred<string>();
  let calls = 0;
  const { store } = fixture({ readText: () => ++calls === 1 ? slow.promise : Promise.resolve('new') });
  store.loadSummaries([report]);
  store.loadSummaries([{ ...report, created_at: '2026-11-24T02:00:00Z' }]);
  slow.resolve('old');
  await slow.promise;
  assert.deepEqual([...store.fullMdMap.values()], ['new']);
});

test('a failed background refresh keeps the reports and says so', async () => {
  let down = false;
  const { store } = fixture({ listReports: async () => { if (down) throw new Error('offline'); return [report]; } });
  await store.load();
  assert.equal(store.loadError, null);
  down = true;
  await store.load();
  assert.equal(store.reports.length, 1);
  assert.match(store.loadError, /offline/);
  down = false;
  await store.load();
  assert.equal(store.loadError, null);
});

test('an older list response cannot replace the latest reports or schedule', async () => {
  const list = deferred<any[]>(), config = deferred<any>();
  let lists = 0, configs = 0;
  const { store } = fixture({
    listReports: () => ++lists === 1 ? list.promise : Promise.resolve([report]),
    getConfig: () => ++configs === 1 ? config.promise : Promise.resolve({ daily: true }),
  });
  const old = store.load();
  await store.load();
  list.resolve([]);
  config.resolve({ daily: false });
  await old;
  assert.equal(store.reports.length, 1);
  assert.equal(store.schedule.daily, true);
  assert.equal(store.loading, false);
});

const run = { run_id: 'r1', report_key: 'daily:20261123_20261123' };

test('status errors cannot turn a published report into a failed run when the agent exits', async () => {
  let checks = 0;
  const { store, tick } = fixture({
    run: async () => ({ ...run, started: true }), activeRuns: async () => [],
    reportStatus: async () => {
      if (++checks <= 2) throw new Error('offline');
      return { complete: true, completed_run_id: 'r1', html_revision: 'v1', report };
    },
    listReports: async () => [report],
  });
  store.loading = false;
  await store.runNow(true);
  await tick();
  await tick();
  assert.equal(store.pollRunId, 'r1');
  assert.match(store.pollError, /offline/);
  await tick();
  assert.equal(store.pollRunId, null);
  assert.equal(store.selectedKey, run.report_key);
  assert.equal(store.runFailKind, null);
});

test('a cancelled run cannot stop the next poll when its cancellation completes late', async () => {
  const pending = deferred<void>();
  const { store } = fixture({ cancelRun: () => pending.promise, run: async () => ({ ...run, started: true }) });
  store.loading = false;
  store.pollRunId = 'old';
  const stopped = store.stopRun();
  await Promise.resolve();
  store.pollRunId = null;
  await store.runNow(true);
  pending.resolve();
  await stopped;
  assert.equal(store.pollRunId, 'r1');
});

function archive() {
  return Array.from({ length: 401 }, (_, i) => {
    const date = new Date(Date.UTC(2026, 11, 1 - i)).toISOString().slice(0, 10);
    return { ...report, period_start: date, period_end: date };
  });
}

test('a completed archive refresh supersedes an older page that was requested before that refresh', async () => {
  const all = archive();
  const slow = deferred<any[]>();
  const { store } = fixture({ listReports: (offset = 0) => offset ? slow.promise : Promise.resolve(all.slice(0, 200)) });
  await store.load();
  const page = store.loadOlderReports(200, 200);
  await store.load(null, true);
  slow.resolve(all.slice(200, 400));
  await page;
  assert.equal(store.listShown, 200);
  assert.equal(store.archiveOffset, 200);
  assert.equal(store.loadingMore, false);
  assert.equal(store.hasMoreReports, true);
});

test('a background refresh of a shortened archive removes missing reports and resets pagination', async () => {
  const all = archive();
  const { store } = fixture({ listReports: async (offset = 0) => all.slice(offset, offset + 200) });
  await store.load();
  await store.loadOlderReports(200, 200);
  all.splice(1);
  await store.load();
  assert.equal(store.reports.length, 1);
  assert.equal(store.archiveOffset, 1);
  assert.equal(store.hasMoreReports, false);
});

test('changing filters while loading an older archive page never jumps the new filter to page two', async () => {
  const all = archive();
  const { store } = fixture({ listReports: async (offset = 0) => all.slice(offset, offset + 200) });
  await store.load();
  const page = store.loadOlderReports(200, 200);
  store.setFilter('daily');
  await page;
  assert.equal(store.listShown, 200);
  assert.equal(store.reports.length, 400);
});

test('a linked report outside the list can be reopened after reloading only the archive head', async () => {
  const first = archive().slice(0, 200).map(r => ({ ...r, kind: 'weekly' }));
  const { store } = fixture({ listReports: async () => first, reportStatus: async () => ({ report }) });
  await store.load();
  await store.ensureRouteReport(run.report_key);
  assert.equal(store.reports.length, 201);
  await store.load();
  await store.ensureRouteReport(run.report_key);
  assert.equal(store.reports.length, 201);
});

test('a pending route lookup cannot replace a newer revision loaded by the archive', async () => {
  const slow = deferred<any>();
  const { store } = fixture({ listReports: async () => [{ ...report, summary: 'new' }], reportStatus: () => slow.promise });
  const lookup = store.ensureRouteReport(run.report_key);
  await store.load();
  slow.resolve({ report });
  await lookup;
  assert.equal(store.reports[0].summary, 'new');
});

test('a late active runs snapshot cannot restart polling after stopping a newer run', async () => {
  const slow = deferred<any[]>();
  const { store } = fixture({ activeRuns: () => slow.promise, cancelRun: async () => {}, run: async () => ({ ...run, started: true }) });
  store.loading = false;
  const restore = store.restoreActiveRun();
  await store.runNow(true);
  await store.stopRun();
  slow.resolve([run]);
  await restore;
  assert.equal(store.pollRunId, null);
});

test('unavailable report index falls back to summaries without carrying previous KPI values', async () => {
  const { store } = fixture({ readText: async () => { throw new Error('missing index'); } });
  store.index = { series: [{ periodKey: run.report_key, metrics: { spend: 99 } }], ledger: new Map() };
  store.reports = [report];
  await store.loadIndex();
  assert.equal(store.index.series.length, 0);
});

test('remounting Health cannot let an older capabilities snapshot roll back module statuses', async () => {
  const slow = deferred<any[]>();
  let count = 0;
  const { health } = fixture({ listCapabilities: () => ++count === 1 ? slow.promise : Promise.resolve([{ status: 'ready' }]) });
  const first = health.load();
  await health.load();
  slow.resolve([{ status: 'degraded' }]);
  await first;
  assert.equal(health.caps[0].status, 'ready');
});

test('restoring an active insights run retires a previous run failure and session link', async () => {
  const { store } = fixture({ activeRuns: async () => [run] });
  store.runFailKind = 'ended';
  store.runFailReason = 'old failure';
  store.endedRunId = 'old';
  await store.restoreActiveRun();
  assert.equal(store.pollRunId, run.run_id);
  assert.equal(store.runFailReason, null);
  assert.equal(store.runFailKind, null);
  assert.equal(store.endedRunId, null);
});

test('a delayed route lookup cannot overwrite a report already refreshed by archive paging', async () => {
  const slow = deferred<any>();
  const { store } = fixture({ listReports: async () => [{ ...report, summary: 'updated' }], reportStatus: () => slow.promise });
  const lookup = store.ensureRouteReport(run.report_key);
  await store.loadOlderReports(200, 200);
  slow.resolve({ report });
  await lookup;
  assert.equal(store.reports[0].summary, 'updated');
});

test('an unavailable report link does not turn a successful archive read into a list failure', async () => {
  const { store } = fixture({ listReports: async () => [report], reportStatus: async () => { throw new Error('offline'); } });
  const key = 'daily:20260101_20260101';
  await store.load(key);
  assert.equal(store.loadError, null);
  assert.equal(store.loadedOnce, true);
  assert.match(store.routeError[key], /offline/);
});
