import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { optimisticStage } from '../src/modules/git/wip/wipTree.ts';
import type { FileChange } from '../src/lib/api/types';

// G-088 / G-090 / G-091: a checkbox moves its row at once, a failure puts the
// truth back and says which action failed, a second click while one is in
// flight sends nothing, and a failed uncheck in "all included" stays virtual.

const WIP = new URL('../src/modules/git/WipPanel.svelte', import.meta.url);
const ch = (path: string, staged: boolean, kind: FileChange['kind'] = 'modified'): FileChange => ({ path, orig_path: null, kind, staged, unstaged: !staged });

function harness(post: () => Promise<unknown>, extra: Record<string, unknown> = {}) {
  const statuses: { changes: ReturnType<typeof ch>[] }[] = [];
  const posts: unknown[] = [];
  const toasted: string[] = [];
  let ctx: Record<string, any> = {};
  const state: Record<string, any> = {
    repoId: 'r1', hunkBusy: false, committing: false, stageWave: 0, stageWrites: 0, overlappingStage: false, alive: true, branchName: 'main', indexRev: 0, virtualAll: false, materialized: false, inStaged: [], busy: new Set(), waiting: false,
    status: { changes: [ch('a.ts', false), ch('b.ts', false)] },
    optimisticStage, indexOf: () => 0, settleFocus: async () => {}, pathsLabel: (p: string[]) => p.join(', '),
    onstatus: (s: any) => { statuses.push(s); ctx.status = s; },
    api: { post: (url: string, body: unknown) => (posts.push({ url, body }), post()) },
    gitApi: { status: async () => ({ changes: [ch('a.ts', false), ch('b.ts', false)], fresh: true }) },
    toastError: (title: string) => toasted.push(title),
    ...extra,
  };
  // The component's own variables live in the run context, not in `state`.
  ctx = componentFunctions(WIP, ['stagePaths'], state);
  return { stagePaths: ctx.stagePaths as (p: string[], s: boolean) => Promise<void>, state: ctx, statuses, posts, toasted };
}

test('staging moves the row before the daemon answers (G-088)', async () => {
  let answer!: (v: unknown) => void;
  const h = harness(() => new Promise((r) => (answer = r)));
  const done = h.stagePaths(['a.ts'], true);
  assert.equal(h.statuses.length, 1, 'the guess is shown at once');
  assert.deepEqual(h.statuses[0].changes.map((c) => [c.path, c.staged]), [['a.ts', true], ['b.ts', false]]);
  answer({ changes: [ch('a.ts', true), ch('b.ts', false)] });
  await done;
  assert.equal(h.state.indexRev, 1, 'the final index invalidates any optimistic counts');
  assert.equal(h.statuses.length, 2, "then the daemon's status replaces it");
});

test('a failed stage restores the real status and names the action (G-088, G-090)', async () => {
  const h = harness(() => Promise.reject(new Error('index.lock exists')));
  await h.stagePaths(['a.ts'], true);
  assert.equal((h.statuses.at(-1) as any).fresh, true, 'the re-read status, not the guess');
  assert.deepEqual(h.toasted, ['Couldn’t stage a.ts']);
  assert.equal(h.state.busy.size, 0);
});

test('a second click while the first is in flight sends nothing (G-091)', async () => {
  let answer!: (v: unknown) => void;
  const h = harness(() => new Promise((r) => (answer = r)));
  const first = h.stagePaths(['a.ts'], true);
  await h.stagePaths(['a.ts'], true);
  assert.equal(h.posts.length, 1);
  answer({ changes: [] });
  await first;
  assert.equal(h.state.busy.size, 0, 'the box is free again');
});

test('a failed uncheck in "all included" keeps every file included (G-091)', async () => {
  const h = harness(() => Promise.reject(new Error('busy')), { virtualAll: true, inStaged: [ch('a.ts', false), ch('b.ts', false)] });
  await h.stagePaths(['a.ts'], false);
  assert.deepEqual(JSON.parse(JSON.stringify(h.posts)), [{ url: '/repos/r1/stage', body: { paths: ['b.ts'] } }]);
  assert.equal(h.state.materialized, false);
});

test('excluding the last virtually included file shows nothing staged without writing an empty index update', async () => {
  const h = harness(async () => ({}), { virtualAll: true, inStaged: [ch('a.ts', false)] });
  await h.stagePaths(['a.ts'], false);
  assert.equal(h.state.materialized, true);
  assert.equal(h.posts.length, 0);
});

