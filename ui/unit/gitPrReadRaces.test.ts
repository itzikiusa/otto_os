import { deferred } from './sourceHarness.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

test('older CI reads cannot replace a new head resolved from cache', async () => {
  let finish!: (data: unknown) => void;
  const result = new Promise(resolve => { finish = resolve; });
  const cached = { ci: { state: 'success' } };
  const state = componentFunctions(new URL('../src/modules/git/PrDetail.svelte', import.meta.url), ['loadChecks'], {
    repoId: 'a', number: 7, checksSeq: 0, checksAt: 0, disposed: false, checksLoading: false, checksError: null,
    pr: { head_sha: 'old' }, checks: null, onloaded: null, loadErrorText: String,
    getCachedPrChecks: (key: string) => key === 'a#7@new' ? cached : null,
    setCachedPrChecks() {}, api: { bg: { get: () => result } },
  });
  const earlier = state.loadChecks('a', 7);
  state.pr = { head_sha: 'new' };
  await state.loadChecks('a', 7);
  finish({ ci: { state: 'failure' } });
  await earlier;
  assert.equal(state.checks.ci.state, 'success');
  assert.equal(state.checksLoading, false);
});

test('a refresh that finishes after a queue switch cannot overwrite the newer cached page', async () => {
  let finish!: (data: unknown) => void;
  const result = new Promise(resolve => { finish = resolve; });
  const writes: string[] = [];
  const state = componentFunctions(new URL('../src/modules/git/PrList.svelte', import.meta.url), ['refresh'], {
    repoId: 'a', loading: false, refreshing: false, error: '', listTok: 'open', loadRevision: 1,
    prListUrl: (id: string) => id, prListKey: (id: string) => id, PER_PAGE: 50,
    prListCache: { set: (id: string) => writes.push(id) }, api: { get: () => result },
  });
  const earlier = state.refresh(false);
  state.listTok = 'merged';
  state.loadRevision++;
  finish({ items: [{ number: 7 }] });
  await earlier;
  assert.deepEqual(writes, []);
});

test('an aborted commit read cannot overwrite the next read for the same PR', async () => {
  const earlier = deferred<unknown>();
  const writes: unknown[] = [];
  let n = 0;
  const state = componentFunctions(new URL('../src/modules/git/PrDetail.svelte', import.meta.url), ['loadCommits'], {
    repoId: 'a', number: 7, disposed: false, commitsAbort: null, commits: null, commitsError: null, AbortController,
    prKey: () => 'a|7', prCommitsCache: { set: (_: string, data: unknown) => writes.push(data) },
    api: { get: () => n++ === 0 ? earlier.promise : Promise.resolve(['new']) },
  });
  const pending = state.loadCommits('a', 7);
  await state.loadCommits('a', 7);
  earlier.resolve(['old']);
  await pending;
  assert.deepEqual(writes, [['new']]);
  assert.deepEqual(state.commits, ['new']);
});

test('leaving a commit before its local read fails never starts a stale remote fetch', async () => {
  const earlier = deferred<unknown>();
  const fetches: string[] = [];
  const state = componentFunctions(new URL('../src/modules/git/PrDetail.svelte', import.meta.url), ['pickCommit'], {
    repoId: 'a', disposed: false, commitSha: null, commitDiff: null, commitError: null, commitLoading: false,
    pickSeq: 0, pickTarget: String, loadErrorText: String,
    api: { get: () => earlier.promise, post: (url: string) => fetches.push(url) },
  });
  const pending = state.pickCommit('old');
  await state.pickCommit(null);
  earlier.reject(Error('no such commit'));
  await pending;
  assert.deepEqual(fetches, []);
  assert.equal(state.commitLoading, false);
});

test('selecting the same commit twice around All commits ignores a stale fallback failure', async () => {
  const fetch = deferred<void>();
  const latest = deferred<string>();
  let count = 0;
  const state = componentFunctions(new URL('../src/modules/git/PrDetail.svelte', import.meta.url), ['pickCommit'], {
    repoId: 'a', disposed: false, commitSha: null, commitDiff: null, commitError: null, commitLoading: false,
    pickSeq: 0, pickTarget: String, loadErrorText: String,
    api: { get: async () => { if (!count++) throw Error('no such commit'); return latest.promise; }, post: () => fetch.promise },
  });
  const pending = state.pickCommit('abc');
  await new Promise(resolve => setImmediate(resolve));
  await state.pickCommit(null);
  const second = state.pickCommit('abc');
  fetch.reject(Error('offline'));
  await pending;
  assert.equal(state.commitLoading, true);
  assert.equal(state.commitError, null);
  latest.resolve('latest');
  await second;
  assert.equal(state.commitDiff, 'latest');
});
