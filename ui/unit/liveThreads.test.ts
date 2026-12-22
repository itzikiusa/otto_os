// Threads and the counts around it follow what happens elsewhere, and catch up
// after the event socket was down (live updates, lane "threads").
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

const { mapLimit } = loadSource(new URL('../src/lib/poll.ts', import.meta.url), { './api/lane': {} });
const settle = async () => { for (let i = 0; i < 30; i++) await Promise.resolve(); };
const src = (p: string) => new URL(`../src/${p}`, import.meta.url);

/** Just enough of `appLive` to send an event or a resync by hand. */
function fakeLive() {
  const on: Array<[readonly string[], (ev: any) => void]> = [];
  const resyncs: Array<() => void> = [];
  const appLive = {
    on(types: readonly string[], fn: (ev: any) => void) { on.push([types, fn]); return () => {}; },
    onResync(fn: () => void) { resyncs.push(fn); return () => {}; },
    onConnection: () => () => {},
    connected: () => true,
  };
  return {
    module: { appLive, onLive: appLive.on },
    emit: (ev: { type: string; [k: string]: unknown }) => { for (const [types, fn] of on) if (types.includes(ev.type)) fn(ev); },
    resync: () => { for (const fn of resyncs) fn(); },
  };
}

// ---- a closed thread, changed elsewhere ------------------------------------

function threadsStore(get: (path: string) => Promise<unknown>) {
  const live = fakeLive();
  const { runtimeThreads } = loadSource(src('modules/threads/runtime/runtimeThreads.svelte.ts'), {
    '../../../lib/api/client': { api: { get } },
    '../../../lib/stores/runtimeDraftRecovery.svelte': { installRuntimeDraftRecovery: () => {} },
    '../../../lib/live': live.module,
    '../../../lib/router.svelte': { router: { module: 'threads' } },
    '../../../lib/stores/runtimeAttention.svelte': { noteRuntimeWaiting: () => {}, syncRuntimeWaiting: () => {} },
    '../../../lib/stores/uiControl.svelte': { uiControl: { addSource: () => {} } },
    '../threadsStore.svelte': { threads: { paneIds: [], focusedSessionId: null } },
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { forget: () => () => {} } },
    './childThreads': { inWatchedFamily: () => false, isEngineThread: () => false },
    '../../../lib/providers': { isRuntimeProvider: () => true, RUNTIME_PROVIDERS: ['claude', 'codex'] },
  });
  runtimeThreads.mount();
  const send = (event: Record<string, unknown>) => live.emit({ type: 'agent_runtime_event', event });
  return { runtimeThreads, send };
}
const closedRow = { id: 't', workspace_id: 'ws', title: 'Old', status: 'closed', last_sequence: 5, last_active_at: '2026-12-22T10:00:00Z', background_tasks: [], meta: {} };
const psUpdated = (sequence: number, status: string, title = 'Old') => ({
  type: 'provider_session.updated', session_id: 't', sequence, ts: '2026-12-22T10:01:00Z', provider_session: { status, title, background_tasks: [] },
});

test('a closed thread renamed elsewhere takes the name and stays closed', async () => {
  const gets: string[] = [];
  const { runtimeThreads, send } = threadsStore(async (p) => { gets.push(p); return closedRow; });
  runtimeThreads.byId = { t: closedRow };
  send(psUpdated(6, 'stopped', 'New name'));
  await settle();
  assert.equal(runtimeThreads.byId.t.title, 'New name');
  assert.equal(runtimeThreads.byId.t.status, 'closed');
  assert.deepEqual(gets, [], 'the event has it all');
  // A list read that started before the rename neither reopens nor renames it.
  runtimeThreads.put({ ...closedRow });
  assert.equal(runtimeThreads.byId.t.title, 'New name');
  assert.equal(runtimeThreads.byId.t.status, 'closed');
});

