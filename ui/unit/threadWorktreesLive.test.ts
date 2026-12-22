import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// A worktree thread's branch label follows the worktree: read once per repo,
// and again when the store says the repo's worktrees may have changed.
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

test('worktree branches are re-read when the repo revision moves, and only then', async () => {
  let branch = 'one';
  let reads = 0;
  const { worktreeProjects } = loadSource(new URL('../src/modules/threads/worktreeProjects.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { get: async () => {
      reads++;
      return [
        { path: '/src/app', branch: 'main', is_main: true, prunable: false },
        { path: '/src/wt', branch, is_main: false, prunable: false },
      ];
    } } },
    '../../lib/storage': { lsGet: () => null, lsSet: () => {} },
    '../../lib/safeJson.ts': { safeJsonParse: (_v: unknown, d: unknown) => d },
  });
  const repo = { id: 'r1', path: '/src/app' };
  worktreeProjects.ensure(repo, 0);
  worktreeProjects.ensure(repo, 0);
  await flush();
  assert.equal(reads, 1);
  assert.equal(worktreeProjects.of('/src/wt/sub').branch, 'one');
  branch = 'two';
  worktreeProjects.ensure(repo, 1);
  await flush();
  assert.equal(reads, 2, 'the 15 s cache does not hide the change');
  assert.equal(worktreeProjects.of('/src/wt').branch, 'two');
});
