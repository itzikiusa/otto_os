import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

// The Git store's repositories stay true without a reload: lists follow every
// workspace, a removed repository leaves, a lost socket or a lapsed watcher
// owes every held repo a re-read, and side lists know when to look again.

const src = (p: string): URL => new URL(`../src/${p}`, import.meta.url);
const flush = async () => { for (let i = 0; i < 40; i++) await Promise.resolve(); };
const status = (branch: string, changes: unknown[] = []) => ({ branch, upstream: null, ahead: 0, behind: 0, changes });
const ids = (git: { allRepos: { id: string }[] }): string[] => Array.from(git.allRepos, (r) => r.id);
const row = (id: string, workspace_id = 'w1', name = id) => ({ id, name, path: `/src/${id}`, workspace_id, remote_url: null, provider: null, git_account_id: null });

class ApiError extends Error {
  status: number;
  constructor(s: number) { super(`HTTP ${s}`); this.status = s; }
}

function fixture(hash = '#/git') {
  let now = 1_000_000_000;
  let timerId = 0;
  const timers = new Map<number, { at: number; run: () => void }>();
  const listeners = new Map<string, Set<() => void>>();
  const document = {
    hidden: false,
    get visibilityState() { return this.hidden ? 'hidden' : 'visible'; },
    hasFocus: () => true,
    addEventListener: (t: string, fn: () => void) => { (listeners.get(t) ?? listeners.set(t, new Set()).get(t)!).add(fn); },
    removeEventListener: (t: string, fn: () => void) => { listeners.get(t)?.delete(fn); },
  };
  const globals = {
    document,
    window: {},
    location: { hash },
    Date: class extends Date { static now() { return now; } },
    Math: Object.assign(Object.create(Math), { random: () => 0.5 }),
    setTimeout: (fn: () => void, ms = 0) => { timers.set(++timerId, { at: now + ms, run: fn }); return timerId; },
    clearTimeout: (id: number) => { timers.delete(id); },
  };
  /** URL → answer; a function may throw. Every GET is logged. */
  const routes: Record<string, unknown> = {};
  const gets: string[] = [];
  const get = async (url: string) => {
    gets.push(url);
    const hit = url in routes ? routes[url] : /\/status(\?|$)/.test(url) ? status('main') : new ApiError(500);
    const v = typeof hit === 'function' ? await (hit as () => unknown)() : hit;
    if (v instanceof Error) throw v;
    return v;
  };
  const toasts: string[] = [];
  const cache = new Map();
  const imports: Record<string, unknown> = {
    'lib/api/client': { api: { get, bg: { get } }, ApiError, getToken: () => 't' },
    'lib/loadError': { loadErrorText: (e: unknown) => String(e) },
    'lib/stores/workspace.svelte': { ws: { currentId: 'w1', workspaceById: new Map(), listSettled: true } },
    'lib/stores/sessionScope': { SCRATCH_WORKSPACE_ID: 'scratch' },
    'lib/toast.svelte': { toasts: { info: (title: string) => toasts.push(title) } },
  };
  const poll = loadSource(src('lib/poll.ts'), { './api/lane': { inLane: (_l: string, fn: () => unknown) => fn(), tagSignal() {} } }, globals);
  imports['../poll'] = poll;
  const live = loadSource(src('lib/live.ts'), { './poll': poll }, globals);
  const appLive = live.appLive;
  const sync = loadSource(src('lib/resourceSync.ts'), { './live': live, './api/origin': { CLIENT_ORIGIN: 'me' }, './api/lane': { inLane: (_l: string, fn: () => unknown) => fn() } }, globals);
  Object.assign(imports, { './live': live, './resourceSync': sync, '../api/client': imports['lib/api/client'], '../loadError': imports['lib/loadError'] });
  const shell = loadSource(src('lib/resourceSyncShell.ts'), imports, globals, { relative: true }, cache);
  const { git } = loadSource(src('lib/stores/git.svelte.ts'), imports, globals, { relative: true }, cache);
  const advance = async (ms: number) => {
    const end = now + ms;
    for (;;) {
      const due = [...timers].filter(([, t]) => t.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      now = Math.max(now, due[1].at);
      timers.delete(due[0]);
      due[1].run();
      await flush();
    }
    now = end;
    await flush();
  };
  const show = async (hidden: boolean) => { document.hidden = hidden; for (const fn of [...(listeners.get('visibilitychange') ?? [])]) fn(); await flush(); };
  const statusReads = (id: string) => gets.filter((u) => u.startsWith(`/repos/${id}/status`)).length;
  return { git, shell, appLive, routes, gets, toasts, advance, show, statusReads };
}

test('G1: with every workspace listed, a repo cue from another workspace re-reads the list', async () => {
  const f = fixture();
  f.routes['/git/repos'] = [row('r1')];
  await f.git.loadAllRepos();
  f.shell.startShellResourceSync();
  f.routes['/git/repos'] = [row('r1'), row('r2', 'w2')];
  f.appLive.dispatch({ type: 'resource_changed', kind: 'repo', op: 'created', workspace_id: 'w2' });
  await f.advance(300);
  assert.deepEqual(ids(f.git), ['r1', 'r2']);
});

test('G1: without that list, another workspace costs nothing', async () => {
  const f = fixture('#/agents');
  f.shell.startShellResourceSync();
  f.appLive.dispatch({ type: 'resource_changed', kind: 'repo', op: 'created', workspace_id: 'w2' });
  await f.advance(3000);
  assert.deepEqual(f.gets, []);
});

test('G2: a repo removed elsewhere closes its tab, once, with a notice', async () => {
  const f = fixture();
  f.routes['/git/repos'] = [row('r1'), row('r2')];
  await f.git.loadAllRepos();
  f.git.openRepoIds = ['r1', 'r2'];
  f.git.activeRepoId = 'r2';
  f.git.setStatus('r2', status('main'));
  f.git.primary = f.git.allRepos[1];
  f.routes['/git/repos'] = [row('r1')];
  f.routes['/repos/r2/status'] = new ApiError(404);
  await f.shell.refreshRepos();
  assert.deepEqual([...f.git.openRepoIds], ['r1']);
  assert.deepEqual(ids(f.git), ['r1']);
  assert.equal(f.git.activeRepoId, 'r1');
  assert.equal(f.git.primary?.id, 'r1', 'the status bar leaves the removed repo too');
  assert.equal(f.git.statusById.r2, undefined);
  assert.equal(f.git.lastClosedRepoTab, null, 'nothing to reopen');
  assert.deepEqual(f.toasts, ['Repository removed']);
  await f.shell.refreshRepos();
  assert.equal(f.toasts.length, 1);
});

test('G2: an open repo the list only leaves out (its folder is gone) stays open', async () => {
  const f = fixture();
  f.routes['/git/repos'] = [row('r1'), row('r2')];
  await f.git.loadAllRepos();
  f.git.openRepoIds = ['r1', 'r2'];
  f.routes['/git/repos'] = [row('r1')];
  f.routes['/repos/r2/status'] = new ApiError(502);
  await f.shell.refreshRepos();
  assert.deepEqual([...f.git.openRepoIds], ['r1', 'r2']);
  assert.deepEqual(f.toasts, []);
});

test('a re-read list keeps the unchanged rows, so an open repo page is not reset', async () => {
  const f = fixture();
  f.routes['/git/repos'] = [row('r1'), row('r2')];
  f.routes['/workspaces/w1/repos'] = [row('r1'), row('r2')];
  await f.git.loadAllRepos();
  await f.git.loadRepos('w1');
  const [all, r1, here] = [f.git.allRepos, f.git.allRepos[0], f.git.repos];
  f.routes['/git/repos'] = [row('r1'), row('r2')];
  f.routes['/workspaces/w1/repos'] = [row('r1'), row('r2')];
  await f.shell.refreshRepos();
  assert.equal(f.git.allRepos, all, 'same rows, same list');
  assert.equal(f.git.repos, here);
  f.routes['/git/repos'] = [row('r1'), row('r2', 'w1', 'renamed'), row('r3')];
  await f.shell.refreshRepos();
  assert.equal(f.git.allRepos[0], r1);
  assert.equal(f.git.allRepos[1].name, 'renamed');
  assert.equal(f.git.allRepos.length, 3);
});

test('G10: after a lost socket the shown repos re-read status, refs and side lists; the rest wait', async () => {
  const f = fixture();
  f.shell.startShellResourceSync();
  f.git.openRepoIds = ['r1', 'r2'];
  f.git.activeRepoId = 'r2';
  for (const id of ['r1', 'r2', 'other']) f.git.setStatus(id, status('old'));
  f.appLive.resync();
  await f.advance(10);
  const reads = f.gets.filter((u) => /status/.test(u));
  assert.deepEqual(reads, ['/repos/r2/status', '/repos/r1/status'], 'the open tab first');
  assert.equal(f.git.statusById.r1.branch, 'main');
  assert.equal(f.git.refsRev.r1, 1);
  assert.equal(f.git.sideRev.r1, 1);
  assert.equal(f.git.isLiveDirty('other'), true);
});

test('G10: a reconnect while the window is hidden reads once it is shown', async () => {
  const f = fixture();
  f.shell.startShellResourceSync();
  f.git.openRepoIds = ['r1'];
  f.git.setStatus('r1', status('old'));
  await f.show(true);
  f.appLive.resync();
  f.appLive.resync();
  await f.advance(1000);
  assert.equal(f.statusReads('r1'), 0);
  await f.show(false);
  assert.equal(f.statusReads('r1'), 1);
});

test('G5 / branch labels: a list showing a repo reads it once and follows it off the Git page', async () => {
  const f = fixture('#/agents');
  const off = f.git.subscribeRepo('r1', true);
  const off2 = f.git.subscribeRepo('r1', true);
  await flush();
  assert.equal(f.statusReads('r1'), 1, 'one read for any number of rows');
  f.routes['/repos/r1/status'] = status('probe');
  f.git.applyRepoChanged('r1', undefined, true);
  await f.advance(300);
  assert.equal(f.git.statusById.r1.branch, 'probe');
  off();
  off2();
  // Nobody shows it now: the change is owed, not read, and paid on return.
  f.routes['/repos/r1/status'] = status('later');
  f.git.applyRepoChanged('r1', undefined, true);
  await f.advance(1000);
  assert.equal(f.git.statusById.r1.branch, 'probe');
  f.git.subscribeRepo('r1', true);
  await flush();
  assert.equal(f.git.statusById.r1.branch, 'later');
});

test('many rows appearing at once read two statuses at a time', async () => {
  const f = fixture('#/agents');
  const gates = new Map<string, ReturnType<typeof deferred<unknown>>>();
  for (let i = 0; i < 6; i++) f.routes[`/repos/r${i}/status`] = () => { const d = deferred<unknown>(); gates.set(`r${i}`, d); return d.promise; };
  for (let i = 0; i < 6; i++) f.git.subscribeRepo(`r${i}`, true);
  await flush();
  assert.equal(gates.size, 2);
  gates.get('r0')!.resolve(status('main'));
  await flush();
  assert.equal(gates.size, 3);
});

test('G4: a quiet open tab is asked about often enough to keep its watcher; a hidden window asks nothing', async () => {
  const f = fixture();
  f.git.openRepoIds = ['r1', 'r2'];
  f.git.activeRepoId = 'r1';
  for (const id of ['r1', 'r2']) f.git.setStatus(id, status('main'));
  const leave = f.git.enterLiveSurface();
  await f.advance(14 * 60_000);
  assert.ok(f.statusReads('r2') >= 1, 'asked before the 15 minute limit');
  assert.ok(f.statusReads('r2') <= 3, 'and rarely');
  assert.equal(f.git.refsRev.r2 ?? 0, 0, 'a keep-alive is only a status read');
  const before = f.gets.length;
  await f.show(true);
  await f.advance(60 * 60_000);
  assert.equal(f.gets.length, before);
  // Back after an hour: the watcher is gone, so anything may have changed.
  await f.show(false);
  await f.advance(1000);
  assert.equal(f.git.refsRev.r2, 1);
  leave();
});

test('G6 / G7 / G8: side lists are told to re-read on moved refs and .gitmodules, not on edits', async () => {
  const f = fixture();
  f.git.openRepoIds = ['r1'];
  f.git.setStatus('r1', status('main'));
  f.git.applyRepoChanged('r1', ['src/a.ts'], false);
  await f.advance(300);
  f.git.applyRepoChanged('r1', undefined, false); // a stage
  await f.advance(300);
  assert.equal(f.git.sideRev.r1 ?? 0, 0);
  f.git.applyRepoChanged('r1', [], true); // stash / worktree / remote
  await f.advance(300);
  assert.equal(f.git.sideRev.r1, 1);
  // `git submodule add` stages .gitmodules: the event names no path.
  f.routes['/repos/r1/status'] = status('main', [{ path: '.gitmodules', kind: 'added', staged: true }]);
  f.git.applyRepoChanged('r1', undefined, false);
  await f.advance(300);
  assert.equal(f.git.sideRev.r1, 2);
  f.git.applyRepoChanged('r1', ['.gitmodules'], false);
  await f.advance(300);
  assert.equal(f.git.sideRev.r1, 3);
});
