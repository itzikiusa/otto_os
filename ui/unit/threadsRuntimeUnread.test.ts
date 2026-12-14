// A runtime thread that finishes a turn while nobody looks gets the sidebar's
// unread dot; one on screen (focused in Threads, or shown by an embed) does
// not. An embed reads only its own row.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function load(router: { module?: string; parts?: string[] }, threads: { focusedSessionId?: string | null; paneIds?: string[] }, get = async (_p: string): Promise<unknown> => []) {
  const gets: string[] = [];
  const waiting = new Set<string>();
  const { runtimeThreads } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), {
    '../../../lib/api/client': { api: { get: (p: string) => { gets.push(p); return get(p); } } },
    '../../../lib/stores/runtimeDraftRecovery.svelte': { installRuntimeDraftRecovery: () => {} },
    '../../../lib/live': { onLive: () => () => {}, appLive: { onResync: () => () => {} } }, '../../../lib/router.svelte': { router },
    '../../../lib/stores/runtimeAttention.svelte': {
      noteRuntimeWaiting: (id: string, pending: boolean) => pending ? waiting.add(id) : waiting.delete(id),
      syncRuntimeWaiting: (rows: { id: string }[]) => { waiting.clear(); for (const row of rows) waiting.add(row.id); },
    },
    '../../../lib/stores/uiControl.svelte': { uiControl: { addSource: () => {} } },
    '../threadsStore.svelte': { threads }, '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { forget: () => () => {} } },
    './childThreads': { inWatchedFamily: () => false, isEngineThread: () => false },
    '../../../lib/providers': { isRuntimeProvider: (p: string) => ['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'pi'].includes(p), RUNTIME_PROVIDERS: ['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'pi'] },
  });
  return { runtimeThreads, gets, waiting };
}

const row = { id: 'A', workspace_id: 'ws', status: 'idle', title: 'A', last_active_at: '2026-11-12T10:00:00Z' };
const done = (id: string, status = 'completed') => ({ session_id: id, sequence: 9, ts: 'now', type: 'turn.terminal', turn_id: 't', status });

test('switching accounts clears cached threads and ignores pending lists, reads and errors', async () => {
  for (const fail of [false, true]) {
    let release!: () => void;
    const gate = new Promise<void>(resolve => { release = resolve; });
    const previous = { ...row, status: 'awaiting_permission' };
    const current = { ...row, id: 'B', workspace_id: 'new' };
    let switched = false;
    const { runtimeThreads, waiting } = load({}, {}, async path => {
      if (switched) return [current];
      await gate;
      if (fail) throw Object.assign(new Error('Old request failed'), { status: 404 });
      return path.endsWith('/A') ? previous : [previous];
    });
    runtimeThreads.byId = { A: previous };
    waiting.add('A');
    const oldLists = [runtimeThreads.load('ws'), runtimeThreads.loadAll({ workspaces: ['ws'] })];
    const oldRead = assert.rejects(runtimeThreads.loadOne('A'), /account changed/);
    switched = true;
    runtimeThreads.resetIdentity();
    assert.equal(runtimeThreads.get('A'), null);
    assert.equal(waiting.size, 0);
    await runtimeThreads.loadAll({ workspaces: ['new'] });
    release();
    await Promise.all([...oldLists, oldRead]);
    assert.deepEqual(Object.keys(runtimeThreads.byId), ['B']);
    assert.equal(runtimeThreads.loaded.new, true);
    assert.equal(runtimeThreads.loaded.ws, undefined);
    assert.equal(runtimeThreads.loadErrors.ws, undefined);
    assert.equal(runtimeThreads.removed('A'), false);
    assert.equal(waiting.has('A'), false);
  }
});

test('a finished turn off screen is unread until marked read', () => {
  const { runtimeThreads } = load({ module: 'agents' }, { focusedSessionId: 'A' });
  runtimeThreads.byId = { A: row };
  runtimeThreads.onEvent(done('A'));
  assert.equal(runtimeThreads.unread.A, true);
  runtimeThreads.markRead('A');
  assert.equal(runtimeThreads.unread.A, undefined);
  // A turn the person stopped is not news.
  runtimeThreads.onEvent(done('A', 'interrupted'));
  assert.equal(runtimeThreads.unread.A, undefined);
});

test('focused in Threads, or shown by an embed, a finished turn is seen', () => {
  const { runtimeThreads } = load({ module: 'threads' }, { focusedSessionId: 'A' });
  runtimeThreads.byId = { A: row, B: { ...row, id: 'B' } };
  runtimeThreads.onEvent(done('A'));
  assert.equal(runtimeThreads.unread.A, undefined);
  const release = runtimeThreads.watch('B');
  runtimeThreads.onEvent(done('B'));
  assert.equal(runtimeThreads.unread.B, undefined);
  release();
  runtimeThreads.onEvent(done('B'));
  assert.equal(runtimeThreads.unread.B, true);
});

