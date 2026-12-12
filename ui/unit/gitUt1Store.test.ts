import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as livePaths from '../src/lib/gitLivePaths.ts';
import * as latest from '../src/lib/latest.ts';

// Batch UT1 — the shared git store (G-045, G-067, G-074, G-075).

const st = (branch: string, changes: unknown[] = []) => ({ branch, upstream: 'origin/' + branch, ahead: 0, behind: 0, changes });
const flush = async () => { for (let i = 0; i < 30; i++) await Promise.resolve(); };

function fixture() {
  let now = 1_000_000;
  const timers = new Map<number, { at: number; run: () => void }>();
  let timerId = 0;
  const calls: { url: string; result: ReturnType<typeof deferred<any>> }[] = [];
  const call = (url: string) => {
    const result = deferred<any>();
    calls.push({ url, result });
    return result.promise;
  };
  const imports: Record<string, unknown> = {
    '../api/client': { api: { get: (url: string) => (url.endsWith('/overview') ? new Promise(() => {}) : call(url)), post: call } },
    '../loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
    '../gitLivePaths': livePaths, '../latest': latest,
  };
  imports['lib/api/client'] = imports['../api/client'];
  const { git } = loadSource(new URL('../src/lib/stores/git.svelte.ts', import.meta.url), imports, {
    document: { hidden: false, hasFocus: () => true, addEventListener() {}, removeEventListener() {} },
    Date: { now: () => now },
    setTimeout: (fn: () => void, ms: number) => { timers.set(++timerId, { at: now + ms, run: fn }); return timerId; },
    clearTimeout: (id: number) => timers.delete(id),
  }, { relative: true });
  const fetches = () => calls.filter((c) => c.url.includes('/fetch'));
  return { git, calls, fetches,
    advance: async (ms: number) => {
      now += ms;
      const due = [...timers].filter(([, t]) => t.at <= now);
      due.forEach(([id, t]) => { timers.delete(id); t.run(); }); await flush();
    },
  };
}

test('G-075: selecting repo B never shows repo A\'s status while B\'s read is pending', async () => {
  const { git, calls } = fixture();
  git.setStatus('A', st('a-branch'));
  void git.selectPrimary({ id: 'A', name: 'a' });
  await flush();
  assert.equal(git.primaryStatus.branch, 'a-branch');
  void git.selectPrimary({ id: 'B', name: 'b' });
  assert.equal(git.primaryStatus, null, 'no cached status for B: nothing, not A\'s');
  git.setStatus('C', st('c-branch'));
  void git.selectPrimary({ id: 'C', name: 'c' });
  assert.equal(git.primaryStatus.branch, 'c-branch', 'C\'s cached status at once');
  assert.ok(calls.some((c) => c.url === '/repos/B/status'));
});

test('a Changes refresh finishing after switching repos updates only its original repo', async () => {
  const { git, calls } = fixture();
  void git.selectPrimary({ id: 'A', name: 'a' });
  const refresh = git.refreshStatus('A', { force: true });
  git.setStatus('B', st('current'));
  void git.selectPrimary({ id: 'B', name: 'b' });
  calls.find(c => c.url === '/repos/A/status?fresh=true')!.result.resolve(st('refreshed'));
  await refresh;
  assert.equal(git.primaryStatus.branch, 'current');
  assert.equal(git.statusById.A.branch, 'refreshed');
  assert.deepEqual({ ...git.liveRev }, { A: 1 });
});

test('G-067: a status read that started before a stage response cannot overwrite it', async () => {
  const { git, calls } = fixture();
  git.setStatus('A', st('main', [{ path: 'f', kind: 'modified', staged: false }]));
  const read = git.refreshStatus('A', { force: true });
  const stage = git.stage('A', ['f']);
  calls.find((c) => c.url.includes('/stage'))!.result.resolve(st('main', [{ path: 'f', kind: 'modified', staged: true }]));
  await stage;
  // The old walk lands last, with the pre-click list.
  calls.find((c) => c.url.startsWith('/repos/A/status'))!.result.resolve(st('main', [{ path: 'f', kind: 'modified', staged: false }]));
  await read;
  assert.equal(git.statusById.A.changes[0].staged, true, 'the staged state survives');
  // A read that starts after the stage still applies.
  const later = git.refreshStatus('A', { force: true });
  calls.filter((c) => c.url.startsWith('/repos/A/status'))[1].result.resolve(st('main', []));
  await later;
  assert.equal(git.statusById.A.changes.length, 0);
});

test('G-074: a skipped background fetch (204) is not a finished fetch; the next tick asks again', async () => {
  const f = fixture();
  f.git.openRepoIds = ['A']; f.git.activeRepoId = 'A';
  f.git.setStatus('A', st('main'));
  f.git.startAutoFetch(); await f.advance(0);
  assert.equal(f.fetches().length, 1);
  assert.match(f.fetches()[0].url, /background=true/);
  f.fetches()[0].result.resolve(undefined); await f.advance(0);
  assert.equal(f.git.refsRev.A, undefined, 'no refs bump for a skip');
  await f.advance(5_000);
  assert.equal(f.fetches().length, 2, 'not counted as fresh: the next tick fetches again');
  f.git.stopAutoFetch();
});

test('G-074: a manual Fetch that joined a skipped background fetch asks again as manual', async () => {
  const f = fixture();
  f.git.openRepoIds = ['A']; f.git.activeRepoId = 'A';
  f.git.setStatus('A', st('main'));
  f.git.startAutoFetch(); await f.advance(0);
  const manual = f.git.fetchRepo('A');
  f.fetches()[0].result.resolve(undefined); await flush();
  assert.equal(f.fetches().length, 2);
  assert.doesNotMatch(f.fetches()[1].url, /background/);
  f.fetches()[1].result.resolve(st('main')); 
  assert.equal((await manual).branch, 'main');
  assert.equal(f.git.refsRev.A, 1);
  f.git.stopAutoFetch();
});

test('G-045: after refused credentials auto-fetch stops asking until a manual fetch', async () => {
  const f = fixture();
  f.git.openRepoIds = ['A']; f.git.activeRepoId = 'A';
  f.git.startAutoFetch(); await f.advance(0);
  f.fetches()[0].result.reject(new Error("authentication failed — check the repository's git account token")); await flush();
  assert.equal(f.git.fetchAuthRefused.A, true);
  for (let i = 0; i < 6; i++) await f.advance(5 * 60_000);
  assert.equal(f.fetches().length, 1, 'no further fetch POST in 30 minutes');
  const manual = f.git.fetchRepo('A');
  assert.equal(f.git.fetchAuthRefused.A, undefined, 'a manual fetch re-arms it');
  f.fetches()[1].result.resolve(st('main')); await manual; await flush();
  await f.advance(60_000);
  assert.equal(f.fetches().length, 3, 'auto-fetch runs again');
  f.git.stopAutoFetch();
});
