import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

// G-006: a bulk delete's toast offers Undo, which recreates each deleted local
// branch at the tip the daemon reported.

const CLEANUP = new URL('../src/modules/git/BranchCleanup.svelte', import.meta.url);

function harness() {
  const posts: { url: string; body: unknown }[] = [];
  const pushed: { title: string; opts: { action?: { label: string; run: () => Promise<void> } } }[] = [];
  const done: unknown[] = [];
  const fns = componentFunctions(CLEANUP, ['report', 'restore'], {
    repoId: 'r1',
    api: { post: async (url: string, body: unknown) => { posts.push({ url, body }); return { branch: 'main' }; } },
    ondone: (s: unknown) => done.push(s),
    plural: (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`,
    summarizeDelete: (rs: { error: string | null }[]) => ({ okCount: rs.filter((r) => !r.error).length, failed: rs.filter((r) => r.error) }),
    toasts: {
      push: (_l: string, title: string, _b: unknown, _t: number, opts: never) => pushed.push({ title, opts }),
      success: () => {}, warn: () => {}, error: () => {},
    },
  });
  return { report: fns.report as (rs: unknown[]) => void, posts, pushed, done };
}

const row = (name: string, tip?: string) => ({ name, remote: null, local_deleted: true, remote_deleted: false, error: null, needs_force: false, tip });

test('Undo recreates every deleted branch at its tip', async () => {
  const h = harness();
  h.report([row('feat/a', 'a'.repeat(40)), row('feat/b', 'b'.repeat(40))]);
  const action = h.pushed[0].opts.action!;
  assert.equal(action.label, 'Undo');
  await action.run();
  assert.deepEqual(JSON.parse(JSON.stringify(h.posts)), [
    { url: '/repos/r1/branch', body: { name: 'feat/a', start_point: 'a'.repeat(40), checkout: false } },
    { url: '/repos/r1/branch', body: { name: 'feat/b', start_point: 'b'.repeat(40), checkout: false } },
  ]);
  assert.equal(h.done.length, 1);
});

test('no tip, no Undo', () => {
  const h = harness();
  h.report([row('feat/a')]);
  assert.equal(h.pushed[0].opts.action, undefined);
});

test('a remote rejection after a successful local deletion still offers recovery', async () => {
  const h = harness();
  h.report([{ ...row('wip', 'c'.repeat(40)), remote: 'origin', error: 'remote rejected' }]);
  assert.ok(h.pushed[0]?.opts.action);
  assert.doesNotMatch(h.pushed[0].title, /No branches deleted/);
  await h.pushed[0].opts.action.run();
  assert.deepEqual(JSON.parse(JSON.stringify(h.posts)), [
    { url: '/repos/r1/branch', body: { name: 'wip', start_point: 'c'.repeat(40), checkout: false } },
  ]);
});
