import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as livePaths from '../src/lib/gitLivePaths.ts';
import * as latest from '../src/lib/latest.ts';

const status = { branch: 'main', upstream: 'origin/main', ahead: 0, behind: 0, changes: [] };
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
function fixture() {
  let now = 1_000_000;
  let focused = true;
  const document = { hidden: false, hasFocus: () => focused, addEventListener() {}, removeEventListener() {} };
  const timers = new Map<number, { at: number; run: () => void }>();
  let timerId = 0;
  const calls: { id: string; result: ReturnType<typeof deferred<typeof status>> }[] = [];
  // The store's typed client (lib/api/git.ts) runs for real over the same
  // transport stub: `relative` loads it, `lib/api/client` is its import.
  const imports: Record<string, unknown> = {
    '../api/client': { api: {
      // A repo's arrival also reads its overview (lib/api/gitOverview.ts): left
      // pending here; no other read is served by this stub.
      get: (url: string) => (url.endsWith('/overview') ? new Promise(() => {}) : Promise.reject(new Error(`no GET ${url} in this fixture`))),
      post: (url: string) => {
        const result = deferred<typeof status>();
        calls.push({ id: url.split('/')[2], result });
        return result.promise;
      },
    } },
    '../loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
    '../gitLivePaths': livePaths, '../latest': latest,
  };
  imports['lib/api/client'] = imports['../api/client'];
  const { git } = loadSource(new URL('../src/lib/stores/git.svelte.ts', import.meta.url), imports, {
    document, Date: { now: () => now },
    setTimeout: (fn: () => void, ms: number) => { timers.set(++timerId, { at: now + ms, run: fn }); return timerId; },
    clearTimeout: (id: number) => timers.delete(id),
  }, { relative: true });
  return { git, calls, document, timers,
    focus: (value: boolean) => { focused = value; },
    advance: async (ms: number) => {
      now += ms;
      const pending = [...timers].filter(([, timer]) => timer.at <= now);
      pending.forEach(([id, timer]) => { timers.delete(id); timer.run(); }); await flush();
    },
  };
}

test('open tabs fetch immediately, selected first, with at most two requests', async () => {
  const f = fixture();
  f.git.openRepoIds = ['one', 'two', 'three']; f.git.activeRepoId = 'three';
  f.git.startAutoFetch(); await f.advance(0);
  assert.deepEqual(f.calls.map((c) => c.id), ['three', 'one']);
  f.calls[0].result.resolve(status); await flush();
  assert.deepEqual(f.calls.map((c) => c.id), ['three', 'one', 'two']);
  f.calls[1].result.resolve(status); f.calls[2].result.resolve(status); await flush();
  assert.equal(f.git.refsRev.three, 1);
  await f.advance(30_000);
  assert.equal(f.calls.length, 3, 'the selected repo refetches every 60 s, not 30 s');
  await f.advance(30_000);
  assert.deepEqual(f.calls.map((c) => c.id), ['three', 'one', 'two', 'three']);
  f.calls[3].result.resolve(status); await flush();
  await f.advance(90_000);
  assert.equal(f.calls.length, 6);
  f.git.stopAutoFetch();
});

test('manual fetch joins background request and always invalidates unchanged refs', async () => {
  const f = fixture(); f.git.openRepoIds = ['one']; f.git.activeRepoId = 'one';
  f.git.setStatus('one', status);
  f.git.startAutoFetch(); await f.advance(0);
  const manual = f.git.fetchRepo('one');
  assert.equal(f.calls.length, 1);
  f.calls[0].result.resolve(status); await manual; await flush();
  assert.equal(f.git.refsRev.one, 1);
  f.git.requestAutoFetch(); await f.advance(0);
  assert.equal(f.calls.length, 1);
  f.git.stopAutoFetch();
});

