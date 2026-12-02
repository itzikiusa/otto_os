// The "Running" workflow list moved out of the workspace store into
// lib/stores/workflowRuns.svelte.ts (architecture-2-03). Its rules: patch a
// known run in place, drop it on a terminal status, refetch for an unknown run,
// ignore other workspaces, and never let a late response overwrite a newer one.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

function fixture() {
  const calls: { wsId: string; result: ReturnType<typeof deferred<any[]>> }[] = [];
  const { workflowRuns } = loadSource(new URL('../src/lib/stores/workflowRuns.svelte.ts', import.meta.url), {
    '../api/workflows': { listActiveWorkflowRuns: (wsId: string) => { const result = deferred<any[]>(); calls.push({ wsId, result }); return result.promise; } },
  });
  return { workflowRuns, calls };
}

const flushAll = () => new Promise<void>((r) => setImmediate(r));
const run = (id: string, status = 'running') => ({ run_id: id, workflow_id: 'wf', status, nodes_done: 0, nodes_total: 3, waiting_approval: false, started_at: 't' });

test('a late response for the previous workspace never replaces the current list', async () => {
  const { workflowRuns, calls } = fixture();
  const a = workflowRuns.refresh('A');
  const b = workflowRuns.refresh('B');
  calls[1].result.resolve([run('b1')]);
  await b;
  calls[0].result.resolve([run('a1')]);
  await a;
  assert.deepEqual(workflowRuns.list.map((r: any) => r.run_id), ['b1']);
  workflowRuns.clear();
  assert.equal(workflowRuns.list.length, 0);
});

test('events patch known runs in place, drop terminal ones and refetch unknown ones', async () => {
  const { workflowRuns, calls } = fixture();
  const first = workflowRuns.refresh('A');
  calls[0].result.resolve([run('r1'), run('r2')]);
  await first;
  workflowRuns.apply({ workspace_id: 'A', run_id: 'r1', status: 'running', nodes_done: 2, nodes_total: 3, waiting_approval: true }, 'A');
  assert.equal(workflowRuns.list[0].nodes_done, 2);
  assert.equal(workflowRuns.list[0].waiting_approval, true);
  workflowRuns.apply({ workspace_id: 'A', run_id: 'r2', status: 'success' }, 'A');
  assert.deepEqual(workflowRuns.list.map((r: any) => r.run_id), ['r1']);
  workflowRuns.apply({ workspace_id: 'B', run_id: 'x', status: 'running' }, 'A');
  assert.equal(calls.length, 1, 'another workspace\'s event is ignored');
  workflowRuns.apply({ workspace_id: 'A', run_id: 'new', status: 'running' }, 'A');
  assert.equal(calls.length, 2, 'an unknown run triggers one refetch');
  assert.equal(calls[1].wsId, 'A');
});

test('a held run stays listed with its overview; a plain terminal run leaves (DR-101)', async () => {
  const { workflowRuns, calls } = fixture();
  const first = workflowRuns.refresh('A');
  calls[0].result.resolve([run('held'), run('done')]);
  await first;
  const hold = { kind: 'blocked', reason: 'Check failed twice', since: 't', node_ids: [] };
  workflowRuns.apply({ workspace_id: 'A', run_id: 'held', status: 'error', overview: { state: 'blocked', hold } as any }, 'A');
  workflowRuns.apply({ workspace_id: 'A', run_id: 'done', status: 'error', overview: { state: 'failed' } as any }, 'A');
  assert.deepEqual(workflowRuns.list.map((r: any) => r.run_id), ['held']);
  assert.equal(workflowRuns.list[0].status, 'error');
  assert.equal(workflowRuns.list[0].overview.state, 'blocked');
  workflowRuns.apply({ workspace_id: 'A', run_id: 'held', status: 'running', overview: { state: 'running' } as any }, 'A');
  assert.equal(workflowRuns.list[0].overview.state, 'running', 'a resumed run patches its overview in place');
  assert.equal(calls.length, 1);
});

test('an older overview never replaces a newer one (CR1-037)', async () => {
  const { workflowRuns, calls } = fixture();
  const first = workflowRuns.refresh('A');
  calls[0].result.resolve([run('r1')]);
  await first;
  workflowRuns.apply({ workspace_id: 'A', run_id: 'r1', status: 'running', nodes_total: 3, overview: { rev: 7, state: 'needs_you' } as any }, 'A');
  workflowRuns.apply({ workspace_id: 'A', run_id: 'r1', status: 'running', nodes_total: 3, overview: { rev: 5, state: 'running' } as any }, 'A');
  assert.equal(workflowRuns.list[0].overview.state, 'needs_you');
});