test('the guess: untracked becomes added, unstaging an added file makes it untracked again', () => {
  const s = { changes: [ch('n.ts', false, 'untracked'), ch('m.ts', true, 'added')] };
  assert.deepEqual(optimisticStage(s, ['n.ts'], true).changes[0], { ...s.changes[0], kind: 'added', staged: true, unstaged: false });
  assert.equal(optimisticStage(s, ['m.ts'], false).changes[1].kind, 'untracked');
});

test('late stage responses and retries never replace the newly active checkout', async () => {
  for (const fail of [true, false]) {
    const h = harness(async () => {
      if (fail) throw new Error('old checkout busy');
      return { changes: [] };
    });
    const done = h.stagePaths(['a.ts'], true);
    h.state.repoId = 'r2';
    await done;
    assert.equal(h.statuses.length, 1, 'only the optimistic result reached the original checkout');
  }
});

test('overlapping stage responses reconcile against the final index in either response order', async () => {
  for (const newestFirst of [true, false]) {
    const both = { changes: [ch('a.ts', true), ch('b.ts', true)] };
    const onlyA = { changes: [ch('a.ts', true), ch('b.ts', false)] };
    const answer: ((value: unknown) => void)[] = [];
    const h = harness(() => new Promise(r => answer.push(r)), {
      gitApi: { status: async (_repo: string, opts: any) => opts?.fresh ? both : onlyA },
    });
    const a = h.stagePaths(['a.ts'], true);
    const b = h.stagePaths(['b.ts'], true);
    if (newestFirst) { answer[1](both); await b; answer[0](onlyA); }
    else { answer[0](onlyA); await a; answer[1](both); }
    await Promise.all([a, b]);
    assert.deepEqual(h.state.status, both);
    assert.equal(h.state.busy.size, 0);
  }
});

test('stage cannot change the index during a pending commit or hunk write', async () => {
  for (const state of [{ committing: true }, { hunkBusy: true }]) {
    const h = harness(async () => ({}), state);
    await h.stagePaths(['a.ts'], true);
    assert.equal(h.posts.length, 0);
  }
});

test('a third stage while reconciliation is pending still publishes the newest status', async () => {
  let reply!: (value: unknown) => void;
  const priorRead = new Promise(r => reply = r);
  const both = { changes: [ch('a.ts', true), ch('b.ts', true), ch('c.ts', false)] };
  const all = { changes: both.changes.map(c => ch(c.path, true)), ahead: 1 };
  let reads = 0;
  const h = harness(async () => all, {
    gitApi: { status: () => ++reads === 1 ? priorRead : Promise.resolve(all) },
    status: { changes: both.changes.map(c => ch(c.path, false)) },
  });
  const a = h.stagePaths(['a.ts'], true);
  const b = h.stagePaths(['b.ts'], true);
  await a;
  const c = h.stagePaths(['c.ts'], true);
  await c;
  reply(both);
  await b;
  assert.deepEqual(h.state.status, all, 'use the daemon answer, never the guess or the older read');
});

test('a staged deletion with an untracked replacement never creates duplicate row keys', () => {
  const pair = [ch('f', true, 'deleted'), ch('f', false, 'untracked')];
  for (const changes of [pair, [...pair].reverse()]) {
    for (const stage of [false, true]) {
      const guess = optimisticStage({ changes }, ['f'], stage);
      assert.deepEqual(guess.changes, [ch('f', stage, 'modified')]);
    }
  }
});

test('unchecking the last actual staged file keeps the virtual all default off', async () => {
  const h = harness(async () => ({ changes: [ch('a', false), ch('b', false)] }), {
    status: { changes: [ch('a', true), ch('b', false)] }, includeAll: true,
  });
  await h.stagePaths(['a'], false);
  assert.equal(h.state.materialized, true);
});

test('excluding one virtual row stages its siblings before the derived list clears', async () => {
  const h = harness(async () => ({ changes: [ch('b.ts', true)] }), { virtualAll: true });
  Object.defineProperty(h.state, 'inStaged', {
    get: () => h.state.materialized ? [] : h.state.status.changes,
  });
  await h.stagePaths(['a.ts'], false);
  assert.equal(h.state.materialized, true);
  assert.equal(JSON.stringify(h.posts), JSON.stringify([{ url: '/repos/r1/stage', body: { paths: ['b.ts'] } }]));
});