test('hidden or unfocused windows defer fetches; closed tabs never start queued work', async () => {
  const f = fixture(); f.git.openRepoIds = ['one', 'two', 'three'];
  f.document.hidden = true; f.git.startAutoFetch(); await f.advance(0);
  assert.equal(f.calls.length, 0);
  f.document.hidden = false; f.focus(false); f.git.requestAutoFetch(); await f.advance(0);
  assert.equal(f.calls.length, 0);
  f.focus(true); f.git.requestAutoFetch(); await f.advance(0);
  assert.equal(f.calls.length, 2);
  f.git.closeRepoTab('three'); f.calls[0].result.resolve(status); f.calls[1].result.resolve(status); await flush();
  assert.equal(f.calls.length, 2);
  f.git.stopAutoFetch();
});

test('failure backs off despite focus events; manual retry surfaces errors and clears backoff on success', async () => {
  const f = fixture(); f.git.openRepoIds = ['one']; f.git.activeRepoId = 'one';
  f.git.startAutoFetch(); await f.advance(0);
  f.calls[0].result.reject(new Error('offline')); await flush();
  await f.advance(30_000); f.git.requestAutoFetch(); await f.advance(0);
  assert.equal(f.calls.length, 1);
  const failure = f.git.fetchRepo('one');
  f.calls[1].result.reject(new Error('auth failed'));
  await assert.rejects(failure, /auth failed/); await flush();
  const manual = f.git.fetchRepo('one'); f.calls[2].result.resolve(status); await manual; await flush();
  await f.advance(60_000);
  assert.equal(f.calls.length, 4);
  f.git.setAutoFetch(false); f.calls[3].result.resolve(status); await flush();
  await f.advance(600_000); assert.equal(f.calls.length, 4);
  f.git.stopAutoFetch();
});


test('restart during an in-flight round does not overlap or revive the stopped timer', async () => {
  const f = fixture(); f.git.openRepoIds = ['one']; f.git.activeRepoId = 'one';
  f.git.startAutoFetch(); await f.advance(0);
  f.git.stopAutoFetch(); f.git.startAutoFetch(); await f.advance(0);
  assert.equal(f.calls.length, 1);
  f.calls[0].result.resolve(status); await flush();
  assert.equal(f.timers.size, 1);
  await f.advance(60_000);
  assert.equal(f.calls.length, 2);
  f.git.stopAutoFetch(); f.calls[1].result.resolve(status); await flush();
  assert.equal(f.timers.size, 0);
});

test('manual requests share the global two-request limit', async () => {
  const f = fixture();
  const first = f.git.fetchRepo('one');
  const second = f.git.fetchRepo('two');
  const third = f.git.fetchRepo('three');
  assert.equal(f.calls.length, 2);
  f.calls[0].result.resolve(status); await first; await flush();
  assert.equal(f.calls.length, 3);
  f.calls[1].result.resolve(status); f.calls[2].result.resolve(status);
  await Promise.all([second, third]);
});

test('a failed tab bootstrap can retry when the Git page opens later', async () => {
  const f = fixture(); let loads = 0; let restores = 0;
  f.git.loadAllRepos = async () => { f.git.allReposLoaded = ++loads > 1; };
  f.git.restoreOpenTabs = () => { restores++; };
  await f.git.initializeOpenTabs();
  await f.git.initializeOpenTabs();
  assert.equal(loads, 2);
  assert.equal(restores, 1);
  await f.git.initializeOpenTabs();
  assert.equal(loads, 2);
});

test('background fetch queued behind manual work rechecks close, stop, hidden and pause before starting', async () => {
  for (const cancel of ['close', 'stop', 'hide', 'pause']) {
    const f = fixture();
    const first = f.git.fetchRepo('manual-one'); const second = f.git.fetchRepo('manual-two');
    f.git.openRepoIds = ['queued']; f.git.startAutoFetch(); await f.advance(0);
    if (cancel === 'close') f.git.closeRepoTab('queued');
    if (cancel === 'stop') f.git.stopAutoFetch();
    if (cancel === 'hide') f.document.hidden = true;
    if (cancel === 'pause') f.git.setAutoFetch(false);
    f.calls[0].result.resolve(status); await first; await flush();
    assert.equal(f.calls.length, 2, cancel);
    f.calls[1].result.resolve(status); await second; f.git.stopAutoFetch();
  }
});

