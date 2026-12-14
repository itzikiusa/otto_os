import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SecurityScanDetail, SecuritySeverity } from '../src/lib/api/types/ide-security.ts';
import { loadSource } from './sourceHarness.ts';

const source = (name: string) => new URL('../src/modules/ide/security/' + name, import.meta.url);
const view = loadSource(source('securityViewModel.ts'), {}, {}, { relative: true });
const { reviewState, selectableIds } = loadSource(source('securityReportActions.ts'), {}, {}, { relative: true });

function fixture() {
  const storage = new Map<string, string>();
  const { SeverityVisibility } = loadSource(source('severityVisibility.svelte.ts'), {
    './securityViewModel': view,
    '../../../lib/storage': {
      lsGet: (key: string) => storage.get(key),
      lsSet: (key: string, value: string) => storage.set(key, value),
      lsRemove: (key: string) => storage.delete(key),
    },
  });
  const open = (project = 'one', priority = 'all') => new SeverityVisibility(project, priority);
  return { storage, open };
}

const severities: SecuritySeverity[] = ['low', 'high', 'medium', 'unknown', 'low'];
const report: SecurityScanDetail = {
  scan: {
    id: 'one', status: 'completed', created_at: '2099-01-01T00:00:00Z',
    started_at: null, finished_at: null, engine: null, metrics: null, error: null,
    count: severities.length, trigger: 'manual', skipped: [], engines: [],
  },
  annotations: { existing: [], baseline: [], suppressions: { 'row-4': 'reviewed' }, in_progress: {} },
  findings: severities.map((severity, i) => ({
    severity, fingerprint: 'row-' + i, check: 'license' as const, line: null,
    engine: 'example', rule: 'rule', title: 'Example', root: 'repo', path: 'file', description: '', fix: '',
  })),
};

test('severity visibility defaults to the unchanged report and persists only excluded levels per project', () => {
  const { storage, open } = fixture();
  const levels = open();
  assert.equal(levels.visible(report), report);
  assert.equal(levels.visible(null), null);
  assert.equal(storage.size, 0);
  levels.toggle('low', report, new Set());
  levels.toggle('unknown', report, new Set());
  assert.deepEqual([...open().hidden], ['low', 'unknown']);
  assert.deepEqual([...open('other').hidden], []);
  assert.equal(open('other').visible(report), report);
  assert.deepEqual([...storage.values()], ['["low","unknown"]']);
  open().showAll();
  assert.equal(storage.size, 0);
  assert.equal(open().visible(report), report);
});

test('corrupt and obsolete saved levels cannot hide unrelated findings', () => {
  const { storage, open } = fixture();
  open().toggle('high', null, new Set());
  const [key] = storage.keys();
  for (const raw of ['{', 'null', '"high"', '{"high":true}', '[false, "obsolete"]']) {
    storage.set(key, raw);
    assert.equal(open().visible(report), report);
  }
  storage.set(key, '["unknown","medium","medium",1,"extra"]');
  assert.deepEqual([...open().hidden], ['medium', 'unknown']);
});

test('hiding a selected priority clears it, and explicitly choosing a hidden level restores only that level', () => {
  const { open } = fixture();
  const levels = open('one', 'low');
  levels.toggle('unknown', report, new Set());
  assert.equal(levels.priority, 'low');
  levels.toggle('low', report, new Set());
  assert.equal(levels.priority, 'all');
  assert.equal(open('one', 'low').priority, 'all');
  levels.priority = 'low';
  assert.equal(levels.priority, 'low');
  assert.deepEqual([...open().hidden], ['unknown']);
  levels.toggle('unknown', report, new Set());
  assert.equal(open().visible(report), report);
});

test('excluded rows leave selections, matching groups, review counts and filter totals without changing the report', () => {
  const { open } = fixture();
  const levels = open();
  const selected = new Set(['row-0', 'row-1', 'row-2']);
  levels.toggle('low', report, selected);
  levels.toggle('medium', report, selected);
  assert.deepEqual([...selected], ['row-1']);
  const visible = levels.visible(report);
  const { counts, suppressions } = reviewState(visible);
  assert.equal(counts.dismissed, 0);
  const summary = view.summarizeFindings(visible, false, 'all', suppressions);
  assert.equal(summary.total, 2);
  assert.equal(summary.byCheck[0].count, 2);
  const groups = view.groupFindings(visible.findings, 'issue');
  assert.deepEqual([...selectableIds(groups, suppressions)].sort(), ['row-1', 'row-3']);
  assert.equal(report.findings.length, 5);
  assert.equal(reviewState(report).counts.dismissed, 1);
  levels.toggle('high', report, selected);
  levels.toggle('unknown', report, selected);
  assert.equal(levels.visible(report).findings.length, 0);
  levels.showAll();
  assert.equal(levels.visible(report), report);
  assert.equal(selected.size, 0);
});