test('a closed thread opened or messaged elsewhere comes back, with one read', async () => {
  const reply = deferred<unknown>();
  const gets: string[] = [];
  const { runtimeThreads, send } = threadsStore((p) => { gets.push(p); return reply.promise; });
  runtimeThreads.byId = { t: closedRow };
  send(psUpdated(6, 'starting'));
  send(psUpdated(7, 'ready'));
  assert.deepEqual(gets, ['/runtime-sessions/t']);
  reply.resolve({ ...closedRow, status: 'starting', last_sequence: 6 });
  await settle();
  assert.equal(runtimeThreads.byId.t.status, 'idle', 'the newer event wins over the row that was read');
  assert.equal(runtimeThreads.liveById.t.status, 'idle');
  assert.equal(runtimeThreads.closedById.t, undefined, 'it left the closed list');
  // From here on it is a live row like any other.
  send(psUpdated(8, 'running'));
  assert.equal(runtimeThreads.byId.t.status, 'working');
});

// ---- "waiting on you" after a gap ------------------------------------------

function workSync(opts: {
  rows: () => unknown[]; one?: (id: string) => Promise<unknown>; runs?: () => Promise<unknown>; stored?: unknown[];
}): any {
  const gets: string[] = [];
  const cleared: string[] = [];
  const needsYou: Record<string, boolean> = {};
  const storage = new Map([['otto_runtime_waiting', JSON.stringify(opts.stored ?? [])]]);
  const cache = new Map();
  const imports = {
    'lib/api/client': { api: { bg: { get: async (p: string) => {
      gets.push(p);
      if (p === '/runtime-sessions') return opts.rows();
      if (p === '/personal-agents/runs/active') return opts.runs ? opts.runs() : [];
      return opts.one!(p.split('/').pop()!);
    } } } },
    'lib/storage': { lsGet: (k: string) => storage.get(k) ?? null, lsSet: (k: string, v: string) => { storage.set(k, v); } },
    'lib/stores/workspace.svelte': { ws: { needsYou, clearNeedsYou: (id: string) => { cleared.push(id); delete needsYou[id]; } } },
  };
  const load = (p: string) => loadSource(src(p), imports, { setTimeout: () => 1, clearTimeout() {} }, { relative: true }, cache);
  return {
    ...load('lib/stores/workResync.ts'),
    ...load('lib/stores/runtimeAttention.svelte.ts'),
    ...load('lib/stores/runtimeWorking.svelte.ts'),
    ...load('lib/stores/agentRunsWorking.svelte.ts'),
    gets, cleared, needsYou,
  };
}
const thread = (id: string, status: string, last_sequence = 5) => ({
  id, status, title: id, provider: 'claude', workspace_id: 'w1', cwd: '/tmp/x', last_active_at: '2026-12-22T10:00:00Z', last_sequence, meta: {}, background_tasks: [],
});
const waitingIds = (s: { runtimeWaiting: () => { id: string }[] }) => [...s.runtimeWaiting()].map((w) => w.id).sort();

test('the badge is right after a gap: a question that came, one answered elsewhere', async () => {
  const s = workSync({
    rows: () => [thread('asks', 'awaiting_permission'), thread('answered', 'idle')],
    stored: [{ id: 'answered', title: 'answered', at: 1 }],
  });
  s.needsYou.answered = true;
  await s.reloadThreadWork();
  assert.deepEqual(waitingIds(s), ['asks']);
  assert.deepEqual(s.cleared, ['answered'], 'the sticky flag goes too');
  assert.deepEqual(s.gets, ['/runtime-sessions'], 'one read');
});

test('a waiting thread the list leaves out is asked for by itself', async () => {
  const s = workSync({
    rows: () => [],
    one: async (id) => {
      if (id === 'gone') throw Object.assign(new Error('gone'), { status: 404 });
      if (id === 'offline') throw new Error('network');
      return thread(id, id === 'engine' ? 'awaiting_permission' : 'idle');
    },
    stored: ['engine', 'done', 'gone', 'offline'].map((id) => ({ id, title: '', at: 1 })),
  });
  await s.reloadThreadWork();
  assert.deepEqual(waitingIds(s), ['engine', 'offline'], 'a failed read keeps what was known');
});

test('a failed read of the list changes nothing', async () => {
  const s = workSync({ rows: () => { throw new Error('down'); }, stored: [{ id: 'a', title: 'a', at: 1 }] });
  await assert.rejects(s.reloadThreadWork());
  assert.deepEqual(waitingIds(s), ['a']);
});