test('manual caller promotes a queued background fetch and retains its request after tab closure', async () => {
  const f = fixture();
  const first = f.git.fetchRepo('manual-one'); const second = f.git.fetchRepo('manual-two');
  f.git.openRepoIds = ['queued']; f.git.startAutoFetch(); await f.advance(0);
  const explicit = f.git.fetchRepo('queued');
  f.git.closeRepoTab('queued'); f.git.stopAutoFetch();
  f.calls[0].result.resolve(status); await first; await flush();
  assert.deepEqual(f.calls.map((c) => c.id), ['manual-one', 'manual-two', 'queued']);
  f.calls[1].result.resolve(status); f.calls[2].result.resolve(status);
  await Promise.all([second, explicit]);
});

test('background tabs unused for 15 minutes stop fetching; the selected tab and a reactivated tab continue', async () => {
  const f = fixture(); f.git.openRepoIds = ['one', 'two']; f.git.activeRepoId = 'one';
  f.git.startAutoFetch(); await f.advance(0);
  f.calls[0].result.resolve(status); f.calls[1].result.resolve(status); await flush();
  await f.advance(16 * 60_000);
  assert.deepEqual(f.calls.slice(2).map((c) => c.id), ['one'], 'idle background tab is skipped');
  f.calls[2].result.resolve(status); await flush();
  f.git.activateRepoTab('two'); await f.advance(0);
  assert.deepEqual(f.calls.slice(3).map((c) => c.id), ['two']);
  f.calls[3].result.resolve(status); await flush();
  f.git.stopAutoFetch();
});

// Regression (2026-11-03): the user's window had auto-fetch persisted as
// paused (one click on the tab strip's icon toggle), so opening Git showed
// whatever the last manual fetch left. Paused still fetches the selected repo
// ONCE on arrival (throttled to the active cadence); it only stops the rounds.
test('paused auto-fetch still fetches the selected repo once when Git or a repo opens', async () => {
  const f = fixture(); f.git.openRepoIds = ['one', 'two']; f.git.activeRepoId = 'one';
  f.git.setAutoFetch(false);
  f.git.startAutoFetch(); await f.advance(0);
  assert.deepEqual(f.calls.map((c) => c.id), ['one'], 'opening the Git page fetches the selected repo');
  f.calls[0].result.resolve(status); await flush();
  await f.advance(10 * 60_000);
  assert.equal(f.calls.length, 1, 'no periodic rounds while paused');
  f.git.activateRepoTab('two'); await flush();
  assert.deepEqual(f.calls.map((c) => c.id), ['one', 'two'], 'activating a repo fetches it');
  f.calls[1].result.resolve(status); await flush();
  f.git.activateRepoTab('one'); f.git.activateRepoTab('two'); await flush();
  assert.equal(f.calls.length, 3, 'a repo fetched within the last minute is not fetched again');
  f.calls[2].result.resolve(status); await flush();
  f.git.stopAutoFetch(); f.git.openRepoTab('three'); await flush();
  assert.equal(f.calls.length, 3, 'nothing fetches while the Git page is not showing');
});

// A fetch / commit / branch move made OUTSIDE Otto (a terminal, an agent's
// session, another git client fetching on its own timer) reaches the client
// only as a live `repo_status_changed`: a ref change (paths `[]` = remote refs
// or tags only, `null` = HEAD / branch refs / unknown) must re-sync the graph,
// not just the status.
test('a live ref change bumps refsRev; a worktree-file change does not', async () => {
  const f = fixture(); f.git.openRepoIds = ['one'];
  const leave = f.git.enterLiveSurface();
  f.git.applyRepoChanged('one', ['src/a.ts']); await f.advance(300);
  assert.equal(f.git.refsRev.one ?? 0, 0);
  f.git.applyRepoChanged('one', []); await f.advance(300);
  assert.equal(f.git.refsRev.one, 1, 'remote refs moved (another client fetched)');
  f.git.applyRepoChanged('one', null); await f.advance(300);
  assert.equal(f.git.refsRev.one, 2, 'HEAD / branch refs may have moved');
  leave();
});
