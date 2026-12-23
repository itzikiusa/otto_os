import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

const { LiveRegistry } = loadSource(new URL('../src/lib/live.ts', import.meta.url), { './poll': {} });

// What a Factory run's lead thread says about its run (threadRunStates.svelte.ts)
// and the numbers behind the Factory badge (factoryNeedsLive.svelte.ts), over a
// fake API and the real event registry.

type Query = { run: (s?: AbortSignal) => Promise<void>; on: string[]; match?: (ev: Record<string, unknown>) => boolean };

function liveStub() {
  const live = new LiveRegistry();
  const queries: Query[] = [];
  return {
    live, queries,
    module: {
      EVENT_COMPLETE_SAFETY_MS: 1,
      onLive: (types: string[], fn: (ev: never) => void) => live.on(types, fn),
      liveQuery: (q: Query) => { queries.push(q); return { stop() {} }; },
    },
  };
}
const runEvent = (run_id: string, status: string, over: Record<string, unknown> = {}) =>
  ({ type: 'thread_flow_updated', workspace_id: 'w1', run_id, root_session_id: `lead-${run_id}`, kind: 'run', payload: { status }, ...over });

function threads(list: (status: string) => Promise<unknown[]>) {
  const s = liveStub();
  const { threadRunStates } = loadSource(new URL('../src/modules/threads/threadRunStates.svelte.ts', import.meta.url), {
    '../../lib/api/thread-flows': { listFlowRuns: async (_: string, q: { status: string }) => ({ runs: await list(q.status) }) },
    '../../lib/live': s.module,
  });
  const stop = threadRunStates.watch('w1');
  return { ...s, runs: threadRunStates, stop, load: () => s.queries[0].run() };
}

test('a lead thread knows its run waits or failed, from the list and from live events', async () => {
  const t = threads(async (status) => [{ id: status, root_session_id: `lead-${status}`, status }]);
  await t.load();
  assert.equal(t.runs.of('lead-waiting_input'), 'waiting_input');
  assert.equal(t.runs.of('lead-failed'), 'failed');
  t.live.dispatch(runEvent('r1', 'running'));
  assert.equal(t.runs.of('lead-r1'), null);
  t.live.dispatch(runEvent('r1', 'waiting_input'));
  assert.equal(t.runs.waits('lead-r1'), true);
  t.live.dispatch(runEvent('r1', 'running'));
  assert.equal(t.runs.waits('lead-r1'), false, 'answered');
  t.live.dispatch(runEvent('r1', 'failed'));
  assert.equal(t.runs.of('lead-r1'), 'failed');
  t.live.dispatch(runEvent('r2', 'waiting_input', { workspace_id: 'w2' }));
  t.live.dispatch(runEvent('r2', 'waiting_input', { kind: 'step' }));
  assert.equal(t.runs.of('lead-r2'), null, 'another workspace, another entity');
});

test('an event that lands while the list loads is newer than it', async () => {
  const waiting = deferred<unknown[]>();
  const t = threads((status) => (status === 'waiting_input' ? waiting.promise : Promise.resolve([])));
  const loading = t.load();
  t.live.dispatch(runEvent('r1', 'running'));
  t.live.dispatch(runEvent('r2', 'waiting_input'));
  waiting.resolve([{ id: 'r1', root_session_id: 'lead-r1', status: 'waiting_input' }]);
  await loading;
  assert.equal(t.runs.of('lead-r1'), null, 'answered meanwhile');
  assert.equal(t.runs.waits('lead-r2'), true);
});

test('the Factory badge counts items that need you and earlier runs that wait; a failed one is not counted', async () => {
  const s = liveStub();
  const factoryNeeds = { items: 0, runs: 0, working: 0, workingRuns: [] as string[] };
  const counts = () => ({ items: factoryNeeds.items, runs: factoryNeeds.runs, working: factoryNeeds.working });
  const asked: string[] = [];
  let items = [{ id: 'n', state: 'needs_you' }, { id: 'f', state: 'failed' }, { id: 'a', state: 'running' }, { id: 'b', state: 'failing' }, { id: 'p', state: 'paused' }];
  let runs = [{ run_id: 'r1', status: 'waiting_input' }, { run_id: 'r2', status: 'failed' }];
  const { followFactoryNeeds } = loadSource(new URL('../src/lib/stores/factoryNeedsLive.svelte.ts', import.meta.url), {
    svelte: { untrack: (f: () => unknown) => f() },
    '../api/factory': { listFactoryItems: async () => ({ items }), getFactoryItem: async (id: string) => { asked.push(id); return { flow_run_id: id === 'b' && asked.length < 3 ? null : `run-${id}` }; }, listEarlierRuns: async () => ({ runs }) },
    '../live': s.module,
    './auth.svelte': {}, './workspace.svelte': {}, './factoryNeeds.svelte': { factoryNeeds },
  });
  const stop = followFactoryNeeds('w1');
  const load = () => Promise.all(s.queries.map((q) => q.run()));
  await load();
  assert.deepEqual(counts(), { items: 1, runs: 1, working: 2 }, 'working items count in the status bar');
  assert.equal(factoryNeeds.workingRuns.join(), 'run-a', 'the runs behind them; b has none yet');
  await load();
  assert.equal(factoryNeeds.workingRuns.join(), 'run-a,run-b');
  await load();
  assert.equal(asked.join(), 'a,b,b', 'a known run is not asked for again');

  const [itemQuery, runQuery] = s.queries;
  assert.equal(itemQuery.match!({ workspace_id: 'w1', item_id: 'i1' }), true);
  assert.equal(itemQuery.match!({ workspace_id: 'w2', item_id: 'i1' }), false);
  // A run's status reads the list only when it starts or stops waiting.
  assert.equal(runQuery.match!(runEvent('r1', 'waiting_input')), false);
  assert.equal(runQuery.match!(runEvent('r1', 'running')), true);
  assert.equal(runQuery.match!(runEvent('r3', 'running')), false);
  assert.equal(runQuery.match!(runEvent('r3', 'waiting_input')), true);
  assert.equal(runQuery.match!(runEvent('r3', 'waiting_input', { workspace_id: 'w2' })), false);
  items = [];
  runs = [];
  await load();
  assert.deepEqual(counts(), { items: 0, runs: 0, working: 0 });
  assert.equal(factoryNeeds.workingRuns.length, 0);
  items = [{ id: 'n', state: 'needs_you' }];
  await load();
  stop();
  assert.deepEqual(counts(), { items: 0, runs: 0, working: 0 }, 'another workspace starts from nothing');
});
