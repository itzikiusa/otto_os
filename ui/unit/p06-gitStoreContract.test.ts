import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as livePaths from '../src/lib/gitLivePaths.ts';
import * as latest from '../src/lib/latest.ts';

// architecture-6-04: the git store owns the post-mutation contract. Every push,
// checkout and pull stores the fresh status and bumps `refsRev` (so an open
// graph re-syncs) whoever calls it; `refs()` is the one loader and never throws.

const status = (branch: string, ahead = 0) => ({ branch, upstream: `origin/${branch}`, ahead, behind: 0, changes: [] });

function fixture(fail = false, extra: Record<string, unknown> = {}) {
  const calls: { method: string; url: string; body: unknown }[] = [];
  const reply = (url: string) => {
    if (fail) return Promise.reject(new Error('boom'));
    if (url.endsWith('/refs')) return Promise.resolve({ local: [], remote: [], tags: [] });
    if (url.endsWith('/pull')) return Promise.resolve({ status: status('main', 0), note: null });
    return Promise.resolve(status(url.endsWith('/checkout') ? 'feature' : 'main', 0));
  };
  const client = {
    api: {
      get: (url: string) => { calls.push({ method: 'GET', url, body: undefined }); return reply(url); },
      post: (url: string, body?: unknown) => { calls.push({ method: 'POST', url, body }); return reply(url); },
    },
  };
  const imports: Record<string, unknown> = {
    '../api/client': client,
    'lib/api/client': client,
    '../loadError': { loadErrorText: (e: unknown) => String(e) },
    '../gitLivePaths': livePaths,
    '../latest': latest,
    ...extra,
  };
  const { git } = loadSource(new URL('../src/lib/stores/git.svelte.ts', import.meta.url), imports, {
    document: { hidden: false, hasFocus: () => true, addEventListener() {}, removeEventListener() {} }, setTimeout, clearTimeout,
  }, { relative: true });
  return { git, calls };
}

test('push stores the status and bumps refsRev (Create PR used to skip both)', async () => {
  const { git, calls } = fixture();
  git.statusById = { r1: status('main', 2) };
  await git.push('r1', { branch: 'feature' });
  assert.deepEqual(calls.map((c) => `${c.method} ${c.url}`), ['POST /repos/r1/push']);
  assert.deepEqual(JSON.parse(JSON.stringify(calls[0].body)), { branch: 'feature' });
  assert.equal(git.statusById.r1.ahead, 0);
  assert.equal(git.refsRev.r1, 1);
});

test('checkout and pull follow the same contract', async () => {
  const { git } = fixture();
  await git.checkout('r1', { branch: 'feature', create: true });
  assert.equal(git.statusById.r1.branch, 'feature');
  assert.equal(git.refsRev.r1, 1);
  const r = await git.pull('r1');
  assert.equal(r.status.branch, 'main');
  assert.equal(git.statusById.r1.branch, 'main');
  assert.equal(git.refsRev.r1, 2);
});

test('a failed mutation leaves status and refsRev alone', async () => {
  const { git } = fixture(true);
  await assert.rejects(git.push('r1'));
  await assert.rejects(git.checkout('r1', { branch: 'x' }));
  assert.equal(git.refsRev.r1, undefined);
  assert.equal(git.statusById.r1, undefined);
});

test('refs() is one loader that reports a failure instead of throwing', async () => {
  const ok = await fixture().git.refs('r1');
  assert.equal(ok.error, null);
  assert.deepEqual(JSON.parse(JSON.stringify(ok.refs)), { local: [], remote: [], tags: [] });
  const bad = await fixture(true).git.refs('r1');
  assert.equal(bad.refs, null);
  assert.match(String(bad.error), /boom/);
});

// 0.7.1-rc.4: a requested commit-message draft survives tab switches, and ends
// only when its purpose does — the repo's tab closes, a commit lands, or nothing
// is left to commit. The store says so; the commit composer cancels the draft.
test('onWipEnd fires on tab close, on commit and when nothing is left to commit', async () => {
  const ended: string[] = [];
  const { git } = fixture(false, { '../wipEnd': { wipEnded: (id: string) => ended.push(id) } });
  const change = (kind: string, staged = false) => ({ path: 'a', kind, staged, unstaged: !staged });
  git.setStatus('r1', { ...status('main'), changes: [change('modified')] });
  git.setStatus('r1', { ...status('main'), changes: [change('modified'), change('untracked')] });
  assert.deepEqual(ended, [], 'work left: the draft goes on');
  git.setStatus('r1', { ...status('main'), changes: [change('untracked')] });
  assert.deepEqual(ended, ['r1'], 'only new files left: nothing to draft from');
  git.openRepoIds = ['r2'];
  git.closeRepoTab('r2');
  await git.commit('r3', { message: 'm' });
  assert.deepEqual(ended, ['r1', 'r2', 'r3', 'r3'], 'tab closed; commit landed (and its clean status)');
});
