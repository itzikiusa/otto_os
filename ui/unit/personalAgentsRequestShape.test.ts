// Personal Agents / Scheduled Tasks store request shape (R3 audit): a list
// revisit refetches only uncached or stale agent details; an agent change
// refetches that agent only; main agent is per owner; a reader's paged-back
// channel history is never trimmed by a live append; scheduled-task run
// events refetch only while a view watches.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

const base = { '../loadError': { loadErrorText: String }, '../lazyModule': { announceModule() {} }, './agentRunsWorking.svelte': { agentRunsWorking: { set() {} } } };
const tick = () => new Promise((r) => setImmediate(r));

function agentsStore(api: Record<string, unknown>) {
  return loadSource(new URL('../src/lib/stores/personalAgents.svelte.ts', import.meta.url), { ...base, '../api/personalAgents': { personalAgentsApi: api } }).personalAgents;
}

test('late channel creates cannot repopulate the previous workspace', async () => {
  const result = deferred<{ id: string }>();
  const reads: string[] = [];
  const store = agentsStore({
    createRoom: () => result.promise,
    rooms: async (id: string) => { reads.push(id); return [{ room: { id } }]; },
  });
  await store.loadRooms('A');
  const create = store.createRoom('A', 'Review');
  await store.loadRooms('B');
  result.resolve({ id: 'late' });
  assert.equal(await create, 'late');
  assert.deepEqual(reads, ['A', 'B']);
  assert.equal(store.rooms[0].room.id, 'B');
});

test('channel retry wins over a stale in-flight failure in the same workspace', async () => {
  const held = deferred<unknown[]>();
  let reads = 0;
  const store = agentsStore({ rooms: async () => ++reads === 1 ? held.promise : [{ room: { id: 'new' } }] });
  const initial = store.loadRooms('A');
  await store.loadRooms('A');
  held.reject(new Error('Late failure'));
  await initial;
  assert.equal(store.roomsError, null);
  assert.equal(store.rooms[0].room.id, 'new');
});

test('loadAgents fans out only for agents not cached or marked stale', async () => {
  const calls: string[] = [];
  const store = agentsStore({
    list: async () => [{ id: 'a', workspace_id: 'w' }, { id: 'b', workspace_id: 'w' }],
    schedules: async (id: string) => { calls.push(`s:${id}`); return []; },
    autonomy: async (id: string) => { calls.push(`p:${id}`); return { primary: false }; },
  });
  await store.loadAgents('w');
  assert.deepEqual(calls.sort(), ['p:a', 'p:b', 's:a', 's:b']);
  calls.length = 0;
  await store.loadAgents('w');
  assert.deepEqual(calls, [], 'a revisit with everything cached is one list GET');
  // A run finished while no page watched: that agent goes stale.
  store.applyRunEvent({ type: 'personal_agent_run_updated', workspace_id: 'w', agent_id: 'b', status: 'succeeded' });
  await store.loadAgents('w');
  assert.deepEqual(calls.sort(), ['p:b', 's:b']);
});

test('an agent change refetches that agent only and mirrors the owner-scoped primary', async () => {
  const calls: string[] = [];
  const store = agentsStore({
    get: async (id: string) => ({ id, workspace_id: 'w', created_by: 'me' }),
    autonomy: async (id: string) => { calls.push(id); return { primary: true }; },
  });
  await store.loadAgents('w').catch(() => {});
  store.agents = [{ id: 'a', workspace_id: 'w', created_by: 'me' }, { id: 'b', workspace_id: 'w', created_by: 'me' }, { id: 'c', workspace_id: 'w', created_by: 'other' }];
  store.autonomyById = { a: { primary: true }, b: { primary: false }, c: { primary: true } };
  calls.length = 0;
  store.applyChangedEvent({ type: 'personal_agent_changed', workspace_id: 'w', agent_id: 'b', what: 'agent' });
  await tick(); await tick();
  assert.deepEqual(calls, ['b']);
  assert.equal(store.autonomyById.a.primary, false, 'the same owner\'s old main agent is cleared');
  assert.equal(store.autonomyById.c.primary, true, 'another owner\'s main agent is untouched');
  assert.equal(store.primaryOf('other')?.id, 'c');
  assert.equal(store.primaryOf('me')?.id, 'b');
});

