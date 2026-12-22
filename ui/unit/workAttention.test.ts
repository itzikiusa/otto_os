import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Notice, McpApproval } from '../src/lib/api/types';
import { collectWork, noticeEvent } from '../src/lib/workAttention.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const notice: Notice = {
  id: 'n', source_key: 'automation:workflow_approval:r1:gate', kind: 'system', severity: 'warn', read: false,
  created_at: '2026-12-01T10:00:00Z', title: 'Review', body: 'Private',
  action: { type: 'open_route', route: 'workflows/a/runs/r1', workspace_id: 'w' },
};

test('approval aliases fold by explicit ID, keeping independent requests in one session distinct', () => {
  const noticeFor = (source_key: string) => noticeEvent({ ...notice, source_key });
  for (const source of ['mcp_approval:a', 'approval:a', 'mcp:approval:a']) assert.equal(noticeFor(source)?.id, 'approval:a');
  assert.notEqual(noticeFor('session:a:waiting')?.id, noticeFor('approval:a')?.id);
  assert.equal(noticeFor('session:a:tasks_done')?.label, 'Finished');
  assert.equal(noticeFor('automation:wf_hold:r1')?.label, 'Blocked');
  assert.equal(noticeFor('automation:workflow:r1')?.label, 'Failed');
  assert.equal(noticeFor('factory:item:i1')?.label, 'Blocked', 'a work item that needs the person');
  assert.equal(noticeEvent({ ...notice, source_key: 'factory:run:r1', severity: 'error' })?.label, 'Failed');
  assert.equal(noticeEvent({ ...notice, source_key: null, action: { type: 'open_route', route: 'git/apps/pr/7', workspace_id: 'w' } })?.label, 'Review');
  assert.equal(noticeEvent({ ...notice, action: null }), null);
});

test('work belongs to its workspace and run. The current server revision owns the snooze', () => {
  const newer = { ...notice, id: 'new', created_at: '2026-12-01T10:01:00Z' };
  const other: Notice = { ...notice, id: 'other', action: { type: 'open_route', route: 'workflows/a/runs/r1', workspace_id: 'other' } };
  const first = collectWork([notice])[0];
  const rows = collectWork([newer, notice, other]);
  assert.equal(rows.length, 2);
  assert.equal(rows[0].notice.id, newer.id);
  assert.deepEqual(rows[0].ids, ['new', 'n']);
  assert.notEqual(first.revision, rows[0].revision);
  assert.equal(rows[1].workspace, 'other');
});

test('a decision invalidates a racing pending-list response, then a stale replay cannot re-add the request', async () => {
  const auth = { me: { id: 'viewer' }, can: () => true };
  const values = new Map<string, string>();
  const { approvalFeed } = loadSource(new URL('../src/lib/stores/approvalFeed.svelte.ts', import.meta.url), {
    './auth.svelte': { auth }, './now.svelte': { nowMinute: () => 0 },
    '../storage': { lsGet: (k: string) => values.get(k), lsSet: (k: string, v: string) => values.set(k, v) },
  });
  const first = deferred<McpApproval[]>(), decision = deferred<McpApproval>();
  const row = { id: 'request', status: 'pending', title: 'Private', args_redacted_json: 'Sensitive' } as McpApproval;
  let attempt = 0;
  const { mcpCpApi } = loadSource(new URL('../src/lib/api/mcp.ts', import.meta.url), {
    '../stores/approvalFeed.svelte': { approvalFeed },
    '../live': { appLive: { on() {}, onResync() {} } },
    './client': { api: { get: async () => ++attempt === 1 ? first.promise : [row, row], post: () => decision.promise } },
  });
  const reading = mcpCpApi.cpPendingApprovals();
  const posting = mcpCpApi.cpDecide(row.id, { approved: false });
  assert.equal(approvalFeed.busy[row.id], 'deny');
  await assert.rejects(mcpCpApi.cpDecide(row.id, { approved: true }), /already in progress/);
  decision.resolve({ ...row, status: 'denied' });
  await posting;
  first.resolve([row]);
  await reading;
  await mcpCpApi.cpPendingApprovals();
  assert.equal(approvalFeed.snapshot.length, 0);
  assert.equal(approvalFeed.busy[row.id], undefined);
  approvalFeed.setLater('approval:request', true);
  assert.doesNotMatch([...values.values()].join(''), /Private|Sensitive/);
  auth.me.id = 'other';
  await mcpCpApi.cpPendingApprovals();
  assert.equal(attempt, 3);
  assert.equal(approvalFeed.snapshot.length, 1);
});
