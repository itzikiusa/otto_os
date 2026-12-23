import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as livePaths from '../src/lib/gitLivePaths.ts';
import * as latest from '../src/lib/latest.ts';

// Changes is a view of its own beside History: a #/git/<repo>/changes link, a
// setSubTab caller and a remembered "changes" tab all open it, and a repository
// opened without naming a view still starts on History.

function load(stored: Record<string, string> = {}) {
  const storage = new Map(Object.entries(stored));
  const never = () => new Promise(() => {});
  const imports: Record<string, unknown> = {
    '../api/client': { api: { get: never, post: never } },
    '../loadError': { loadErrorText: (e: unknown) => String(e) },
    '../gitLivePaths': livePaths,
    '../latest': latest,
  };
  imports['lib/api/client'] = imports['../api/client'];
  const { git } = loadSource(new URL('../src/lib/stores/git.svelte.ts', import.meta.url), imports, {
    document: { hidden: false, hasFocus: () => true, addEventListener() {}, removeEventListener() {} },
    localStorage: { getItem: (k: string) => storage.get(k) ?? null, setItem: (k: string, v: string) => void storage.set(k, v), removeItem: (k: string) => void storage.delete(k) },
  }, { relative: true });
  return { git, storage };
}

test('a link or caller naming Changes opens Changes, and History stays the default', () => {
  const { git } = load();
  git.openRepoTab('A', 'changes');
  assert.equal(git.subTabFor('A'), 'changes');
  git.setSubTab('A', 'prs');
  assert.equal(git.subTabFor('A'), 'prs');
  git.setSubTab('A', 'changes');
  assert.equal(git.subTabFor('A'), 'changes');
  git.openRepoTab('B');
  assert.equal(git.subTabFor('B'), 'graph');
});

test('a remembered "changes" tab restores as Changes', () => {
  const { git, storage } = load({ otto_git_open_tabs: JSON.stringify({ openRepoIds: ['A', 'B'], activeRepoId: 'A', sub: { A: 'changes', B: 'review' } }) });
  git.allRepos = [{ id: 'A', name: 'a', path: '/w/a' }, { id: 'B', name: 'b', path: '/w/b' }];
  git.restoreOpenTabs();
  assert.equal(git.subTabFor('A'), 'changes');
  assert.equal(git.subTabFor('B'), 'review');
  assert.equal(JSON.parse(storage.get('otto_git_open_tabs')!).sub.A, 'changes', 'the saved view is kept');
});
