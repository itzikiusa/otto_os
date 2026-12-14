import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

const overlay = loadSource(new URL('../src/modules/ide/git/ideGitTreeOverlay.ts', import.meta.url), {});
const { changesInFolder, needsGitView } = loadSource(new URL('../src/modules/ide/git/ideTreeChanges.ts', import.meta.url), {
  './ideGitTreeOverlay': overlay,
});

test('an unopened nested repo marks project ancestors, matching directories and exact files only', () => {
  const repo = { id: 'a', path: '/work/root/modules/a', aliases: [], changes: [
    { path: 'src/data/a.txt', kind: 'modified' }, { path: 'src-user/a.txt', kind: 'untracked' },
  ] };
  const o = overlay.buildIdeTreeGitOverlay([repo], ['/work/root']);
  assert.deepEqual([...o.dirtyDirs].sort(), [
    '/work/root', '/work/root/modules', repo.path, repo.path + '/src', repo.path + '/src-user', repo.path + '/src/data',
  ]);
  assert.equal(overlay.ideTreeGitLetter(o, repo.path + '/src-user/a.txt'), 'U');
  assert.equal(changesInFolder('/work/root/modules', [repo]).rows[0].relative, 'a/src/data/a.txt');
  const view = changesInFolder(repo.path + '/src/', [repo]);
  assert.deepEqual(structuredClone(view.rows), [{ repoId: 'a', relative: 'data/a.txt', absolute: repo.path + '/src/data/a.txt', change: repo.changes[0] }]);
});

test('the original Git path survives while file opens retain the user’s tree spelling', () => {
  const change = { path: 'lib/now 1.txt', kind: 'renamed', orig_path: 'lib/then.txt' };
  const repo = { id: 'a', path: '/private/tmp/app', aliases: ['/link/app', '/tmp/app'], changes: [change] };
  for (const base of ['/tmp/app', '/private/tmp/app', '/link/app']) {
    const view = changesInFolder(base + '/lib', [repo]);
    assert.deepEqual(structuredClone(view.rows), [{ repoId: 'a', relative: 'now 1.txt', absolute: base + '/' + change.path, change }]);
  }
  assert.equal(needsGitView(change), false);
  assert.equal(needsGitView({ ...change, xy: 'RD' }), true);
  assert.equal(needsGitView({ kind: 'deleted' }), true);
});

test('unavailable status and unrelated or invalid paths never become file opens', () => {
  const repo = { id: 'a', path: '/work/app', aliases: [], changes: [
    { path: '../other/file' }, { path: 'lib/../../elsewhere' }, { path: '/abs' }, { path: 'not-a-file/' },
  ] };
  assert.equal(changesInFolder('/work/app', [repo, { ...repo, id: 'b', changes: null }]).rows.length, 0);
  assert.equal(changesInFolder('/work/app2', [repo]).repoIds.length, 0);
});
