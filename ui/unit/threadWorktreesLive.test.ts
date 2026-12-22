import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// A worktree thread's branch label follows the worktree: read once per repo,
// and again when the store says the repo's worktrees may have changed.
const { mapLimit } = loadSource(new URL('../src/lib/poll.ts', import.meta.url), { './api/lane': {} });
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

test('worktree branches are re-read when the repo revision moves, and only then', async () => {
  let branch = 'one';
  let reads = 0;
  let burst: (() => void) | null = null;
  const get = async () => {
    reads++;
    return [
      { path: '/src/app', branch: 'main', is_main: true, prunable: false },
      { path: '/src/wt', branch, is_main: false, prunable: false },
    ];
  };
  const { worktreeProjects } = loadSource(new URL('../src/modules/threads/worktreeProjects.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { get, bg: { get } } },
    '../../lib/poll': { mapLimit },
    '../../lib/live': { onLive: () => () => {}, appLive: { onResync: () => () => {} } },
    '../../lib/storage': { lsGet: () => null, lsSet: () => {} },
    '../../lib/safeJson.ts': { safeJsonParse: (_v: unknown, d: unknown) => d },
  }, { setTimeout: (fn: () => void) => { burst = fn; return 1; } });
  const repo = { id: 'r1', path: '/src/app' };
  worktreeProjects.ensure(repo, 0);
  worktreeProjects.ensure(repo, 0);
  await flush();
  assert.equal(reads, 1);
  assert.equal(worktreeProjects.of('/src/wt/sub').branch, 'one');
  branch = 'two';
  worktreeProjects.ensure(repo, 1);
  worktreeProjects.ensure(repo, 2);
  assert.equal(reads, 1, 'a burst of changes waits for its end');
  (burst as (() => void) | null)?.();
  await flush();
  assert.equal(reads, 2, 'the 15 s cache does not hide the change');
  assert.equal(worktreeProjects.of('/src/wt').branch, 'two');
});
