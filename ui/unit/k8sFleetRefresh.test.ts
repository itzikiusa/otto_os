// K8s fleet live refresh keeps "Load more" pages (r3-02-04).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { computeFleetKpis, liveRefreshLimit } from '../src/modules/kubernetes/monitor/monitor-util.ts';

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