test('an answer that arrives while the list is read wins', async () => {
  const s = workSync({ rows: () => [thread('a', 'awaiting_permission')], stored: [{ id: 'a', title: 'a', at: 1 }] });
  await s.reloadThreadWork();
  const reading = s.reloadThreadWork();
  s.runtimeWorking.applyEvent({ type: 'provider_session.updated', session_id: 'a', sequence: 9, ts: 'x', provider_session: { status: 'running', background_tasks: [] } });
  s.noteRuntimeWaiting('a', false);
  await reading;
  assert.deepEqual(waitingIds(s), []);
});

// ---- "N working" for personal agents ----------------------------------------

const count = (s: any) => new Set(Object.keys(s.agentRunsWorking.on).filter((k) => s.agentRunsWorking.on[k]).map((k) => k.split(' ')[0])).size;

test('personal agents already running are counted, and one that ended in a gap is not', async () => {
  let runs = [{ run_id: 'r1', agent_id: 'one', workspace_id: 'w1' }, { run_id: 'r2', agent_id: 'two', workspace_id: 'w1' }];
  const s = workSync({ rows: () => [], runs: async () => runs });
  await s.reloadAgentRuns();
  assert.equal(count(s), 2, 'running before this window opened');
  s.agentRunsWorking.set('two', true, 'chat');
  runs = [runs[0]];
  await s.reloadAgentRuns();
  assert.equal(count(s), 1);
});

test('a run that starts or ends while the runs are read keeps its event', async () => {
  const reply = deferred<unknown[]>();
  const s = workSync({ rows: () => [], runs: () => reply.promise });
  s.agentRunsWorking.set('ended', true);
  const reading = s.reloadAgentRuns();
  s.agentRunsWorking.set('ended', false);
  s.agentRunsWorking.set('started', true);
  reply.resolve([{ run_id: 'r', agent_id: 'ended', workspace_id: 'w1' }]);
  await reading;
  assert.equal(count(s), 1);
  assert.equal(s.agentRunsWorking.on['started run'], true);
});

test('a failed read keeps the count', async () => {
  const s = workSync({ rows: () => [], runs: async () => { throw new Error('down'); } });
  s.agentRunsWorking.set('one', true);
  await assert.rejects(s.reloadAgentRuns());
  assert.equal(count(s), 1);
});

// ---- the secret card ---------------------------------------------------------

function secrets() {
  const live = fakeLive();
  const gets: ReturnType<typeof deferred<any>>[] = [];
  const { secretRequests } = loadSource(src('lib/stores/secretRequests.svelte.ts'), {
    '../api/client': { api: { bg: { get: () => { const d = deferred<any>(); gets.push(d); return d.promise; } }, post: async () => ({}) } },
    '../live': live.module,
  }, { window: {} });
  return { store: secretRequests, gets, resync: live.resync };
}
const ask = (request_id: string, session_id: string) => ({ request_id, session_id, prompt: 'Token?' });

test('a secret asked for, or answered, while the socket was down', async () => {
  const s = secrets();
  s.resync();
  assert.equal(s.gets.length, 0, 'nothing is read before a thread needs it');
  void s.store.load();
  s.gets[0].resolve({ items: [ask('r1', 'a')] });
  await settle();
  s.resync();
  s.gets[1].resolve({ items: [ask('r2', 'b')] });
  await settle();
  assert.equal(s.store.bySession.a, undefined, 'answered elsewhere');
  assert.equal(s.store.bySession.b.request_id, 'r2');
  s.resync();
  s.gets[2].reject(new Error('down'));
  await settle();
  assert.equal(s.store.bySession.b.request_id, 'r2', 'a failed read keeps the card');
});

test('an event during the read is newer than the read', async () => {
  const s = secrets();
  void s.store.load();
  s.gets[0].resolve({ items: [ask('r1', 'a')] });
  await settle();
  s.resync();
  s.store.applyEvent({ type: 'secret_request_updated', pending: true, request_id: 'r3', session_id: 'c', prompt: 'Now' });
  s.store.applyEvent({ type: 'secret_request_updated', pending: false, request_id: 'r1', session_id: 'a' });
  s.gets[1].resolve({ items: [ask('r1', 'a')] });
  await settle();
  assert.equal(s.store.bySession.a, undefined);
  assert.equal(s.store.bySession.c.request_id, 'r3');
});

// ---- worktrees -----------------------------------------------------------------

