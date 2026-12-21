import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { RuntimeSession, Session } from '../src/lib/api/types.ts';
import { createThreadRelativesMemo } from '../src/modules/threads/threadRelatives.ts';
import { loadSource } from './sourceHarness.ts';

function rtSession(overrides: Partial<RuntimeSession> & { id: string }): RuntimeSession {
  return {
    workspace_id: 'ws-1',
    provider: 'claude',
    title: overrides.id,
    status: 'idle',
    model: 'sonnet',
    created_at: '2026-12-20T00:00:00Z',
    last_active_at: '2026-12-20T00:00:00Z',
    last_sequence: 1,
    meta: {},
    ...overrides,
  } as RuntimeSession;
}

function loadRuntimeThreads() {
  return loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': { api: { get: async () => [], post: async () => ({}), del: async () => undefined } },
      '../../../lib/stores/runtimeDraftRecovery.svelte': { installRuntimeDraftRecovery: () => {} },
      '../../../lib/live': { onLive: () => () => {}, appLive: { onResync: () => () => {} } },
      '../../../lib/router.svelte': { router: {} },
      '../../../lib/stores/runtimeAttention.svelte': { noteRuntimeWaiting: () => {}, syncRuntimeWaiting: () => {} },
      '../../../lib/stores/uiControl.svelte': { uiControl: { addSource: () => {} } },
      '../threadsStore.svelte': { threads: { paneIds: [] } },
      '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { forget: () => () => {}, peek: () => undefined, for: () => ({ plan: false }) } },
      './childThreads': { inWatchedFamily: () => false, isEngineThread: () => false },
      '../../../lib/providers': { isRuntimeProvider: () => true, RUNTIME_PROVIDERS: ['claude'], sessionProviderSlug: (r: { provider: string }) => r.provider },
    },
  ).runtimeThreads;
}

test('OT-03.32 unrelated thread updates and other parents’ children never recalculate visible child summaries', () => {
  const runtimeThreads = loadRuntimeThreads();
  const parent = rtSession({ id: 'parent-1', title: 'Main Thread' });
  const kidA = rtSession({ id: 'kid-a', parent_id: 'parent-1', title: 'Researcher', status: 'working', created_at: '2026-12-20T00:01:00Z' });
  const kidB = rtSession({ id: 'kid-b', parent_id: 'parent-1', title: 'Reviewer', status: 'idle', created_at: '2026-12-20T00:02:00Z' });
  const unrelated = rtSession({ id: 'other-root', title: 'Unrelated Thread', status: 'working' });
  const unrelatedKid = rtSession({ id: 'other-kid', parent_id: 'other-root', title: 'Other Subagent', status: 'working' });

  runtimeThreads.byId = {
    [parent.id]: parent,
    [kidA.id]: kidA,
    [kidB.id]: kidB,
    [unrelated.id]: unrelated,
    [unrelatedKid.id]: unrelatedKid,
  };

  const memo = createThreadRelativesMemo();
  const terminalSessions: Session[] = [];
  const statusMap: Record<string, string> = {};
  const compute = () =>
    memo.compute({
      threadId: 'parent-1',
      isRuntime: true,
      indexedChildren: runtimeThreads.allChildrenOf('parent-1'),
      parent: null,
      terminalSessions,
      statusMap,
      delegatedParentOf: () => null,
    });

  const first = compute();
  assert.ok(first);
  assert.deepEqual(first.children.map((c) => c.id), ['kid-a', 'kid-b']);
  assert.deepEqual(memo.stats(), { childSummaryRuns: 1, childItemsMapped: 2, relativesRebuilds: 1 });

  // Mutate an unrelated root thread multiple times (streaming/status ticks)
  for (let seq = 2; seq <= 10; seq++) {
    runtimeThreads.put(rtSession({ id: 'other-root', title: `Tick ${seq}`, status: 'working', last_sequence: seq }));
    const next = compute();
    assert.equal(next, first, 'unrelated root update must preserve exact relatives reference');
  }
  assert.deepEqual(memo.stats(), { childSummaryRuns: 1, childItemsMapped: 2, relativesRebuilds: 1 });

  // Mutate and add children under a DIFFERENT parent
  runtimeThreads.put(rtSession({ id: 'other-kid', parent_id: 'other-root', title: 'Other Subagent updated', status: 'idle', last_sequence: 5 }));
  runtimeThreads.put(rtSession({ id: 'other-kid-2', parent_id: 'other-root', title: 'Second Other Subagent', status: 'working', last_sequence: 2 }));
  const afterOtherKids = compute();
  assert.equal(afterOtherKids, first, 'unrelated parent’s child mutations must not touch parent-1');
  assert.deepEqual(memo.stats(), { childSummaryRuns: 1, childItemsMapped: 2, relativesRebuilds: 1 });

  // Update parent-1 itself (e.g. sequence tick) without touching its children
  runtimeThreads.put(rtSession({ id: 'parent-1', title: 'Main Thread', status: 'working', last_sequence: 99 }));
  const afterSelfTick = compute();
  assert.equal(afterSelfTick, first);
  assert.deepEqual(memo.stats(), { childSummaryRuns: 1, childItemsMapped: 2, relativesRebuilds: 1 });

  // Non-visible update on kid-a (sequence only) keeps identical summary & relatives reference
  runtimeThreads.put(rtSession({ ...kidA, last_sequence: 42 }));
  const afterNoopKidUpdate = compute();
  assert.equal(afterNoopKidUpdate, first, 'non-visible child metadata change keeps cached relatives reference');
  assert.equal(memo.stats().childSummaryRuns, 2);
  assert.equal(memo.stats().childItemsMapped, 3, 'only kid-a was inspected; unchanged kid-b reused from cache');
  assert.equal(memo.stats().relativesRebuilds, 1, 'no downstream rebuild when visible fields did not change');

  // Visible status update on kid-a remaps ONLY kid-a and preserves kid-b summary object reference
  runtimeThreads.put(rtSession({ ...kidA, status: 'idle', last_turn_status: 'completed', last_sequence: 43, last_active_at: '2026-12-20T00:05:00Z' }));
  const afterVisibleUpdate = compute();
  assert.ok(afterVisibleUpdate);
  assert.notEqual(afterVisibleUpdate, first);
  assert.equal(afterVisibleUpdate.children[0].status, 'idle');
  assert.equal(afterVisibleUpdate.children[0].lastTurnStatus, 'completed');
  assert.equal(afterVisibleUpdate.children[1], first.children[1], 'unchanged sibling child summary reference is preserved');
  assert.equal(memo.stats().childItemsMapped, 4, 'only the changed child was remapped');
  assert.equal(memo.stats().relativesRebuilds, 2);
});

