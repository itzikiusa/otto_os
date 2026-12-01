import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { NodeRunState, WorkflowGraph } from '../src/lib/api/types';
import { duplicateStepNode, GraphHistory } from '../src/modules/workflows/editor/graphHistory.ts';
import { detailFetchDelayMs, StepDetailCache } from '../src/modules/workflows/runs/stepDetailCache.ts';
import { matchesRunFilter, mergeRecentPage } from '../src/modules/workflows/runs/inboxFilter.ts';
import type { InboxRun } from '../src/modules/workflows/runs/runWords.ts';
import { loadSource } from './sourceHarness.ts';

function sampleGraph(): WorkflowGraph {
  return {
    nodes: [
      { id: 'trigger', kind: 'manual_trigger', name: 'Start', x: 0, y: 0, params: {} },
      { id: 'step-1', kind: 'agent_prompt', name: 'Analyze', x: 0, y: 80, params: { prompt: 'Check diff' } },
    ],
    edges: [{ id: 'e1', source: 'trigger', target: 'step-1' }],
  };
}

test('GraphHistory supports bounded undo/redo, clears redo on branch, and coalesces rapid edits', () => {
  const h = new GraphHistory(3);
  const g0 = sampleGraph();
  const g1: WorkflowGraph = { ...g0, nodes: [g0.nodes[0]] };
  h.push(g0);
  assert.equal(h.canUndo, true);
  assert.equal(h.canRedo, false);

  const undone = h.undo(g1)!;
  assert.equal(undone.nodes.length, 2);
  assert.equal(h.canRedo, true);

  const redone = h.redo(undone)!;
  assert.equal(redone.nodes.length, 1);

  // Coalescing rapid edits to the same node keeps a single history entry.
  h.reset();
  h.push(g0, { coalesceKey: 'node:step-1', now: 1000 });
  h.push(g1, { coalesceKey: 'node:step-1', now: 1200 });
  assert.equal(h.undoDepth, 1);

  // Bounded depth drops oldest snapshots.
  h.reset();
  for (let i = 0; i < 5; i++) {
    h.push({ nodes: [{ id: `n${i}`, kind: 'script', name: `Step ${i}`, x: 0, y: 0, params: {} }], edges: [] });
  }
  assert.equal(h.undoDepth, 3);
  assert.equal(h.undo(g0)!.nodes[0].id, 'n4');
});

test('duplicateStepNode clones non-trigger steps with unique id and refuses manual_trigger', () => {
  const g = sampleGraph();
  assert.equal(duplicateStepNode(g, 'trigger'), null);
  const dup = duplicateStepNode(g, 'step-1', (kind) => `${kind}-copy`)!;
  assert.equal(dup.newNodeId, 'agent_prompt-copy');
  assert.equal(dup.graph.nodes.length, 3);
  const added = dup.graph.nodes[2];
  assert.equal(added.name, 'Analyze copy');
  assert.deepEqual(added.params, { prompt: 'Check diff' });
  // Deep clone: mutating copy params must not affect source node.
  (added.params as Record<string, unknown>).prompt = 'Edited';
  assert.equal((g.nodes[1].params as Record<string, unknown>).prompt, 'Check diff');
});

test('StepDetailCache + detailFetchDelayMs fetch immediately on step switch and serve cached finished steps instantaneously', () => {
  // Different step -> 0 ms delay even right after a previous fetch!
  assert.equal(detailFetchDelayMs('step-a', 'step-b', 5000, 5050, 1000), 0);
  // Same step -> throttled to 1 s window.
  assert.equal(detailFetchDelayMs('step-a', 'step-a', 5000, 5200, 1000), 800);
  assert.equal(detailFetchDelayMs('step-a', 'step-a', 5000, 6200, 1000), 0);

  const cache = new StepDetailCache();
  const body = {
    node_id: 'step-a',
    status: 'success',
    attempts: 1,
    started_at: '2026-01-01T00:00:00Z',
    output: { ok: true },
    logs: ['done'],
  } as unknown as NodeRunState;
  const id = {
    nodeId: 'step-a',
    attempts: 1,
    startedAt: '2026-01-01T00:00:00Z',
    threadId: null,
    detailVersion: 2,
    status: 'success',
  };
  cache.set('run-1', body, 2);
  assert.equal(cache.get('run-1', id), body);
  assert.equal(cache.isFresh('run-1', id), true);
  // Detail version bump invalidates freshness.
  assert.equal(cache.isFresh('run-1', { ...id, detailVersion: 3 }), false);
  // Running step is never treated as permanently fresh (still refreshes on ticks).
  assert.equal(cache.isFresh('run-1', { ...id, status: 'running' }), false);
  // Different attempt misses cache cleanly.
  assert.equal(cache.get('run-1', { ...id, attempts: 2 }), null);
});

