// Round-2 IDE fixes: run/debug delta streams, collab patches, CSV ragged rows + JSONL undo,
// notebook spacers, forced watch refresh.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

const srcUrl = (rel: string) => new URL(`../${rel}`, import.meta.url);
const plain = (v: unknown) => JSON.parse(JSON.stringify(v));

const snapSync = loadSource(srcUrl('src/modules/ide/store/ideDebugSnapshotSync.ts'), {
  '../../../lib/api/client': { api: { bg: { post: async (_u: string, b: { expression: string }) => ({ result: `v:${b.expression}:${evalCount++}` }) } } },
  '../../../lib/loadError': { loadErrorText: String },
  '../shell/ideProjectHelpers': { canonicalizeLocalProjectPath: (p: string) => p },
  './ideTypes': { streamIdeSse() {}, ideTargetKey: () => 'k' },
}, {}, { relative: true });
let evalCount = 0;

const run = (over: Record<string, unknown> = {}): any => ({ id: 'r', title: 't', runner: 'go_test', status: 'running', output: [], tests: [], ...over });

test('run stream: delta frames append output and tests by flag; overlap by output_from_seq is skipped', () => {
  const first = snapSync.mergeRunStreamEvent(null, 'r', run({ output: ['a', 'b'], output_seq: 2, output_from_seq: 1, tests: [{ name: 'T1', status: 'passed' }] }));
  assert.deepEqual(plain(first.output), ['a', 'b']);
  const d1 = snapSync.mergeRunStreamEvent(first, 'r', run({ output_delta: true, output: ['c'], output_from_seq: 3, output_seq: 3, tests_delta: true, tests: [{ name: 'T2', status: 'failed' }] }));
  assert.deepEqual(plain(d1.output), ['a', 'b', 'c']);
  assert.deepEqual(plain(d1.tests.map((t: any) => t.name)), ['T1', 'T2']);
  // Lines already held (seq 3) are not appended twice; unchanged tests are kept.
  const d2 = snapSync.mergeRunStreamEvent(d1, 'r', run({ output_delta: true, output: ['c', 'd'], output_from_seq: 3, output_seq: 4, tests_omitted: true, tests: [] }));
  assert.deepEqual(plain(d2.output), ['a', 'b', 'c', 'd']);
  assert.equal(d2.tests.length, 2);
  assert.equal(d2.output_seq, 4);
  // A frame without output_delta replaces the window (the ring overflowed).
  const full = snapSync.mergeRunStreamEvent(d2, 'r', run({ output: ['x'], output_seq: 9, tests: [] }));
  assert.deepEqual(plain(full.output), ['x']);
  assert.equal(snapSync.mergeRunStreamEvent(d2, 'r', { lagged: true } as any), null);
});

test('debug stream: delta entries at or below the snapshot output_seq are dropped; omitted keeps output + seq', () => {
  const cur: any = { id: 's', state: 'running', output: [{ category: 'stdout', text: '1', seq: 1 }, { category: 'stdout', text: '2', seq: 2 }], output_seq: 2 };
  const d = snapSync.mergeDebugStreamFrame(cur, { id: 's', state: 'running', output_delta: true, output_seq: 3, output: [{ category: 'stdout', text: '2', seq: 2 }, { category: 'stdout', text: '3', seq: 3 }] });
  assert.deepEqual(plain(d.output.map((e: any) => e.text)), ['1', '2', '3']);
  const o = snapSync.mergeDebugStreamFrame(d, { id: 's', state: 'paused', output_omitted: true, output_seq: 7, output: [] });
  assert.equal(o.output.length, 3);
  assert.equal(o.output_seq, 3, 'an omitted frame does not move the seq past lines not received yet');
  assert.equal(o.state, 'paused');
});

test('watch values re-evaluate at the same stop when forced (variable edited / Refresh)', async () => {
  const host: any = { activeDebug: { id: 's', state: 'paused', stop_seq: 1, output: [] }, watches: [{ id: 'w', expression: 'x', value: '…' }] };
  await snapSync.refreshWatchValues(host);
  const firstVal = host.watches[0].value;
  await snapSync.refreshWatchValues(host);
  assert.equal(host.watches[0].value, firstVal, 'same stop, not forced: cached');
  await snapSync.refreshWatchValues(host, true);
  assert.notEqual(host.watches[0].value, firstVal);
});

