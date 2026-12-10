import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  defaultView, escapeAnnotations, escapeRows, flameFocus, flameRects, formatValue, isGoProject, loadView,
  newRunId, saveView, scopePaths, STORED_ESCAPE_ITEMS, uncommittedGoFiles, type GoOptView,
} from '../src/modules/ide/goopt/ideGoOptModel.ts';
import type { GoEscapeItem, GoFlameNode } from '../src/lib/api/types';

function memoryStorage(): Storage & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    get length() { return data.size; },
    clear: () => data.clear(),
    getItem: (k: string) => data.get(k) ?? null,
    key: (i: number) => [...data.keys()][i] ?? null,
    removeItem: (k: string) => void data.delete(k),
    setItem: (k: string, v: string) => void data.set(k, v),
  };
}

const item = (path: string, line: number, kind: GoEscapeItem['kind'], message = `m${line}`): GoEscapeItem => ({ path, line, col: 2, kind, message });

test('leave and return: tool, scope, results, selection, folds, filters and scroll come back per project', () => {
  const store = memoryStorage();
  const a: GoOptView = {
    ...defaultView(),
    tool: 'structs', scope: 'custom', customPath: 'pkg/cache', annotate: true, kinds: ['moved'],
    escape: { items: [item('/w/a/x.go', 3, 'moved')], truncated: false }, folded: ['/w/a/y.go'],
    escapeSel: '/w/a/x.go:3:2:m3', escapeScroll: 420, structSel: '/w/a/x.go:Order', structScroll: 90,
    profileId: 'p1', sampleIndex: 'alloc_space', profileMode: 'flame', flameZoom: ['main.main', 'shop.Parse'], profileScroll: 33,
    form: { ...defaultView().form, kind: 'allocs', source: 'url', url: 'http://localhost:7070', seconds: 12 },
  };
  saveView(store, '/w/a', a);
  // Another project has its own view; a new one starts at the defaults.
  const b = loadView(store, '/w/b');
  assert.deepEqual(b, defaultView());
  saveView(store, '/w/b', { ...b, tool: 'profile' });
  // Back to the first (also what a reload or restart reads).
  assert.deepEqual(loadView(store, '/w/a'), a);
  assert.equal(loadView(store, '/w/b').tool, 'profile');
});

test('stored views tolerate junk, missing storage and fields added later', () => {
  const store = memoryStorage();
  store.setItem('otto_ide_goopt:/w/a', '{not json');
  assert.deepEqual(loadView(store, '/w/a'), defaultView());
  assert.deepEqual(loadView(null, '/w/a'), defaultView());
  saveView(null, '/w/a', defaultView());
  store.setItem('otto_ide_goopt:/w/c', JSON.stringify({ tool: 'profile', form: { kind: 'heap' } }));
  const c = loadView(store, '/w/c');
  assert.equal(c.tool, 'profile');
  assert.equal(c.form.kind, 'heap');
  assert.equal(c.form.url, defaultView().form.url, 'a field the old entry lacks takes its default');
  saveView(store, '', defaultView());
  assert.equal(store.data.has('otto_ide_goopt:'), false, 'no project, nothing stored');
});

test('a huge escape result is stored capped and marked truncated', () => {
  const store = memoryStorage();
  const items = Array.from({ length: STORED_ESCAPE_ITEMS + 5 }, (_, i) => item('/w/a/x.go', i + 1, 'escape'));
  saveView(store, '/w/a', { ...defaultView(), escape: { items, truncated: false } });
  const back = loadView(store, '/w/a');
  assert.equal(back.escape?.items.length, STORED_ESCAPE_ITEMS);
  assert.equal(back.escape?.truncated, true);
  const quota = { getItem: () => null, setItem: () => { throw new Error('QuotaExceededError'); } };
  saveView(quota, '/w/a', defaultView());
});

test('escape rows group by file, filter kinds and honour folds', () => {
  const items = [item('/w/b.go', 9, 'escape'), item('/w/a.go', 4, 'moved'), item('/w/a.go', 2, 'stack'), item('/w/b.go', 1, 'inline')];
  const rows = escapeRows(items, ['escape', 'moved'], []);
  assert.deepEqual(rows.map((r) => (r.kind === 'file' ? `F ${r.path} ${r.count}` : `  ${r.item.line}`)), ['F /w/a.go 1', '  4', 'F /w/b.go 1', '  9']);
  const folded = escapeRows(items, ['escape', 'moved', 'stack'], ['/w/a.go']);
  assert.deepEqual(folded.map((r) => r.kind), ['file', 'file', 'item']);
  assert.equal(escapeRows(items, [], []).length, 0);
});