test('OT-03.32 indexes thread_flow children under root_session_id and separates council seats into delegated', () => {
  const runtimeThreads = loadRuntimeThreads();
  const root = rtSession({ id: 'flow-root', title: 'Flow Root' });
  const flowKid = rtSession({
    id: 'flow-step-2',
    parent_id: 'flow-step-1',
    title: 'Flow Worker',
    meta: { source: 'thread_flow', root_session_id: 'flow-root' },
  });
  const councilSeat = rtSession({
    id: 'seat-2',
    parent_id: 'flow-root',
    title: 'Codex Seat',
    provider: 'codex',
    status: 'working',
    meta: { council: { id: 'c1', role: 'seat', seat: 2 } },
  });

  runtimeThreads.byId = {
    [root.id]: root,
    [flowKid.id]: flowKid,
    [councilSeat.id]: councilSeat,
  };

  const memo = createThreadRelativesMemo();
  const rel = memo.compute({
    threadId: 'flow-root',
    isRuntime: true,
    indexedChildren: runtimeThreads.allChildrenOf('flow-root'),
    parent: null,
    terminalSessions: [],
    statusMap: {},
    delegatedParentOf: () => null,
  });

  assert.ok(rel);
  assert.deepEqual(rel.children.map((c) => c.id), ['flow-step-2']);
  assert.deepEqual(rel.delegated.map((d) => d.id), ['seat-2']);

  // Stable empty array reference when a thread has no children
  assert.equal(runtimeThreads.allChildrenOf('no-such-thread'), runtimeThreads.allChildrenOf('no-such-thread'));
});

test('OT-03.32 createThreadRelativesMemo reuses cached result without JSON.stringify or full runtimeThreads scan', () => {
  const runtimeThreads = loadRuntimeThreads();
  const parent = rtSession({ id: 'parent-1' });
  const child = rtSession({ id: 'child-1', parent_id: 'parent-1' });
  const unrelated = rtSession({ id: 'unrelated-1' });
  runtimeThreads.byId = {
    [parent.id]: parent,
    [child.id]: child,
    [unrelated.id]: unrelated,
  };

  const memo = createThreadRelativesMemo();
  const indexed = runtimeThreads.allChildrenOf('parent-1');
  const first = memo.compute({
    threadId: 'parent-1',
    isRuntime: true,
    indexedChildren: indexed,
    parent: null,
    terminalSessions: [],
    statusMap: {},
    delegatedParentOf: () => null,
  });
  const second = memo.compute({
    threadId: 'parent-1',
    isRuntime: true,
    indexedChildren: runtimeThreads.allChildrenOf('parent-1'),
    parent: null,
    terminalSessions: [],
    statusMap: {},
    delegatedParentOf: () => null,
  });
  assert.strictEqual(first, second, 'memo must return the exact same object reference for unchanged relatives');
  assert.deepEqual(first?.children.map((c) => c.id), ['child-1']);
});
