import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const git = (name: string) => new URL('../src/modules/git/' + name, import.meta.url);
function pane() {
  const reads: ReturnType<typeof deferred<unknown>>[] = [];
  const statuses: unknown[] = [];
  const ctx = componentFunctions(git('WipPanel.svelte'), ['refetchOpenDiff', 'onapplied'], {
    alive: true, repoId: 'r', branchName: 'main', selectedPath: 'a', selTarget: 'worktree', indexRev: 0,
    diff: { files: [{ path: 'a' }] }, diffRefreshError: null, diffError: null, diffLoading: false, diffRead: null,
    AbortController, untrack: (fn: () => unknown) => fn(), status: { changes: [] },
    api: { get() { const p = deferred<unknown>(); reads.push(p); return p.promise; } },
    wipDiffUrl: () => '/diff', isAbortError: () => false, loadErrorText: String,
    onstatus: (s: unknown) => statuses.push(s),
  });
  return { ctx, reads, statuses };
}

test('a live refresh supersedes the focus catch-up, including late failures', async () => {
  for (const fail of [false, true]) {
    const { ctx, reads } = pane();
    ctx.refetchOpenDiff('a', 'worktree');
    ctx.refetchOpenDiff('a', 'worktree');
    const newest = { files: [{ path: 'a', fingerprint: 'newest' }] };
    reads[1].resolve(newest);
    await Promise.resolve();
    if (fail) reads[0].reject(new Error('obsolete'));
    else reads[0].resolve({ files: [] });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(ctx.diff, newest);
    assert.equal(ctx.diffRefreshError, null);
  }
});

test('a pending diff refresh cannot restore a staged hunk', async () => {
  const { ctx, reads } = pane();
  ctx.refetchOpenDiff('a', 'worktree');
  const after = { files: [] };
  ctx.onapplied({ status: {}, diff: after }, ctx.diff, 'a', 'worktree');
  reads[0].resolve({ files: [{ path: 'a', fingerprint: 'old' }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(ctx.diff, after);
});

for (const loading of [true, false]) {
  test('hunk completion updates status without clobbering the new file ' + (loading ? 'while loading' : 'after load'), async () => {
    const { ctx, statuses } = pane();
    const post = deferred<unknown>();
    const errors: unknown[] = [];
    const viewer = componentFunctions(git('DiffViewer.svelte'), ['applyHunk'], {
      wip: { target: 'worktree', onapplied: ctx.onapplied }, repoId: 'r', applying: false,
      diff: ctx.diff, sel: null, selRaw: null,
      api: { post: () => post.promise }, stageErrorToast: (e: unknown) => errors.push(e),
    });
    const pending = viewer.applyHunk({ path: 'a', fingerprint: 'fp' }, 0, { header: '@@' }, 'stage');
    ctx.selectedPath = 'b';
    const next = { files: [{ path: 'b' }] };
    ctx.diff = viewer.diff = next;
    viewer.selRaw = { for: next, s: { path: 'b' } };
    if (loading) viewer.wip = undefined;
    post.resolve({ status: { staged: 'a' }, diff: { files: [] } });
    await pending;
    assert.deepEqual(errors, []);
    assert.deepEqual(statuses, [{ staged: 'a' }]);
    assert.equal(ctx.diff, next);
    assert.equal(viewer.selRaw.for, next);
  });
}

test('discard confirmation cannot follow a file switch while the old diff stays mounted', async () => {
  const posts: unknown[] = [];
  const viewer = componentFunctions(git('DiffViewer.svelte'), ['applyHunk'], {
    wip: { target: 'worktree', onapplied() {} }, repoId: 'r', applying: false, diff: {}, sel: null,
    confirmer: { ask: async () => true }, toasts: { info() {} }, stageErrorToast() {},
    api: { post: async (url: string) => posts.push(url) },
  });
  const pending = viewer.applyHunk({ path: 'a', fingerprint: 'fp' }, 0, { header: '@@' }, 'discard');
  viewer.wip = undefined;
  await pending;
  assert.deepEqual(posts, []);
});

test('unstaging the last hunk cannot implicitly include every file', () => {
  const { ctx } = pane();
  ctx.materialized = false;
  ctx.selTarget = 'staged';
  ctx.onapplied({ status: { changes: [] }, diff: { files: [] } }, ctx.diff, 'a', 'staged');
  assert.equal(ctx.materialized, true);
});

test('a new-file preview excludes the staged deletion from its hunks and totals', async () => {
  const { ctx, reads } = pane();
  ctx.selTarget = 'working';
  ctx.status.changes = [{ path: 'a', staged: true, kind: 'deleted' }, { path: 'a', staged: false, kind: 'untracked' }];
  ctx.refetchOpenDiff('a', 'working');
  const replacement = { path: 'a', status: 'added', added: 2, deleted: 0 };
  reads[0].resolve({ files: [{ path: 'a', status: 'deleted', added: 0, deleted: 3 }, replacement], total_added: 2, total_deleted: 3 });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual([...ctx.diff.files], [replacement]);
  assert.equal(ctx.diff.total_deleted, 0);
  assert.equal(ctx.diff.total_added, 2);
});