test('an embed loads its own row by id, not the workspace list', async () => {
  const { runtimeThreads, gets } = load({}, {}, async () => row);
  await runtimeThreads.loadOne('A');
  assert.deepEqual(gets, ['/runtime-sessions/A']);
  assert.equal(runtimeThreads.byId.A.id, 'A');
});

test('two panes mounting at once share one row read; peers read once per moment when asked to', async () => {
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const { runtimeThreads, gets } = load({}, {}, async (p) => { await gate; return p.endsWith('/peers') ? [] : row; });
  const a = runtimeThreads.loadOne('A');
  const b = runtimeThreads.loadOne('A');
  release();
  await Promise.all([a, b]);
  assert.deepEqual(gets, ['/runtime-sessions/A']);
  await runtimeThreads.loadLinked('A', 2000);
  await runtimeThreads.loadLinked('A', 2000);
  assert.deepEqual(gets, ['/runtime-sessions/A', '/runtime-sessions/A/peers']);
  await runtimeThreads.loadLinked('A');
  assert.equal(gets.length, 3, 'an explicit read still reads');
});


test('a workspace refresh at the 500-row cutoff retains an older open pane and routed thread', async () => {
  const latest = Array.from({ length: 500 }, (_, i) => ({ ...row, id: 'latest-' + i }));
  const { runtimeThreads } = load({ module: 'threads', parts: ['threads', 'B'] }, { paneIds: ['A'] }, async () => latest);
  runtimeThreads.byId = { A: row, B: { ...row, id: 'B' }, C: { ...row, id: 'C' } };
  await runtimeThreads.load('ws');
  assert.equal(runtimeThreads.byId.A.id, 'A');
  assert.equal(runtimeThreads.byId.B.id, 'B');
  assert.equal(runtimeThreads.byId.C, undefined);
  assert.equal(runtimeThreads.byId['latest-499'].id, 'latest-499');
});

test('an exact thread read escapes path delimiters', async () => {
  const { runtimeThreads, gets } = load({}, {}, async () => row);
  await runtimeThreads.loadOne('a/other?x');
  assert.deepEqual(gets, ['/runtime-sessions/a%2Fother%3Fx']);
});

test('both late lists and a point read keep a newer terminal status and accept a subsequent turn', async () => {
  let release!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  const stale = { ...row, status: 'awaiting_permission', last_sequence: 10 };
  const { runtimeThreads, waiting } = load({}, {}, async (p) => {
    await gate;
    return p.endsWith('/A') ? stale : [stale];
  });
  runtimeThreads.byId = { A: stale };
  waiting.add('A');
  const lists = [runtimeThreads.load('ws'), runtimeThreads.loadAll(), runtimeThreads.loadOne('A')];
  runtimeThreads.onEvent({ ...done('A'), sequence: 11 });
  assert.equal(waiting.has('A'), false);
  release();
  await Promise.all(lists);
  assert.equal(runtimeThreads.get('A').status, 'idle');
  assert.equal(runtimeThreads.get('A').last_sequence, 11);
  assert.equal(waiting.has('A'), false);
  runtimeThreads.onEvent({ session_id: 'A', sequence: 12, ts: 'now', type: 'provider_session.updated', provider_session: { status: 'running' } });
  assert.equal(runtimeThreads.get('A').status, 'working');
});

test('the shell clears both attention indicators when a terminal arrives away from Threads', () => {
  const waiting = new Set<string>();
  const needsYou: Record<string, boolean> = {};
  const { shellRoutes } = loadSource(new URL('../src/lib/events/routes/shell.ts', import.meta.url), {
    '../../stores/workspace.svelte': { ws: {
      needsYou, markNeedsYou: (id: string) => needsYou[id] = true, clearNeedsYou: (id: string) => delete needsYou[id],
    } },
    '../../stores/runtimeAttention.svelte': { noteRuntimeWaiting: (id: string, pending: boolean) => pending ? waiting.add(id) : waiting.delete(id) },
    '../../stores/notifications.svelte': {}, '../../stores/activity.svelte': {}, '../../stores/transcript.svelte': {},
    '../../stores/git.svelte': {}, '../../stores/uiControl.svelte': {}, '../../stores/secretRequests.svelte': {},
  });
  shellRoutes.agent_runtime_event({ event: { session_id: 'A', type: 'provider_session.updated', provider_session: { status: 'waiting' } } });
  assert.equal(waiting.has('A'), true);
  assert.equal(needsYou.A, true);
  shellRoutes.agent_runtime_event({ event: done('A') });
  assert.equal(waiting.has('A'), false);
  assert.equal(needsYou.A, undefined);
});