test('collab: a buffer_patched frame is applied to the room text; a frame with no content never blanks the tab', async () => {
  const sync = loadSource(srcUrl('src/modules/ide/store/ideCollabSync.ts'), {
    '../../../lib/api/client': { laneFetch: async () => ({ ok: false }) },
    './ideCollabNotices.svelte': { ideCollabNotices: {} },
    './ideTypes': { IdeCollabHttpError: class extends Error {} },
  });
  assert.equal(sync.applyCollabPatches('hello world', [{ from: 0, to: 5, insert: 'HI' }, { from: 3, to: 3, insert: '!' }]), 'HI !world');
  assert.equal(sync.applyCollabPatches('abc', [{ from: 2, to: 9, insert: 'x' }]), null);
  let onEvent: ((raw: string) => void) | null = null;
  let resyncs = 0;
  const ctl = loadSource(srcUrl('src/modules/ide/store/ideCollabController.ts'), {
    '../../../lib/api/client': { api: {}, laneFetch: async () => ({ ok: false }) },
    '../../../lib/loadError': { loadErrorText: String },
    '../../../lib/toast.svelte': { toasts: { info() {} } },
    '../../../lib/toastError': { toastError() {} },
    './ideCollabNotices.svelte': { ideCollabNotices: { reset() {} } },
    './ideCollabSync': { applyCollabPatches: sync.applyCollabPatches, mergeText: sync.mergeText, resyncCollabRoom: async () => { resyncs++; return false; } },
    './ideTypes': { collabGuestPost: async () => ({}), ideBasename: (p: string) => p, streamIdeSse: (_p: string, _h: unknown, _s: unknown, cb: (raw: string) => void) => { onEvent = cb; return Promise.resolve(); } },
  });
  const tab = { path: '/a.ts', content: 'let a = 1;', savedContent: 'let a = 1;', dirty: false };
  const store: any = { collabPeerId: 'me', collabIsGuest: true, tabs: [tab], sharedBuffers: { '/a.ts': { content: 'let a = 1;', version: 4 } } };
  ctl.attachCollabEventStream(store, 'r', 't', 'me', null);
  onEvent!(JSON.stringify({ type: 'buffer_patched', kind: 'edit', peer_id: 'p', path: '/a.ts', base_version: 4, version: 5, edits: [{ from: 8, to: 9, insert: '2' }], saved: false }));
  assert.equal(tab.content, 'let a = 2;');
  assert.deepEqual(plain(store.sharedBuffers['/a.ts']), { content: 'let a = 2;', version: 5 });
  // Wrong base version: the room is re-read, the tab is left alone.
  onEvent!(JSON.stringify({ type: 'buffer_patched', kind: 'patch', peer_id: 'p', path: '/a.ts', base_version: 1, version: 9, edits: [], saved: false }));
  onEvent!(JSON.stringify({ kind: 'edit', peer_id: 'p', path: '/a.ts', version: 9 }));
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(resyncs, 2);
  assert.equal(tab.content, 'let a = 2;');
});

function loadCsvModel() {
  return loadSource(srcUrl('src/modules/ide/editor/ideCsvModel.ts'), {
    '../../../lib/components/cm-ide-csv': loadSource(srcUrl('src/lib/components/cm-ide-csv.ts'), {
      '@codemirror/view': {
        Decoration: { mark: () => ({}) },
        EditorView: class { static updateListener = { of: () => ({}) }; static baseTheme = () => ({}); },
        ViewPlugin: { fromClass: () => ({}) },
        hoverTooltip: () => ({}),
      },
      '@codemirror/state': {},
      './cm-ide-prefs.ts': { IDE_PREFS_EVENT: 'prefs', readIdePreferences: () => ({ csvDelimiter: 'auto', csvFirstRowHeader: true, csvRainbowColumns: true }) },
    }),
  }, {}, { relative: true });
}

