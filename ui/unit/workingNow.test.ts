// The one count behind every "N working" (lib/workingNow.ts), over the real
// store of working threads (runtimeWorking.svelte.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const url = (path: string) => new URL(`../src/${path}`, import.meta.url);
const thread = (id: string, meta: Record<string, unknown> = {}, workspace_id = 'w1') => ({
  id, meta, workspace_id, status: 'working', title: id, provider: 'claude', cwd: '/tmp/x', last_active_at: '2026-12-22T10:00:00Z', last_sequence: 1, background_tasks: [],
});
const agentOf = (run_id: string) => ({ source: 'thread_flow', flow_root: false, run_id, root_session_id: `lead-${run_id}` });

async function count(threads: unknown[], over: { factory?: { working: number; workingRuns: string[] }; ws?: Record<string, unknown>; beside?: number } = {}) {
  const { runtimeWorking } = loadSource(url('lib/stores/runtimeWorking.svelte.ts'), {
    '../api/client': { api: { bg: { get: async () => threads } } },
  }, {}, { relative: true });
  await runtimeWorking.load();
  const needsYou = {};
  const { workingNow } = loadSource(url('lib/workingNow.ts'), {
    './stores/agentRunsWorking.svelte': { agentRunsWorking: { countBeside: () => over.beside ?? 0 } },
    './stores/factoryNeeds.svelte': { factoryNeeds: { count: 0, working: 0, workingRuns: [], ...over.factory } },
    './stores/runtimeWorking.svelte': { runtimeWorking },
    './stores/workspace.svelte': { ws: { activeWorkflowRuns: [], workingCount: 0, needsYou, threadsWorkingCount: runtimeWorking.count(needsYou), ...over.ws } },
  }, {}, { relative: true });
  return { ...workingNow() };
}

test('a running Factory item counts once, not again for each of its threads', async () => {
  const now = await count(
    [thread('lead-r1', { flow_root: true, run_id: 'r1' }), thread('a', agentOf('r1')), thread('b', agentOf('r1')), thread('mine')],
    { factory: { working: 1, workingRuns: ['r1'] } },
  );
  assert.deepEqual({ threads: now.threads, factory: now.factory, total: now.total }, { threads: 1, factory: 1, total: 2 });
  assert.equal(now.listed, 4, 'a list of sessions and threads still shows each');
});

test('a run Factory does not count keeps its threads: another workspace, one started by hand', async () => {
  const now = await count(
    [thread('a', agentOf('r1')), thread('other', agentOf('r2'), 'w2'), thread('byHand', agentOf('r3'))],
    { factory: { working: 1, workingRuns: ['r1'] } },
  );
  assert.deepEqual([now.threads, now.factory, now.total], [2, 1, 3]);
});

test('the parts: agents, personal agents, threads, and runs neither paused nor waiting on you', async () => {
  const activeWorkflowRuns = [
    { run_id: 'a', overview: { state: 'running' } },
    { run_id: 'b', overview: { state: 'paused' } },
    { run_id: 'c', overview: { state: 'needs_you' } },
    { run_id: 'd', status: 'running', waiting_approval: true },
    { run_id: 'e', status: 'running' },
  ];
  const now = await count([thread('t')], { beside: 3, ws: { activeWorkflowRuns, workingCount: 2 } });
  assert.deepEqual(now, { agents: 2, personalAgents: 3, threads: 1, workflows: 2, factory: 0, total: 8, listed: 3 });
});
