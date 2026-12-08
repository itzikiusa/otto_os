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
