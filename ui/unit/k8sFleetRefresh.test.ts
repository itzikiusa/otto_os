// K8s fleet live refresh keeps "Load more" pages (r3-02-04).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { computeFleetKpis, fleetEventKey, fleetRowKey, liveRefreshLimit, reuseByKey } from '../src/modules/kubernetes/monitor/monitor-util.ts';
import { componentFunctions } from './componentFunctions.ts';

test('a failed fleet refresh retains counts only for the same table and event filters', async () => {
  let fail = false;
  const fetchPage = async () => {
    if (fail) throw new Error('offline');
    return { rows: [{ cluster_id: 'alpha' }], total: 250, unfiltered_total: 450, summary: { pods: 450 } };
  };
  const view = componentFunctions(new URL('../src/modules/kubernetes/monitor/MonitorFleet.svelte', import.meta.url), ['loadTable', 'loadEvents'], {
    AbortController, DOMException, liveRefreshLimit, reuseByKey, fleetEventKey, fleetRowKey, loadErrorText: String,
    sel: { cluster: 'alpha', window: '1h' }, PAGE: 200, FLEET_TABLE_MAX: 2000, FLEET_EVENTS_MAX: 1000,
    activeTab: 'table', quickQuery: 'api', group: 'pod', sort: 'pod', dir: 'asc', fetchFleetTableExt: fetchPage,
    tAbort: null, tAppendCtrl: null, rows: [], total: 0, unfilteredTotal: null, summary: null,
    tableKey: '', tableLoadedAt: null, tableError: '', tableLoading: false,
    evClass: 'oom', evSort: 'ts', evDir: 'desc', k8sApi: { fleetEvents: fetchPage },
    eAbort: null, eAppendCtrl: null, events: [], evTotal: 0, evKey: '', evLoadedAt: null, evError: '', evLoading: false,
  });
  await Promise.all([view.loadTable(), view.loadEvents()]);
  fail = true;
  await Promise.all([view.loadTable(true), view.loadEvents(true)]);
  assert.equal(view.total, 250);
  assert.equal(view.evTotal, 250);
  view.quickQuery = 'db';
  view.evClass = 'crash';
  await Promise.all([view.loadTable(), view.loadEvents()]);
  assert.equal(view.total, 0);
  assert.equal(view.unfilteredTotal, null);
  assert.equal(view.summary, null);
  assert.equal(view.rows.length, 0);
  assert.equal(view.evTotal, 0);
  assert.equal(view.events.length, 0);
  assert.match(view.tableError, /offline/);
  assert.match(view.evError, /offline/);
});

test('a live refresh re-reads every paged-in row', () => {
  assert.equal(liveRefreshLimit(true, 600, 200, 2000, false), 600);
  assert.equal(liveRefreshLimit(true, 0, 200, 2000, false), 200);
  assert.equal(liveRefreshLimit(true, 150, 200, 2000, false), 200);
});

test('a live refresh never aborts a Load more, nor truncates past the server cap', () => {
  assert.equal(liveRefreshLimit(true, 600, 200, 2000, true), null);
  assert.equal(liveRefreshLimit(true, 2200, 200, 2000, false), null);
  assert.equal(liveRefreshLimit(true, 2000, 200, 2000, false), 2000);
});

test('user-driven loads and appends are one page', () => {
  assert.equal(liveRefreshLimit(false, 600, 200, 2000, false), 200);
  assert.equal(liveRefreshLimit(false, 600, 200, 2000, true), 200);
});

test('computeFleetKpis uses selection-wide summary independently of loaded page rows', () => {
  const summary = {
    restarts: 42, oom: 10, crash: 20, probe: 12, unknown: 0,
    churn: 7, mem_last: 9999, rps: 123.4, err_pct: 2.5, pods: 88, workloads: 350,
  };
  const pageRow: any = {
    restarts: { oom: 1, crash: 0, probe: 0, unknown: 0 },
    churn: 0, mem_last: 100, rps: 1, err_pct: 0, pods: 1,
  };
  const fromSummary = computeFleetKpis(summary, [pageRow]);
  assert.equal(fromSummary.restarts, 42);
  assert.equal(fromSummary.workloads, 350);
  assert.equal(fromSummary.pods, 88);
  assert.equal(fromSummary.errPct, 2.5);

  const fallback = computeFleetKpis(null, [pageRow]);
  assert.equal(fallback.restarts, 1);
  assert.equal(fallback.workloads, 1);
});

test('requests and charts retain snapshots on refresh but never under a new cluster', async () => {
  let fail = false;
  const fetchSnapshot = async () => {
    if (fail) throw new Error('offline');
    return { rows: [{ path: '/alpha' }], mem: { series: [] } };
  };
  const view = componentFunctions(new URL('../src/modules/kubernetes/monitor/MonitorFleet.svelte', import.meta.url), ['loadRequests', 'loadSeries'], {
    AbortController, DOMException, loadErrorText: String, sel: { cluster: 'alpha', window: '1h' },
    rAbort: null, reqKey: '', reqs: null, reqLoadedAt: null, reqLoading: false, reqError: '',
    sAbort: null, chartsKey: '', charts: {}, chartsLoadedAt: null, chartsLoading: false, chartsError: '',
    by: 'cluster', METRICS: [{ id: 'mem' }], fetchSeries: fetchSnapshot, k8sApi: { fleetRequests: fetchSnapshot },
  });
  await Promise.all([view.loadRequests(), view.loadSeries()]);
  fail = true;
  await Promise.all([view.loadRequests(true), view.loadSeries(true)]);
  assert.equal(view.reqs.rows[0].path, '/alpha');
  assert.ok(view.charts.mem);
  view.sel = { cluster: 'beta', window: '1h' };
  const pending = Promise.all([view.loadRequests(), view.loadSeries()]);
  assert.equal(view.reqs, null);
  assert.equal(view.charts.mem, undefined);
  await pending;
  assert.equal(view.reqs, null);
  assert.equal(view.reqLoadedAt, null);
  assert.equal(view.chartsLoadedAt, null);
  assert.match(view.reqError, /offline/);
  assert.match(view.chartsError, /offline/);
});