test('a list read in flight never resurrects a run an event settled, nor rolls back its overview (CR1-037)', async () => {
  const { workflowRuns, calls } = fixture();
  const first = workflowRuns.refresh('A');
  calls[0].result.resolve([run('r1'), run('r2')]);
  await first;
  // A step transition starts a refetch; meanwhile r1 finishes and r2 asks for an approval.
  workflowRuns.apply({ workspace_id: 'A', run_id: 'r1', status: 'running', nodes_total: 3, node: { node_id: 'n2', status: 'running' } }, 'A');
  assert.equal(calls.length, 2);
  workflowRuns.apply({ workspace_id: 'A', run_id: 'r1', status: 'success' }, 'A');
  workflowRuns.apply({ workspace_id: 'A', run_id: 'r2', status: 'running', nodes_total: 3, waiting_approval: true, overview: { rev: 9, state: 'needs_you' } as any }, 'A');
  calls[1].result.resolve([run('r1'), { ...run('r2'), overview: { rev: 8, state: 'running' } }]);
  await flushAll();
  assert.deepEqual(workflowRuns.list.map((r: any) => r.run_id), ['r2'], 'the settled run stays gone');
  assert.equal(workflowRuns.list[0].overview.state, 'needs_you', 'the newer overview stays');
  // A retried run (same id) comes back with its next running event.
  workflowRuns.apply({ workspace_id: 'A', run_id: 'r1', status: 'running' }, 'A');
  calls[2].result.resolve([run('r1'), run('r2')]);
  await flushAll();
  assert.ok(workflowRuns.list.some((r: any) => r.run_id === 'r1'));
});

test('concurrent same-workspace refreshes single-flight coalesce, and older cleared reads are dropped (CR1-037)', async () => {
  const { workflowRuns, calls } = fixture();
  const a = workflowRuns.refresh('A');
  const b = workflowRuns.refresh('A');
  assert.equal(calls.length, 1, 'overlapping refreshes for the same workspace share one request');
  calls[0].result.resolve([run('shared')]);
  await Promise.all([a, b]);
  assert.deepEqual(workflowRuns.list.map((r: any) => r.run_id), ['shared']);

  // An in-flight read superseded by clear() + a newer refresh is dropped if it arrives last.
  const stale = workflowRuns.refresh('A');
  workflowRuns.clear('A');
  const fresh = workflowRuns.refresh('A');
  assert.equal(calls.length, 3);
  calls[2].result.resolve([run('new')]);
  await fresh;
  calls[1].result.resolve([run('old')]);
  await stale;
  assert.deepEqual(workflowRuns.list.map((r: any) => r.run_id), ['new']);
});

test('events with overview.now patch current_node_id and current_step in place without refetching', async () => {
  const { workflowRuns, calls } = fixture();
  const first = workflowRuns.refresh('A');
  calls[0].result.resolve([run('r1')]);
  await first;
  workflowRuns.apply(
    {
      workspace_id: 'A',
      run_id: 'r1',
      status: 'running',
      nodes_total: 3,
      node: { node_id: 'n2', status: 'running' },
      overview: { rev: 2, state: 'running', now: { node_ids: ['n2', 'n3'], node_names: ['Build', 'Lint'] } } as any,
    },
    'A',
  );
  assert.equal(calls.length, 1, 'overview.now patches step metadata in place without refetching');
  assert.equal(workflowRuns.list[0].current_node_id, 'n2');
  assert.equal(workflowRuns.list[0].current_step, 'Build');
});

test('a settled run retried in place comes back with the next list read, as after a socket reconnect (CR2-008)', async () => {
  const { workflowRuns, calls } = fixture();
  const first = workflowRuns.refresh('A');
  calls[0].result.resolve([run('r1')]);
  await first;
  workflowRuns.apply({ workspace_id: 'A', run_id: 'r1', status: 'error' }, 'A');
  assert.equal(workflowRuns.list.length, 0);
  // The socket slept through the retry's events; the reconnect reads the list again.
  const again = workflowRuns.refresh('A');
  calls[1].result.resolve([run('r1')]);
  await again;
  assert.deepEqual(workflowRuns.list.map((r: any) => r.run_id), ['r1']);
});

test('clear() drops a list read already in flight (CR2-008)', async () => {
  const { workflowRuns, calls } = fixture();
  const read = workflowRuns.refresh('A');
  workflowRuns.clear('A');
  calls[0].result.resolve([run('r1')]);
  await read;
  assert.equal(workflowRuns.list.length, 0);
});
