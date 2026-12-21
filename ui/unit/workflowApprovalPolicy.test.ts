import test from 'node:test';
import assert from 'node:assert/strict';
import { approvalBlock, approvalOwners, pendingApprovalCopy, waitingForOwner } from '../src/modules/workflows/approvalPolicy.ts';

const first = { id: 'request1', generation: 0, owner_id: 'amy', owner_name: 'Amy', deadline_ms: 1200, route_rejection: false };

test('assigned gates identify the actor by ID and expire exactly at their deadline', () => {
  assert.equal(approvalBlock(first, 'amy', 1199), '');
  assert.equal(waitingForOwner(first, 'amy'), '');
  assert.equal(waitingForOwner(first, 'other'), 'Amy');
  assert.match(approvalBlock(first, 'Amy', 1199), /Only the assigned/);
  assert.match(approvalBlock(first, undefined, 1199), /Only the assigned/);
  assert.match(approvalBlock(first, 'amy', 1200), /expired/);
  assert.match(approvalBlock(first, 'amy', 1400), /expired/);
  assert.equal(approvalBlock({ ...first, id: 'request2', generation: 1, deadline_ms: 2600 }, 'amy', 1400), '');
  assert.equal(approvalBlock({ ...first, owner_id: null }, 'other', 1199), '');
});

test('owner choices exclude viewers, preserve distinct users with duplicate names and include the signed-in admin', () => {
  const choices = approvalOwners([
    { user_id: 'ed', role: 'editor', display_name: 'Sam', username: 'sam.e' },
    { user_id: 'ad', role: 'admin', display_name: 'Sam', username: 'sam.a' },
    { user_id: 'reader', role: 'viewer', display_name: 'Reader', username: 'reader' },
  ], { id: 'root', display_name: 'Root', username: 'root', is_root: true, disabled: false, created_at: '' });
  assert.deepEqual(choices?.map(x => x.id), ['root', 'ed', 'ad']);
  assert.notEqual(choices?.[1].label, choices?.[2].label);
});

test('pausing warns only for this workflow’s waiting runs, including older runs, and fails visibly on read errors', () => {
  const gate = { workflow_id: 'wf', status: 'running' as const, waiting_approval: true };
  const clear = [{ ...gate, workflow_id: 'other' }, { ...gate, status: 'success' as const }, ...Array(60).fill({ ...gate, waiting_approval: false })];
  assert.equal(pendingApprovalCopy('wf', clear), '');
  assert.match(pendingApprovalCopy('wf', [...clear, gate]), /1 run is waiting for approval/);
  assert.match(pendingApprovalCopy('wf', [gate, ...clear, gate]), /2 runs are waiting for approval/);
  assert.match(pendingApprovalCopy('wf', null), /couldn’t check/);
});

test('declining a pending-approval warning sends no trigger update, confirming sends only the selected revision once', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  const row = { id: 'tr1', kind: 'schedule', enabled: true, revision: 11 };
  const writes: string[] = [], dialogs: string[] = [];
  let proceed = false;
  const ctx = componentFunctions(new URL('../src/modules/workflows/TriggersPanel.svelte', import.meta.url), ['toggle'], {
    toggling: null, alive: true, workflowId: 'wf', workflowName: 'Release', triggers: [row], mutationSeq: 0, ontriggers: undefined,
    KIND_LABEL: { schedule: 'Schedule' },
    pendingApprovalWarning: async (id: string) => pendingApprovalCopy(id, [{ workflow_id: 'wf', status: 'running', waiting_approval: true }]),
    confirmer: { ask: async (message: string) => { dialogs.push(message); return proceed; } },
    api: { patch: async (path: string, body: unknown) => { writes.push(path + JSON.stringify(body)); return { ...row, enabled: false }; } },
  });
  await ctx.toggle(row);
  assert.equal(writes.length, 0);
  assert.equal(ctx.triggers[0].enabled, true);
  assert.match(dialogs[0], /Release.*1 run is waiting/);
  proceed = true;
  await Promise.all([ctx.toggle(row), ctx.toggle(row)]);
  assert.deepEqual(writes, ['/workflow-triggers/tr1{"enabled":false,"expected_revision":11}']);
  assert.equal(ctx.triggers[0].enabled, false);
});
