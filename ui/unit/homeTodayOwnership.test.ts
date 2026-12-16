import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as workflowRun from '../src/modules/home/homeWorkflowRun.ts';

function fixture() {
  const pending = deferred<any[]>();
  const auth = { me: { id: 'viewer' }, can: () => true };
  const ws = { currentId: 'A', listSettled: true, foregroundActive: [], activeSessions: [], sessionById: new Map(), threadsNeedsYouCount: 0, activeWorkflowRuns: [], needsYou: {}, statusMap: {} };
  const { today } = loadSource(new URL('../src/modules/home/today.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { bg: { get: (path: string) => path.endsWith('/scheduled-tasks') ? Promise.resolve([]) : pending.promise } } }, '../../lib/api/design': { listArtifacts: async () => [] },
    '../../lib/api/mcp': { mcpCpApi: { cpDecide: async () => ({}) } },
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../lib/router.svelte': { router: { go() {} } }, '../../lib/stores/auth.svelte': { auth },
    '../../lib/stores/notifications.svelte': { notifications: { notices: [], ensureLoaded() {} } },
    '../../lib/stores/resource-access.svelte': { resourceAccess: { can: () => true, load: async () => {} } },
    '../../lib/stores/workspace.svelte': { ws }, '../../lib/toast.svelte': { toasts: { success() {} } },
    './boxes/poll': { livePoll: () => ({ now() {}, stop() {} }) },
    '../../lib/plural': { plural: () => '' },
    './homeWorkflowRun': workflowRun,
    './homeThreads': { threadSessions: () => [], threadRoute: (id: string) => `threads/${id}`, unlistedWaiting: () => 0 },
    '../../lib/stores/runtimeAttention.svelte': { runtimeWaiting: () => [] },
  });
  return { today, ws, pending, auth };
}

test('Home pending approvals cannot publish after workspace changes while its poll is busy', async () => {
  const { today, ws, pending } = fixture(); today.start();
  const loading = today.load(); ws.currentId = 'B'; today.refresh();
  pending.resolve([{ id: 'old', workspace_id: 'A' }]); await loading;
  assert.equal(today.approvals.length, 0);
  assert.equal(today.loaded, false);
  today.stop();
});

test('Home stops displaying old scoped rows immediately on workspace switch', async () => {
  const { today, ws, pending } = fixture(); today.start();
  const loading = today.load(); pending.resolve([{ id: 'old', workspace_id: 'A' }]); await loading;
  assert.equal(today.approvals.length, 1);
  ws.currentId = 'B'; today.refresh(); assert.equal(today.approvals.length, 0); assert.equal(today.loaded, false);
  today.stop();
});

test('Home keeps search and expansion through navigation and refresh but clears both across users and workspaces', () => {
  const { today, ws, auth } = fixture();
  today.start();
  today.workQuery = 'release';
  today.expanded.needs = true;
  today.stop();
  today.start();
  today.refresh();
  assert.equal(today.workQuery, 'release');
  assert.equal(today.expanded.needs, true);
  ws.currentId = 'B';
  today.refresh();
  assert.equal(today.workQuery, '');
  assert.equal(today.expanded.needs, undefined);
  today.workQuery = 'review';
  today.expanded.running = true;
  today.stop();
  auth.me.id = 'other';
  today.start();
  assert.equal(today.workQuery, '');
  assert.equal(today.expanded.running, undefined);
  today.stop();
});
