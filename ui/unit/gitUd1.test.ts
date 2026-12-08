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
