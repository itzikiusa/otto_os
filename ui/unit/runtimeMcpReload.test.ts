import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { McpServerStatus } from '../src/lib/api/types.ts';
import { mcpReloadMessage, mcpReloadReport, mcpReloadTarget } from '../src/modules/threads/runtime/mcpReload.ts';

const row = {
  id: 't1', workspace_id: 'w1', created_by: 'u1', provider: 'codex', status: 'idle', native_thread_id: 'n1',
} as const;
const view = {
  session: { status: 'ready' as const }, thread: { native_thread_id: 'n1' },
  requests: [], turns: [], queued: [], mcpServers: [{ name: 'otto', source: 'otto' as const, state: 'failed' as const }],
};
const allowed = mcpReloadTarget(row, view, 'u1', true, 'editor');

test('Only the owner with Agents Edit and a writable workspace can reconnect', () => {
  assert.ok(allowed);
  assert.equal(mcpReloadTarget(row, view, 'u2', true, 'admin'), null);
  assert.equal(mcpReloadTarget(row, view, 'u1', false, 'admin'), null);
  assert.equal(mcpReloadTarget(row, view, 'u1', true, 'viewer'), null);
  assert.equal(mcpReloadTarget(row, view, 'u1', true, undefined), null);
  assert.ok(mcpReloadTarget({ ...row, workspace_id: 'scratch' }, view, 'u1', true, undefined));
});

test('The same Codex identity can arrive on either surface, never from another or stopped thread', () => {
  const check = (r: Parameters<typeof mcpReloadTarget>[0], v: Parameters<typeof mcpReloadTarget>[1]) =>
    mcpReloadTarget(r, v, 'u1', true, 'editor');
  const noNative = { ...row, native_thread_id: undefined };
  assert.equal(check(noNative, view), allowed);
  assert.equal(check(row, { ...view, thread: null }), allowed);
  assert.equal(check(noNative, { ...view, thread: null }), null);
  assert.equal(check(row, { ...view, thread: { native_thread_id: 'other' } }), null);
  assert.notEqual(check({ ...row, id: 't2' }, view), allowed);
  assert.notEqual(check(noNative, { ...view, thread: { native_thread_id: 'n2' } }), allowed);
  assert.equal(check({ ...row, provider: 'claude' }, view), null);
  assert.equal(check(row, { ...view, session: { status: 'ready', provider: 'claude' } }), null);
  assert.equal(check(row, undefined), null);
  for (const status of ['starting', 'working', 'awaiting_permission', 'dormant', 'closed'] as const)
    assert.equal(check({ ...row, status }, view), null);
  for (const status of ['starting', 'running', 'waiting', 'stopped', 'error'] as const)
    assert.equal(check(row, { ...view, session: { status } }), null);
});

test('Pending questions, turns or background work prevent a reload even on a stale idle row', () => {
  const check = (v: Parameters<typeof mcpReloadTarget>[1]) => mcpReloadTarget(row, v, 'u1', true, 'admin');
  assert.equal(check({ ...view, requests: [{ status: 'pending' }] }), null);
  assert.equal(check({ ...view, queued: [{ id: 'waiting' }] }), null);
  assert.equal(check({ ...view, turns: [{ status: 'running' }] }), null);
  assert.equal(check({ ...view, turns: [{ status: 'pending' }] }), null);
  assert.equal(check({ ...view, session: {
    status: 'ready', background_tasks: [{ id: 'task', label: 'Busy', kind: 'agent', started_at: '' }],
  } }), null);
  assert.equal(check({ ...view, requests: [{ status: 'resolved' }], turns: [{ status: 'completed' }] }), allowed);
});

test('Only the enabled Otto server qualifies, even if another server has the same name', () => {
  const check = (mcpServers: McpServerStatus[]) =>
    mcpReloadTarget(row, { ...view, mcpServers }, 'u1', true, 'admin');
  assert.equal(check([]), null);
  for (const source of ['cli', 'workspace'] as const) assert.equal(check([{ name: 'otto', source, state: 'connected' }]), null);
  assert.equal(check([{ name: 'other', source: 'otto', state: 'failed' }]), null);
  for (const state of ['disabled', 'unsupported'] as const) assert.equal(check([{ name: 'otto', source: 'otto', state }]), null);
  assert.equal(check([{ name: 'otto', source: 'otto', state: 'connected' }]), allowed);
});

test('A verified connection can have no tools. Missing or malformed counts never claim success', () => {
  assert.match(mcpReloadMessage(0), /No tools are available/);
  assert.match(mcpReloadMessage(1), /1 tool is available/);
  assert.match(mcpReloadMessage(2), /2 tools are available/);
  for (const count of [-1, 1.5, NaN, Infinity, Number.MAX_SAFE_INTEGER + 1]) {
    assert.throws(() => mcpReloadMessage(count), /confirm the tool count/);
  }
});

test('Only the original Otto report can be updated by a verified reply. Later snapshots take precedence', () => {
  const before: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Prior failure' },
    { name: 'otto', source: 'cli', state: 'failed' },
  ];
  const { servers, changed } = mcpReloadReport(before, before);
  assert.equal(changed, false);
  assert.deepEqual(servers[0], { name: 'otto', source: 'otto', state: 'connected' });
  assert.equal(before[0].reason, 'Prior failure');
  assert.equal(servers[1], before[1]);
  assert.equal(mcpReloadReport(servers, before).changed, false);
  const newer = before.slice();
  const report = mcpReloadReport(newer, before);
  assert.equal(report.servers, newer);
  assert.equal(report.changed, true);
  assert.equal(mcpReloadReport(before).servers, before);
});