test('matchesRunFilter filters live runs by query, onlyFailed, and workflowFilter; mergeRecentPage preserves Show more pages', () => {
  const mkRun = (over: Partial<InboxRun>): InboxRun => ({
    id: 'r1',
    workflowId: 'wf-1',
    workflowName: 'Deploy Service',
    status: 'running',
    startedAt: '2026-01-01T00:00:00Z',
    finishedAt: null,
    durationMs: null,
    overview: null,
    state: 'running',
    message: null,
    repo: 'payments',
    branch: 'feat/checkout',
    pr: null,
    currentStep: 'Build',
    error: null,
    ...over,
  });

  const liveRun = mkRun({ id: 'live-1' });
  const failedRun = mkRun({ id: 'fail-1', status: 'error', state: 'failed', error: 'timeout' });

  assert.equal(matchesRunFilter(liveRun, { q: 'checkout', onlyFailed: false, workflowFilter: null }), true);
  assert.equal(matchesRunFilter(liveRun, { q: 'billing', onlyFailed: false, workflowFilter: null }), false);
  assert.equal(matchesRunFilter(liveRun, { q: '', onlyFailed: true, workflowFilter: null }), false);
  assert.equal(matchesRunFilter(failedRun, { q: 'timeout', onlyFailed: true, workflowFilter: 'wf-1' }), true);
  assert.equal(matchesRunFilter(failedRun, { q: '', onlyFailed: true, workflowFilter: 'wf-2' }), false);

  const page1 = [mkRun({ id: 'r3' }), mkRun({ id: 'r2' })];
  const page2 = [mkRun({ id: 'r1' })];
  const existing = [...page1, ...page2];
  const incomingRefresh = [mkRun({ id: 'r4' }), mkRun({ id: 'r3', status: 'success', state: 'succeeded' })];

  // Background WS refresh while user clicked "Show more": prepends r4, updates r3, keeps r2 + r1!
  const merged = mergeRecentPage(existing, incomingRefresh, true);
  assert.deepEqual(
    merged.map((r) => r.id),
    ['r4', 'r3', 'r2', 'r1'],
  );
  assert.equal(merged[1].status, 'success');

  // Filter change / manual reload replaces completely.
  const replaced = mergeRecentPage(existing, incomingRefresh, false);
  assert.deepEqual(
    replaced.map((r) => r.id),
    ['r4', 'r3'],
  );
});

test('workflowsUi.saveGraph sends unified graph + instructions payload when instructions changed', async () => {
  const patches: Record<string, unknown>[] = [];
  const { workflowsUi } = loadSource(new URL('../src/modules/workflows/workflowsUiState.svelte.ts', import.meta.url), {
    '../../lib/api/client': { ApiError: class extends Error {}, api: { get: async () => ({}) } },
    '../../lib/api/workflows': {
      patchWorkflow: async (_id: string, body: Record<string, unknown>) => {
        patches.push(body);
        return { id: 'wf', version: 2, graph: body.graph, instructions: body.instructions };
      },
    },
    '../../lib/confirm.svelte': { confirmer: { choose: async () => ({ value: null }) } },
    '../../lib/lastSelection': { rememberSelection() {} },
    '../../lib/toast.svelte': { toasts: { success() {} } },
    '../../lib/toastError': { toastError() {} },
  });

  const ok = await workflowsUi.saveGraph('wf', sampleGraph(), 1, () => {}, () => {}, 'Follow style guide');
  assert.equal(ok, true);
  assert.equal(patches.length, 1);
  assert.equal(patches[0].instructions, 'Follow style guide');
  assert.equal(patches[0].expected_version, 1);
});
