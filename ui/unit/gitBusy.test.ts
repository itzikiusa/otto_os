import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

// G-517: one busy state per repo, shared by every toolbar of it; a fetch leaves local verbs free.
const load = () => loadSource(new URL('../src/lib/stores/gitBusy.svelte.ts', import.meta.url), {});

test('a second Pull on the same repo is refused until the first lets go', () => {
  const { claimVerb } = load();
  const done = claimVerb('r1', 'pull');
  assert.ok(done);
  assert.equal(claimVerb('r1', 'pull'), null, 'two pulls → one request');
  assert.equal(claimVerb('r1', 'fetch'), null);
  assert.equal(claimVerb('r1', 'stash'), null, 'a pull changes the working tree');
  assert.ok(claimVerb('r2', 'pull'), 'another repo is free');
  done();
  assert.ok(claimVerb('r1', 'pull'));
});

test('a slow fetch leaves Stash, Pop and New branch free, and blocks Pull and Push', () => {
  const { claimVerb, gitBusy } = load();
  const done = claimVerb('r1', 'fetch');
  assert.equal(claimVerb('r1', 'pull'), null);
  assert.equal(claimVerb('r1', 'push'), null);
  const stash = claimVerb('r1', 'stash');
  assert.ok(stash);
  assert.deepEqual({ ...gitBusy.r1 }, { remote: 'fetch', local: 'stash' });
  stash();
  done();
  assert.deepEqual({ ...gitBusy.r1 }, {});
});

test('two toolbars of one repo send one pull: the second waits on the shared claim', async () => {
  const { claimVerb } = load();
  const posts: string[] = [];
  let finish!: () => void;
  const runPull = () => { posts.push('pull'); return new Promise<void>((r) => { finish = r; }); };
  const toolbar = () => componentFunctions(new URL('../src/modules/git/GitToolbar.svelte', import.meta.url), ['doPull'], {
    claimVerb, runPull, repoId: 'r1', onstatus: () => {}, onrefresh: () => {},
  });
  const [a, b] = [toolbar(), toolbar()];
  const first = a.doPull();
  void b.doPull();
  assert.deepEqual(posts, ['pull']);
  finish();
  await first;
  void b.doPull();
  assert.deepEqual(posts, ['pull', 'pull'], 'free again once the first ends');
  finish();
});

test('a local commit prevents a stale Publish without disturbing a running fetch', () => {
  const { claimCommit, claimVerb } = load();
  const plain = claimCommit('r1', false);
  assert.equal(claimVerb('r1', 'push'), null);
  assert.equal(claimCommit('r1', true), null);
  assert.equal(claimVerb('r1', 'stash'), null);
  const fetch = claimVerb('r1', 'fetch');
  assert.ok(fetch);
  plain.release();
  assert.equal(claimCommit('r1', true), null);
  assert.ok(claimCommit('r1', false));
  fetch();
});

test('Commit and push owns publication until canceled or the final review resolves', () => {
  const { claimCommit, claimVerb, gitBusy } = load();
  const declined = claimCommit('r1', true);
  assert.equal(claimVerb('r1', 'push'), null);
  assert.ok(claimVerb('r2', 'push'));
  declined.release();
  const combined = claimCommit('r1', true);
  combined.startPush();
  assert.deepEqual({ ...gitBusy.r1 }, { remote: 'push' });
  assert.equal(claimVerb('r1', 'push'), null);
  assert.equal(claimCommit('r1', false), null);
  const stash = claimVerb('r1', 'stash');
  combined.release();
  assert.deepEqual({ ...gitBusy.r1 }, { local: 'stash' });
  assert.ok(claimVerb('r1', 'push'));
  stash();
});