test('ordinary Threads sessions are fetched once, not on every event', async () => {
  let gets = 0;
  const store = agentsStore({ thread: async (id: string) => { gets++; return { id, meta: {} }; } });
  const ev = { type: 'provider_turn.updated', session_id: 's1' };
  store.applyThreadEvent(ev); await tick();
  store.applyThreadEvent(ev); await tick();
  assert.equal(gets, 1);
});

test('a live append never trims history the reader paged back into', async () => {
  const msg = (n: number) => ({ id: String(n).padStart(6, '0'), room_id: 'r', author_kind: 'agent', author_id: 'a', text: 't', created_at: 'c' });
  const range = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => msg(from + i));
  const store = agentsStore({ messagesBefore: async (_r: string, before?: string) => (before ? range(1000, 1200) : range(1200, 1400)) });
  const release = store.watchRooms();
  store.rooms = [{ room: { id: 'r' }, members: [] }];
  await store.loadMessages('r');
  await store.loadOlder('r');
  await store.loadOlder('r');
  const first = store.messagesByRoom.r[0].id;
  const ev = (m: ReturnType<typeof msg>) => ({ type: 'agent_room_message', workspace_id: 'w', room_id: 'r', message_id: m.id, author_kind: 'agent', author_id: 'a', text: 't', created_at: 'c' });
  for (let i = 0; i < 150; i++) store.applyRoomEvent(ev(msg(5000 + i)));
  assert.equal(store.messagesByRoom.r[0].id, first, 'the oldest held row stays');
  assert.equal(store.messagesByRoom.r.length, 750);
  assert.equal(store.detachedByRoom.r, false);
  release();
});

test('scheduled-task run events refetch only while a view watches; missed ones replay on mount', async () => {
  const calls: string[] = [];
  const { scheduledTasks } = loadSource(new URL('../src/lib/stores/scheduledTasks.svelte.ts', import.meta.url), {
    '../api/scheduledTasks': { scheduledTasksApi: { list: async () => { calls.push('list'); return []; }, runs: async () => [] } },
    '../loadError': { loadErrorText: String }, '../lazyModule': { announceModule() {} },
    '../latest': { latestByKey: () => ({ begin: () => ({ current: true }), cancel() {} }) },
  });
  await scheduledTasks.loadList('w');
  calls.length = 0;
  const ev = { type: 'scheduled_task_run_updated', workspace_id: 'w', task_id: 't' };
  scheduledTasks.applyEvent(ev);
  scheduledTasks.applyEvent(ev);
  await tick();
  assert.deepEqual(calls, []);
  const release = scheduledTasks.watch();
  await tick();
  assert.deepEqual(calls, ['list'], 'one reload replays what was missed');
  release();
});

test('late feed and list loads cannot repopulate a deleted channel', async () => {
  const list = deferred<unknown[]>(), feed = deferred<unknown[]>();
  const row = { room: { id: 'r' }, members: [] };
  let calls = 0;
  const store = agentsStore({ rooms: async () => ++calls === 1 ? list.promise : [], messagesBefore: () => feed.promise, deleteRoom: async () => {} });
  store.rooms = [row];
  const work = [store.loadRooms('A'), store.loadMessages('r')];
  await store.deleteRoom('r');
  list.resolve([row]);
  feed.resolve([{ id: 'm' }]);
  await Promise.all(work);
  assert.equal(store.rooms.length, 0);
  assert.equal(store.messagesByRoom.r, undefined);
});

test('a list snapshot cannot undo a completed membership change', async () => {
  const pending = deferred<unknown[]>();
  const row = { room: { id: 'r' }, members: [] };
  let calls = 0;
  const store = agentsStore({ rooms: async () => ++calls === 2 ? pending.promise : [{ ...row, members: calls > 2 ? ['agent'] : [] }], addMember: async () => {} });
  await store.loadRooms('A');
  const refresh = store.loadRooms('A');
  await store.addMember('r', 'agent');
  pending.resolve([row]);
  await refresh;
  assert.equal(store.rooms[0].members[0], 'agent');
});