test('editor annotations: heap kinds only, only when switched on', () => {
  const v = { ...defaultView(), escape: { items: [item('/w/a.go', 3, 'moved', 'moved to heap: o'), item('/w/a.go', 5, 'stack')], truncated: false } };
  assert.deepEqual(escapeAnnotations(v), []);
  assert.deepEqual(escapeAnnotations({ ...v, annotate: true }), [{ path: '/w/a.go', line: 3, message: 'Escape analysis: moved to heap: o', severity: 'info' }]);
});

test('scopes resolve to paths, or null when there is nothing to analyse', () => {
  const ctx = { activePath: '/w/a/main.go', customPath: ' pkg ', changed: ['/w/a/x.go'] };
  assert.deepEqual(scopePaths('project', ctx), []);
  assert.deepEqual(scopePaths('file', ctx), ['/w/a/main.go']);
  assert.equal(scopePaths('file', { ...ctx, activePath: '/w/a/README.md' }), null);
  assert.deepEqual(scopePaths('custom', ctx), ['pkg']);
  assert.equal(scopePaths('custom', { ...ctx, customPath: '  ' }), null);
  assert.deepEqual(scopePaths('changes', ctx), ['/w/a/x.go']);
  assert.equal(scopePaths('changes', { ...ctx, changed: [] }), null);
});

test('uncommitted Go files come from every repo, without deletions or other files', () => {
  const repos = [{ id: 'r1', path: '/w/a/' }, { id: 'r2', path: '/w/b' }];
  const status = {
    r1: { changes: [{ path: 'x.go', kind: 'modified' }, { path: 'gone.go', kind: 'deleted' }, { path: 'README.md', kind: 'modified' }] },
    r2: { changes: [{ path: 'svc/y.go', kind: 'untracked' }] },
  };
  assert.deepEqual(uncommittedGoFiles(repos, status), ['/w/a/x.go', '/w/b/svc/y.go']);
  assert.deepEqual(uncommittedGoFiles(repos, {}), []);
});

test('flame graph layout: shares, zoom focus and pruning', () => {
  const root: GoFlameNode = { name: 'root', line: 0, value: 100, children: [
    { name: 'main.main', line: 0, value: 80, children: [{ name: 'shop.Parse', line: 3, value: 60 }, { name: 'tiny', line: 0, value: 0.1 }] },
    { name: 'runtime.gc', line: 0, value: 20 },
  ] };
  const rects = flameRects(root);
  assert.deepEqual(rects.map((r) => [r.node.name, r.depth, r.x, r.w]), [
    ['root', 0, 0, 1], ['main.main', 1, 0, 0.8], ['shop.Parse', 2, 0, 0.6], ['runtime.gc', 1, 0.8, 0.2],
  ]);
  const f = flameFocus(root, ['main.main', 'shop.Parse', 'gone']);
  assert.equal(f.node.name, 'shop.Parse');
  assert.deepEqual(f.path, ['main.main', 'shop.Parse']);
  const zoomed = flameRects(f.node, f.path);
  assert.deepEqual(zoomed.map((r) => [r.node.name, r.w, r.path]), [['shop.Parse', 1, ['main.main', 'shop.Parse']]]);
  assert.equal(flameFocus(root, ['nope']).node, root);
});

test('values print in their unit; Go projects are recognised; run ids are unique', () => {
  assert.equal(formatValue(1_500_000_000, 'nanoseconds'), '1.50 s');
  assert.equal(formatValue(2_500_000, 'nanoseconds'), '2.5 ms');
  assert.equal(formatValue(3 * 1024 * 1024, 'bytes'), '3.0 MB');
  assert.equal(formatValue(512, 'bytes'), '512 B');
  assert.equal(formatValue(12345, 'count'), '12,345');
  assert.equal(isGoProject(['go.mod', 'main.go'], null), true);
  assert.equal(isGoProject(['go.work'], null), true);
  assert.equal(isGoProject(['package.json'], '/w/x/cmd/main.go'), true);
  assert.equal(isGoProject(['package.json'], '/w/x/index.ts'), false);
  const ids = new Set(Array.from({ length: 200 }, () => newRunId()));
  assert.equal(ids.size, 200);
});
