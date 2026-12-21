import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as submoduleWorktree from '../src/modules/git/gitWorktreeSubmoduleWorktree.ts';

// G-102: opt-in per repo, after a branch switch each initialized submodule
// left on another commit moves to the recorded one; one git refuses (local
// changes) is named as skipped; nothing is cloned.

function follow(on: boolean, refuse: string[] = []) {
  const store = new Map<string, string>(on ? [['otto.git.submodulesFollow:r1', '1']] : []);
  const posts: string[] = [];
  const toasts: string[][] = [];
  const m = loadSource(new URL('../src/modules/git/submoduleFollow.ts', import.meta.url), {
    '../../lib/api/client': { api: {
      get: async () => [
        { path: 'libs/a', state: 'modified' }, { path: 'libs/b', state: 'ok' },
        { path: 'libs/c', state: 'uninitialized' }, { path: 'libs/d', state: 'modified' },
      ],
      post: async (_u: string, b: { path: string }) => { posts.push(b.path); if (refuse.includes(b.path)) throw new Error('would be overwritten'); return []; },
    } },
    '../../lib/plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
    '../../lib/storage': { lsGet: (k: string) => store.get(k) ?? null, lsSet: (k: string, v: string) => void store.set(k, v) },
    '../../lib/toast.svelte': { toasts: { info: (t: string, b?: string) => toasts.push([t, b ?? '']) } },
    './gitWorktreeSubmoduleWorktree': submoduleWorktree,
  });
  return { m, posts, toasts, store };
}

test('off by default: a branch switch touches no submodule', async () => {
  const f = follow(false);
  await f.m.followSubmodules('r1');
  assert.equal(f.posts.length, 0);
});

test('on: moves the initialized ones that differ, names the one git refused', async () => {
  const f = follow(true, ['libs/d']);
  await f.m.followSubmodules('r1');
  assert.deepEqual(f.posts, ['libs/a', 'libs/d']);
  assert.deepEqual(f.toasts, [['1 submodule updated', 'Skipped (local changes or unreachable): libs/d']]);
  f.m.setFollowSubmodules('r1', false);
  assert.equal(f.m.followsSubmodules('r1'), false);
});
