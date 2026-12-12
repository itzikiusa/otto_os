import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { Session, TurnItem } from '../src/lib/api/types';
import { loadSource } from './sourceHarness.ts';

const { nativeTaskKind, externalSessionKind, indexDelegatedSessions, delegatedTree } = loadSource(
  new URL('../src/modules/threads/threadDelegation.ts', import.meta.url), {}, {}, { relative: true },
);
const { nativeTaskRows } = loadSource(
  new URL('../src/modules/threads/runtime/nativeTaskRows.ts', import.meta.url), {}, {}, { relative: true },
);

test('native tasks and delegates carry distinct labels even when using the same provider', () => {
  assert.deepEqual({ ...nativeTaskKind }, {
    kind: 'internal', sidebarLabel: 'Subagent', label: 'Internal · Subagent', title: 'Internal subagent',
  });
  assert.deepEqual({ ...externalSessionKind('codex', 'claude') }, {
    kind: 'external', sidebarLabel: 'Codex', label: 'External · Codex', title: 'External Codex session',
  });
  assert.deepEqual({ ...externalSessionKind('claude', 'claude') }, {
    kind: 'external', sidebarLabel: 'Session', label: 'External · Claude Code', title: 'External Claude Code session',
  });
});

test('linked sessions include live and archived children once, without flattening grandchildren', () => {
  const row = (id: string, extra = {}): Session => ({ id, ...extra }) as Session;
  const root = row('root', { meta: { root_session_id: 'root' } });
  const delegated = row('by', { meta: { delegated_by: 'root' } });
  const runtime = row('rt', { parent_id: 'root' });
  const worker = row('worker', { archived: true, meta: { root_session_id: 'root' } });
  const grandchild = row('grand', { meta: { parent_session_id: 'rt', root_session_id: 'root' } });
  const groups = indexDelegatedSessions([root, delegated, runtime, worker, grandchild, runtime, row('unlinked')]);
  assert.deepEqual(Array.from(groups.get('root')), [delegated, runtime, worker]);
  assert.deepEqual(Array.from(groups.get('rt')), [grandchild]);
  assert.equal(groups.has('worker'), false);
});

test('Otto personal-agent delegation is an external call alongside native Agent tasks', () => {
  const tool = (id: string, name: string): TurnItem => ({
    id, type: 'dynamic_tool', tool_name: name, status: 'completed', input: { description: id },
  }) as TurnItem;
  const rows = nativeTaskRows([
    tool('native worker', 'Agent'),
    tool('delegated worker', 'mcp__otto__otto_personal_agent_delegate'),
  ], []);
  assert.deepEqual(Array.from(rows, (r: { label: string }) => r.label), ['native worker']);
});

test('the conversation roster includes descendants once and excludes flows and cyclic links to the root', () => {
  const root = { id: 'lead', parent_id: 'nested' };
  const parent = { title: 'Parent', id: 'parent', parent_id: 'lead' };
  const nested = { id: 'nested', parent_id: 'parent' };
  const flow = { id: 'flow', meta: { source: 'thread_flow', root_session_id: 'lead' } };
  const groups = indexDelegatedSessions([root, parent, nested, flow, parent]);
  const rows = delegatedTree(groups, 'lead');
  assert.deepEqual(Array.from(rows, (entry: {child: Session}) => entry.child.id), ['parent', 'nested']);
  assert.equal(rows[1].via, 'Parent');
});
