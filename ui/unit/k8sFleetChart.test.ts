import { test } from 'node:test';
import assert from 'node:assert/strict';
import { fleetChartPage } from '../src/modules/kubernetes/monitor/monitor-util.ts';
import type { K8sFleetSeries } from '../src/lib/api/types.ts';

function sample(count: number): K8sFleetSeries {
  return {
    metric: 'mem', unit: 'bytes', by: 'pod', window: '24h', step_secs: 3600,
    series: Array.from({ length: count }, (_, i) => ({
      key: String(i), label: `Pod ${i}`, points: [{ t: '2026-12-01T12:00:00Z', v: i }],
    })),
  };
}

test('fleet charts expose all series beyond the first twelve, including the last sample', () => {
  const data = sample(25);
  const pages = [0, 1, 2].map(i => fleetChartPage(data, i));
  assert.deepEqual(pages.map(p => [p.start, p.end, p.total]), [[0, 12, 25], [12, 24, 25], [24, 25, 25]]);
  assert.deepEqual(pages.flatMap(p => p.series.map(s => s.label)), data.series.map(s => s.label));
  assert.deepEqual(pages[2].series[0].points, [{ t: Date.UTC(2026, 11, 1, 12), v: 24 }]);
});

test('a smaller live snapshot clamps the chart to the last populated page', () => {
  assert.equal(fleetChartPage(sample(13), 2).page, 1);
  assert.equal(fleetChartPage(sample(12), 2).page, 0);
  assert.deepEqual(fleetChartPage(sample(0), 2).series, []);
});