function worktrees() {
  const live = fakeLive();
  const gets: ReturnType<typeof deferred<any>>[] = [];
  const lanes: string[] = [];
  const read = (lane: string) => () => { const d = deferred<any>(); gets.push(d); lanes.push(lane); return d.promise; };
  let shown = () => {};
  const document = { visibilityState: 'visible', addEventListener: (_: string, fn: () => void) => { shown = fn; } };
  let timer: (() => void) | null = null;
  const { worktreeProjects } = loadSource(src('modules/threads/worktreeProjects.svelte.ts'), {
    '../../lib/api/client': { api: { get: read('int'), bg: { get: read('bg') } } },
    '../../lib/live': live.module,
    '../../lib/poll': { mapLimit },
    '../../lib/storage': { lsGet: () => null, lsSet: () => {} },
  }, { window: {}, document, setTimeout: (fn: () => void) => { timer = fn; return 1; }, clearTimeout: () => { timer = null; } });
  const look = (state: string) => { document.visibilityState = state; shown(); };
  return { wp: worktreeProjects, gets, lanes, live, look, tick: () => { const f = timer; timer = null; f?.(); } };
}
const repo = { id: 'r1', path: '/w/harbor', name: 'harbor' };
const main = { path: '/w/harbor', branch: 'main', is_main: true, prunable: false };
const tree = (path: string, branch: string) => ({ path, branch, is_main: false, prunable: false });

test('a worktree made, switched or removed elsewhere is learned', async () => {
  const h = worktrees();
  h.live.emit({ type: 'repo_status_changed', repo_id: 'r1', refs: true });
  h.tick();
  assert.equal(h.gets.length, 0, 'no thread works in that repo');
  h.wp.ensure(repo);
  h.gets[0].resolve([main]);
  await settle();
  h.live.emit({ type: 'repo_status_changed', repo_id: 'r1', refs: false });
  h.tick();
  assert.equal(h.gets.length, 1, 'a saved file is not a worktree');
  h.live.emit({ type: 'repo_status_changed', repo_id: 'r1', refs: true });
  h.live.emit({ type: 'repo_status_changed', repo_id: 'r1', refs: true });
  h.tick();
  assert.equal(h.gets.length, 2, 'one read for the burst');
  h.gets[1].resolve([main, tree('/w/harbor-fix', 'fix')]);
  await settle();
  assert.equal(h.wp.of('/w/harbor-fix')?.branch, 'fix');
  h.live.resync();
  h.tick();
  h.gets[2].reject(new Error('down'));
  await settle();
  assert.equal(h.wp.of('/w/harbor-fix')?.branch, 'fix', 'a failed read keeps it');
  h.live.resync();
  h.tick();
  h.gets[3].resolve([main]);
  await settle();
  assert.equal(h.wp.of('/w/harbor-fix'), null);
});

test('a reconnect reads the worktrees of many repositories two at a time, in the background', async () => {
  const h = worktrees();
  for (const id of ['a', 'b', 'c', 'd', 'e']) h.wp.ensure({ id, path: `/w/${id}`, name: id });
  for (const g of h.gets) g.resolve([]);
  await settle();
  h.live.resync();
  h.tick();
  assert.equal(h.gets.length - 5, 2);
  h.gets[5].resolve([]);
  await settle();
  assert.equal(h.gets.length - 5, 3, 'the next one takes the free place');
  // Another reconnect meanwhile does not start a second set beside it.
  h.live.resync();
  h.tick();
  assert.equal(h.gets.length - 5, 3);
  for (let i = 6; i < h.gets.length; i++) { h.gets[i].resolve([]); await settle(); }
  assert.equal(h.gets.length - 5, 5 + 3, 'the three it had read before are read again');
  assert.deepEqual(new Set(h.lanes.slice(5)), new Set(['bg']));
});

test('a hidden window reads no worktrees until it is shown', async () => {
  const h = worktrees();
  h.wp.ensure(repo);
  h.gets[0].resolve([main]);
  await settle();
  h.look('hidden');
  h.live.resync();
  h.tick();
  assert.equal(h.gets.length, 1);
  h.look('visible');
  assert.equal(h.gets.length, 2);
  h.gets[1].resolve([main]);
  await settle();
  h.look('visible');
  assert.equal(h.gets.length, 2, 'nothing is owed');
});