test('csv: editing past the end of a ragged row with a trailing delimiter lands in the right column', () => {
  const m = loadCsvModel();
  const opts = { isJsonl: false, delimiter: ',', firstRowHeader: true };
  for (const row of ['x,', 'x']) {
    const content = `a,b,c\n${row}\n`;
    const t = m.parseSparseTable(content, opts);
    const { nextContent } = m.patchCellLocally(t, content, 0, 2, 'v');
    const re = m.parseSparseTable(nextContent, opts);
    assert.equal(m.getTableCell(re, 0, 2), 'v', `row ${JSON.stringify(row)}`);
    assert.equal(m.getTableCell(re, 0, 0), 'x');
  }
});

test('csv: stats cover every filtered row and distinct value even after sorting', () => {
  const m = loadCsvModel();
  const indices = Array.from({ length: 50_001 }, (_, i) => i);
  const content = ['amount', ...indices, '999999'].join('\n');
  const table = m.parseSparseTable(content, { isJsonl: false, delimiter: ',', firstRowHeader: true });
  const expected = {
    colName: 'amount', nonEmpty: 50_001, unique: 50_001, numeric: true,
    min: 0, max: 50_000, sum: 1_250_025_000, avg: 25_000,
  };
  assert.deepEqual(plain(m.csvColumnStats(table, indices, 0)), expected);
  assert.deepEqual(plain(m.csvColumnStats(table, indices.reverse(), 0)), expected);
});

test('csv: sorting large offsets around small amounts preserves the sum and average', () => {
  const m = loadCsvModel();
  const amounts = [1e13, -1e13, ...Array<number>(100).fill(0.01)];
  const content = ['amount', ...amounts].join('\n');
  const table = m.parseSparseTable(content, { isJsonl: false, delimiter: ',', firstRowHeader: true });
  const indices = amounts.map((_, i) => i);
  for (const rows of [indices, [...indices].sort((a, b) => amounts[a] - amounts[b])]) {
    const stats = m.csvColumnStats(table, rows, 0);
    assert.equal(stats.sum, 1);
    assert.equal(stats.avg, 0.0098);
  }
});

test('csv: delete only targets the selected source row while it remains in the filtered list', () => {
  const m = loadCsvModel();
  assert.equal(m.csvDeleteTarget([2, 1], 0), null, 'selected row filtered out');
  assert.equal(m.csvDeleteTarget([], 0), null, 'no matches');
  assert.equal(m.csvDeleteTarget([0, 1], 2), null, 'last row already removed');
  assert.equal(m.csvDeleteTarget([2, 1], 2), 2, 'sorted by a column');
  assert.equal(m.csvDeleteTarget([1, 0], 0), 0);
});

test('jsonl: undoing a row delete restores the record as parsed (nested values, types)', () => {
  const m = loadCsvModel();
  const content = '{"id":1,"meta":{"k":[1,2]},"ok":true}\n{"id":2}\n';
  const t = m.parseSparseTable(content, { isJsonl: true, delimiter: ',', firstRowHeader: true });
  const record = t.jsonlRecords[0];
  const row = m.getTableRow(t, 0);
  m.removeRowInTable(t, 0);
  const entry = m.makeUndoEntry({ kind: 'deleteRow', rowIdx: 0, row, record });
  const { nextContent } = m.applyGridUndoEntry(t, '', entry, 'undo');
  assert.equal(nextContent, content);
});

test('notebook window: pinned cells outside the window are not counted in the spacers too', () => {
  const nb = loadSource(srcUrl('src/modules/ide/editor/ideNotebookWindow.ts'), {});
  const ids = Array.from({ length: 100 }, (_, i) => `c${i}`);
  const h = new Map<string, number>();
  const w = nb.computeNotebookWindow(ids, h, 50 * 180, 600, ['c2', 'c90']);
  assert.ok(w.mountedIndices.includes(2) && w.mountedIndices.includes(90));
  const rendered = w.mountedIndices.length * 180;
  assert.equal(w.topPadPx + rendered + w.bottomPadPx, 100 * 180, 'spacers + rendered cells = the notebook height');
});
