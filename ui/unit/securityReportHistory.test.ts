import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SecurityScanSummary } from '../src/lib/api/types/ide-security.ts';
import { reportedAreas, reportHistory } from '../src/modules/ide/security/securityReportHistory.ts';

function report(id: string, fields: Partial<SecurityScanSummary> = {}): SecurityScanSummary {
  return {
    id, status: 'completed', count: 0, trigger: 'manual', skipped: [], scanned_roots: ['/lib', '/app'],
    created_at: '2026-12-01T00:00:00Z', started_at: null, finished_at: null, error: null,
    metrics: null, engine: null, engines: [{
      name: 'sample', mode: 'full', version: { version: '1', updated_at: '', checked_at: '' },
      metrics: { wall_ms: 100, peak_cpu_percent: 0, peak_rss_bytes: 0 },
    }],
    ...fields,
  };
}

test('a historical selection ends the chart, even outside the newest eight reports', () => {
  const selected = report('selected');
  const scans = [
    ...Array.from({ length: 10 }, (_, i) => report('new' + i)),
    selected,
    report('partial', { truncated: true }),
    report('subset', { scanned_roots: ['/lib'] }),
    report('skipped', { skipped: [{ engine: 'other', failed: true, reason: 'Unavailable' }] }),
    report('previous', { count: 5, scanned_roots: ['/app', '/lib'] }),
    ...Array.from({ length: 10 }, (_, i) => report('old' + i)),
  ];
  const { rows, omitted, reason } = reportHistory(scans, selected, false);
  assert.equal(reason, '');
  assert.equal(omitted, 3);
  assert.deepEqual(rows.map(row => row.id), ['selected', 'previous', 'old0', 'old1', 'old2', 'old3', 'old4', 'old5']);
});

test('partial reports and missing history explain why comparison is unavailable', () => {
  const selected = report('selected');
  const previous = report('previous');
  const scans = [selected, previous];
  assert.match(reportHistory(scans, selected, true).reason, /truncated/);
  assert.match(reportHistory(scans, report('selected', { engines: [] }), false).reason, /scanner names/);
  assert.match(reportHistory(scans, report('selected', { scanned_roots: [] }), false).reason, /repository list/);
  assert.match(reportHistory(scans, previous, false).reason, /earliest/);
  assert.match(reportHistory(scans, report('absent'), false).reason, /outside/);
  assert.match(reportHistory([selected, report('partial', { truncated: true })], selected, false).reason, /incomplete/);
});

test('area counts use only reported findings, including zeroes for unrepresented areas', () => {
  const areas = reportedAreas([{ check: 'sast' }, { check: 'vulnerability' }, { check: 'sast' }, { check: 'edge' }]);
  assert.deepEqual(areas.map(area => area.count), [1, 2, 0, 1, 0, 0, 0]);
  assert.ok(reportedAreas([]).every(area => area.count === 0));
});