test('a change that lands while the worktrees are read is read again', async () => {
  const h = worktrees();
  h.wp.ensure(repo);
  h.live.emit({ type: 'repo_status_changed', repo_id: 'r1', refs: true });
  h.tick();
  assert.equal(h.gets.length, 1);
  h.gets[0].resolve([main]);
  await settle();
  assert.equal(h.gets.length, 2);
  h.gets[1].resolve([main, tree('/w/harbor-new', 'new')]);
  await settle();
  assert.equal(h.wp.of('/w/harbor-new')?.branch, 'new');
});

test('a thread in a folder no repo explains asks once whether it is a new worktree', async () => {
  const h = worktrees();
  h.wp.ensure(repo);
  h.gets[0].resolve([main]);
  await settle();
  h.wp.unknown(['/elsewhere']);
  h.tick();
  assert.equal(h.gets.length, 1, 'the folders this window starts with are only noted');
  h.wp.unknown(['/w/harbor-new', '/elsewhere']);
  h.tick();
  assert.equal(h.gets.length, 2);
  h.gets[1].resolve([main, tree('/w/harbor-new', 'new')]);
  await settle();
  h.wp.unknown(['/w/harbor-new', '/elsewhere']);
  h.tick();
  assert.equal(h.gets.length, 2, 'the same folders are not asked about again');
});

// ---- pull requests ---------------------------------------------------------------

test('the list re-reads the pages it shows, in order, without a duplicate', async () => {
  const { rereadPages } = loadSource(src('modules/threads/prRefresh.ts'), {});
  const pr = (number: number) => ({ number });
  const shown = { items: [pr(3), pr(2), pr(1)], page: 2, has_more: true };
  const asked: number[] = [];
  const pages: Record<number, unknown> = { 1: { items: [pr(3), pr(2)], has_more: true }, 2: { items: [pr(2), pr(1)], has_more: true } };
  const got = await rereadPages(async (n: number) => { asked.push(n); return pages[n]; }, shown, new AbortController().signal);
  assert.deepEqual(asked, [1, 2]);
  assert.deepEqual([...got.items].map((p: { number: number }) => p.number), [3, 2, 1]);
  assert.deepEqual([got.page, got.has_more], [2, true]);
  // The list got shorter meanwhile.
  asked.length = 0;
  pages[1] = { items: [pr(3)], has_more: false };
  const short = await rereadPages(async (n: number) => { asked.push(n); return pages[n]; }, shown, new AbortController().signal);
  assert.deepEqual(asked, [1]);
  assert.deepEqual([short.items.length, short.page, short.has_more], [1, 1, false]);
});

function prStore(list: () => Promise<unknown>) {
  const { branchPrs } = loadSource(src('lib/stores/branchPrs.svelte.ts'), {
    '../api/client': { api: { get: async () => [] } },
    '../api/git': { gitApi: { prs: { list } } },
    '../gitNextStep': { forgeLabel: () => 'GitHub' },
    '../resourceSync': { syncResource: () => {} },
  }, { queueMicrotask, setTimeout: () => 1 });
  return branchPrs;
}

test('a branch PR is re-read in place: opened, changed, gone, and kept on an error', async () => {
  const r = { id: 'r1', provider: 'github', git_account_id: 'acc' };
  let reply: () => Promise<unknown> = async () => ({ items: [], has_more: false });
  const prs = prStore(() => reply());
  await prs.refresh(r, 'feat');
  assert.equal(prs.prFor(r, 'feat'), null);
  reply = async () => ({ items: [{ number: 7, source_branch: 'feat', title: 'A' }], has_more: false });
  const slow = prs.refresh(r, 'feat');
  assert.equal(prs.checked(r, 'feat'), true, 'no "checking" state meanwhile');
  await slow;
  assert.equal(prs.prFor(r, 'feat').title, 'A');
  reply = async () => { throw new Error('down'); };
  await assert.rejects(prs.refresh(r, 'feat'));
  assert.equal(prs.prFor(r, 'feat').title, 'A');
  prs.put(r, 'feat', { number: 7, source_branch: 'feat', title: 'B', state: 'open' });
  assert.equal(prs.prFor(r, 'feat').title, 'B');
  prs.put(r, 'feat', { number: 7, source_branch: 'feat', title: 'B', state: 'merged' });
  assert.equal(prs.prFor(r, 'feat'), null, 'only an open one is the branch\'s PR');
});
