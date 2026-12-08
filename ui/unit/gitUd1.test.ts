import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// Batch UD1 — diff, blame and stash views.

const src = (p: string) => new URL(`../src/${p}`, import.meta.url);

test('G-114: the WIP diff URL asks for -w only while "Hide whitespace changes" is on', () => {
  let on = false;
  const { wipDiffUrl } = loadSource(src('modules/git/wip/wipDiffUrl.ts'), {
    '../../../lib/diff/diff-load': { localWs: { get: () => on } },
  });
  assert.equal(wipDiffUrl('r', 'worktree', 'a b.ts', []), '/repos/r/diff?target=worktree&path=a%20b.ts');
  on = true;
  assert.equal(wipDiffUrl('r', 'worktree', 'a.ts', []), '/repos/r/diff?target=worktree&path=a.ts&ignore_whitespace=true');
});

test('G-114: w and i work outside PR mode too', () => {
  const { dispatchDiffKeydown } = loadSource(src('modules/git/diff-dom.ts'), {
    '../../lib/motion': {}, '../../lib/loadError': {}, '../../lib/api/client': {}, '../../lib/toast.svelte': {}, './gitUiHelpers': {},
  });
  const hits: string[] = [];
  const h = {
    prMode: false, isMobile: false, canIgnoreWs: true, currentPath: null,
    navFile() {}, navHunk() {}, navComment() {}, toggleSplit() {}, toggleViewed() {},
    toggleWrap: () => hits.push('wrap'), toggleWs: () => hits.push('ws'),
  };
  const key = (k: string) => ({ key: k, target: { tagName: 'DIV', closest: () => null }, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, preventDefault() {} });
  dispatchDiffKeydown(key('w'), h);
  dispatchDiffKeydown(key('i'), h);
  dispatchDiffKeydown(key('i'), { ...h, canIgnoreWs: false });
  assert.deepEqual(hits, ['wrap', 'ws']);
});

test('G-242: "Stash dropped" offers Undo, which restores the same commit with its message', async () => {
  const posts: [string, unknown][] = [];
  let pushed: { title: string; opts: { action: { label: string; run: () => Promise<void> } } } | null = null;
  const { toastStashDropped } = loadSource(src('modules/git/stashUndo.ts'), {
    '../../lib/api/client': { api: { post: async (url: string, body: unknown) => (posts.push([url, body]), { changes: [] }) } },
    '../../lib/toast.svelte': { toasts: { push: (_l: string, title: string, _b: string, _t: number, opts: never) => (pushed = { title, opts }) } },
    './gitopsPlan': { stashTitle: (m: string) => m },
  });
  const after: unknown[] = [];
  toastStashDropped('r', { sha: 'a'.repeat(40), message: 'On main: wip', ref: 'stash@{0}' }, (st: unknown) => after.push(st));
  assert.equal(pushed!.title, 'Stash dropped');
  assert.equal(pushed!.opts.action.label, 'Undo');
  await pushed!.opts.action.run();
  assert.equal(JSON.stringify(posts), JSON.stringify([['/repos/r/stash', { op: 'restore', sha: 'a'.repeat(40), message: 'On main: wip' }]]));
  assert.equal(after.length, 1);
});

test('G-322/G-329: file history reads HEAD, follows renames and pages with skip', () => {
  const { fileLogUrl } = loadSource(src('lib/api/git.ts'), { './client': { api: {} }, '../plural': { plural: () => '' } });
  const url = fileLogUrl('r 1', 'src/a b.ts', 200, 400);
  assert.equal(url, '/repos/r%201/log?limit=200&skip=400&follow=true&path=src%2Fa%20b.ts');
  assert.ok(!url.includes('all=true'), 'not every branch');
});

test('G-327: "Blame before" lands on the line where the commit wrote it', () => {
  const { blameBeforeLine } = loadSource(src('lib/diff/blameAnchor.ts'), {});
  assert.equal(blameBeforeLine({ orig_line: 12, line_start: 900 }, 903), 15);
  assert.equal(blameBeforeLine({ orig_line: 0, line_start: 900 }, 903), 903, 'no orig_line: as before');
});

test('G-326: blame opens at the line being read in the diff', () => {
  const { readingLine, BLAME_WRAP_MAX } = loadSource(src('lib/diff/blameAnchor.ts'), {});
  const line = (n: number | null) => ({ origin: 'add', content: '', old_line: null, new_line: n });
  const file = { path: 'a.ts', hunks: [{ header: '@@', lines: [line(1490), line(1491)] }] };
  assert.equal(readingLine({ kind: 'line', file, line: line(1500) }, file), 1500);
  assert.equal(readingLine({ kind: 'split', file, sr: { left: null, right: line(1501) } }, file), 1501);
  assert.equal(readingLine({ kind: 'line', file: { path: 'b.ts' }, line: line(7) }, file), 1490, 'another file on top: its first change');
  assert.equal(readingLine(undefined, { path: 'a.ts', hunks: [] }), undefined);
  assert.equal(BLAME_WRAP_MAX, 400, 'G-328: wrap only where TableWindow renders every row');
});

test('G-547: ⌥S picks the hunk being read — the one around the top row, or the next below a file header', () => {
  const { hunkRowNear } = loadSource(src('modules/git/diffBlockLayout.ts'), { '../../lib/diff/diff-model': { estimateRow: () => 20 } });
  const rows = [{ kind: 'file' }, { kind: 'hunk', hi: 0 }, { kind: 'line' }, { kind: 'line' }, { kind: 'hunk', hi: 1 }, { kind: 'line' }, { kind: 'file' }, { kind: 'hunk', hi: 0, other: true }];
  const l = {
    rowAtIdx: (i: number) => rows[i],
    findNextHunk: (cur: number) => rows.findIndex((r, i) => i > cur && r.kind === 'hunk'),
  };
  assert.equal(hunkRowNear(l, 3).hi, 0);
  assert.equal(hunkRowNear(l, 5).hi, 1);
  assert.equal(hunkRowNear(l, 0).hi, 0, 'file header: its first hunk');
  assert.equal(hunkRowNear(l, 6).other, true);
  assert.equal(hunkRowNear({ rowAtIdx: () => undefined, findNextHunk: () => -1 }, 0), null);
});
