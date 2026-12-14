import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SecurityFinding } from '../src/lib/api/types/ide-security.ts';
import { reviewCounts, reviewState } from '../src/modules/ide/security/securityReportActions.ts';
import { reportDecision } from '../src/modules/ide/security/reportDecision.ts';
import { loadSource } from './sourceHarness.ts';

const path = '/project/src/example.ts';
const example: SecurityFinding = {
  fingerprint: 'one', check: 'license', title: 'Example', description: '', fix: '',
  engine: 'sarif', severity: 'high', rule: 'Example', root: '/project',
  path: 'src/example.ts', line: 2, sarif_source: { start_column: 3 },
};

function setup(read = async () => ({ path, content: 'abc\r\nxyz' })) {
  const requests: string[] = [];
  const opened: Array<{ path: string; line: number; col: number; prefetched: unknown }> = [];
  const controller = new AbortController();
  const api = { get: async (url: string) => { requests.push(url); return read(); } };
  const { openReportFile, reportOpener } = loadSource(new URL('../src/modules/ide/security/reportEditor.ts', import.meta.url),
    { '../../../lib/api/client': { api } }, {}, { relative: true });
  const host = {
    activeProjectId: 'one',
    projectRoots: [{ path: '/project' }],
    tabs: [] as Array<Record<string, unknown>>,
    activeTab: null as null | { path: string },
    resolvePath: (value: string) => value,
    openFile: async (path: string, options: (typeof opened)[number]) => {
      host.activeTab = { path };
      opened.push({ ...options, path });
    },
  };
  let left = false;
  let active = true;
  const open = (override: Partial<SecurityFinding> = {}) => openReportFile(host, { ...example, ...override },
    controller.signal, () => active, () => { left = true; });
  const transitions: string[] = [];
  const openInView = reportOpener(host, { active: () => active, finish: () => transitions.push('leave') });
  const navigate = () => openInView(example, controller.signal, () => transitions.push('remember'));
  return { open, opened, requests, host, controller, navigate, transitions, leave: () => { active = false; }, left: () => left };
}

test('the report opener remembers its return position only after a successful retry', async () => {
  let available = false;
  const test = setup(async () => ({ path, content: available ? 'abc\r\nxyz' : 'abc' }));
  assert.match(await test.navigate(), /reported position/);
  assert.deepEqual(test.transitions, []);
  available = true;
  assert.equal(await test.navigate(), undefined);
  assert.deepEqual(test.transitions, ['remember', 'leave']);
});

test('a reported column opens once on the correct file and passes that read to the editor', async () => {
  const test = setup();
  assert.equal(await test.open(), undefined);
  assert.equal(test.requests.length, 1);
  const query = new URLSearchParams(test.requests[0].split('?')[1]);
  assert.equal(query.get('root'), '/project');
  assert.equal(query.get('path'), path);
  assert.equal(test.opened.length, 1);
  assert.equal(test.opened[0].line, 2);
  assert.equal(test.opened[0].col, 3);
  assert.deepEqual(test.opened[0].prefetched, { path, content: 'abc\r\nxyz' });
  assert.ok(test.left());
});

test('a report jump respects a draft and checks the position without reloading the file', async () => {
  const test = setup();
  test.host.tabs.push({ path, dirty: true, content: 'Edited\ntext' });
  assert.match(await test.open({ line: 3 }), /reported position/);
  assert.match(await test.open({ sarif_source: { start_column: 9 } }), /reported position/);
  assert.equal(test.opened.length, 0);
  assert.equal(test.left(), false);
  assert.equal(await test.open(), undefined);
  assert.equal(test.opened[0].prefetched, undefined);
  assert.deepEqual(test.requests, []);
});

test('stale location requests cannot open a tab or leave the report', async () => {
  for (const invalidate of [
    (t: ReturnType<typeof setup>) => t.controller.abort(),
    (t: ReturnType<typeof setup>) => t.leave(),
    (t: ReturnType<typeof setup>) => { t.host.activeProjectId = 'other'; },
    (t: ReturnType<typeof setup>) => { t.host.projectRoots = [{ path: '/elsewhere' }]; },
  ]) {
    const test = setup();
    const result = test.open();
    invalidate(test);
    await result;
    assert.deepEqual(test.opened, []);
    assert.equal(test.left(), false);
  }
});

test('a removed repository never opens the same path in another root', async () => {
  const test = setup();
  assert.match(await test.open({ root: '/removed' }), /no longer in the project/);
  assert.deepEqual(test.requests, []);
  assert.deepEqual(test.opened, []);
  assert.equal(test.left(), false);
});

test('the review summary distinguishes confidence, pending work and decisions across groups', () => {
  const uncertain = { ...example, relevance: 'low_confidence' as const };
  const first = reportDecision([uncertain], {}, {});
  assert.equal(first.confidence, 'Low confidence');
  assert.match(first.next, /Confirm/);
  const pending = reportDecision([example], {}, { one: { number: 21 } });
  assert.equal(pending.confidence, 'Confidence unspecified');
  assert.match(pending.next, /linked work/);
  const done = reportDecision([example], { one: 'Reviewed' }, {});
  assert.match(done.next, /recorded decision/);
  const mixed = reportDecision([uncertain, { ...example, fingerprint: 'two' }], { one: 'Reviewed' }, {});
  assert.equal(mixed.open, 1);
  assert.equal(mixed.confidence, 'Low confidence on 1 of 2');
  assert.match(mixed.next, /1 open occurrence separately/);
});

test('a group counts distinct recorded locations and fixes independently of its occurrences', () => {
  const rows = Array.from({ length: 8 }, (_, i) => ({
    ...example, fingerprint: String(i), path: 'example.fixture', line: i < 4 ? 1 : 2,
    root: i % 2 ? '/one' : '/two', fixed_version: i % 2 ? '2' : '3', fix: 'Update edition',
  }));
  const group = reportDecision(rows, { 0: 'Reviewed', 1: 'Reviewed' }, { 1: { number: 9 } });
  assert.equal(group.summary, '8 occurrences · 4 recorded locations · 2 reported fixes');
  assert.equal(group.open, 6);
  assert.equal(group.dismissed, 1);
  assert.equal(group.linked, 1);
  assert.equal(reportDecision([example, { ...example, path: '' }], {}, {}).summary,
    '2 occurrences · 1 recorded location · 0 reported fixes');
});

test('review breakdown counts a false positive only within dismissed rows and excludes pending work', () => {
  const rows = ['open', 'pending', 'decision', 'other'].map(fingerprint => ({ ...example, fingerprint }));
  const state = {
    ...reviewState(null), falsePositives: new Set(['pending', 'decision', 'missing']),
    suppressions: { pending: 'Reviewed', decision: 'Reviewed', other: 'Reviewed' },
    inProgress: { pending: { number: 9, repo_id: 'sample' } },
  };
  const loaded = reviewCounts(rows, state);
  assert.deepEqual(loaded.counts, { pending: 1, dismissed: 2 });
  assert.equal(loaded.flaggedCount, 1);
  assert.deepEqual([...loaded.falsePositives], ['decision']);
  const filtered = reviewCounts(rows.slice(0, 2), state);
  assert.deepEqual(filtered.counts, { pending: 1, dismissed: 0 });
  assert.equal(filtered.flaggedCount, 0);
  assert.deepEqual(reviewCounts([], state).counts, { pending: 0, dismissed: 0 });
});
