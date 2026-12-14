import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { McpServerStatus } from '../src/lib/api/types.ts';
import { mcpServerRows, mcpSummary, type GovernedServer } from '../src/modules/threads/runtime/mcpServers.ts';

const governed: GovernedServer[] = [
  { name: 'Calendar', health_status: 'healthy', health_error: null, tools: 1 },
  { name: 'Notes', health_status: 'healthy', health_error: null, tools: 0 },
  { name: 'Search', health_status: 'unhealthy', health_error: 'Service offline', tools: 2 },
];

test('a prior connected report qualifies only Otto and rows inheriting its status', () => {
  const servers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'connected' },
    { name: 'Standalone', source: 'cli', state: 'connected' },
    { name: 'Docs', source: 'workspace', state: 'connected' },
  ];
  const original = structuredClone({ servers, governed });
  const current = mcpServerRows(servers, governed, 'Codex');
  const previous = mcpServerRows(servers, governed, 'Codex', true);
  assert.deepEqual(previous, current.map(row =>
    row.name === 'otto' || row.name === 'Calendar'
      ? { ...row, status: 'Last reported connected', tone: 'dim' }
      : row));
  assert.equal(previous.find(row => row.name === 'Search')?.reason, 'Service offline');
  assert.equal(previous.find(row => row.name === 'Notes')?.status, 'No tools');
  assert.equal(previous.find(row => row.name === 'Calendar')?.from, 'Through Otto · 1 tool');
  assert.equal(mcpSummary(previous), mcpSummary(current));
  assert.deepEqual({ servers, governed }, original);
  assert.deepEqual(mcpServerRows(servers, governed, 'Codex', false), current);
  assert.equal(current.filter(row => row.status === 'Connected' && row.tone === 'success').length, 4);
});

test('a matching name alone or an unrelated Otto source never qualifies an independent success', () => {
  for (const server of [
    { name: 'otto', source: 'cli', state: 'connected' },
    { name: 'otto', source: 'workspace', state: 'connected' },
    { name: 'other', source: 'otto', state: 'connected' },
  ] satisfies McpServerStatus[]) {
    const rows = mcpServerRows([server], [], 'Codex', true);
    assert.equal(rows[0].status, 'Connected');
    assert.equal(rows[0].tone, 'success');
  }
});

test('a stale note never overwrites specific non-connected states or their reasons', () => {
  for (const state of ['starting', 'added', 'needs_auth', 'failed', 'disabled', 'unsupported'] as const) {
    const servers: McpServerStatus[] = [{ name: 'otto', source: 'otto', state, reason: 'Original report' }];
    assert.deepEqual(mcpServerRows(servers, governed, 'Codex', true), mcpServerRows(servers, governed, 'Codex'));
  }
});
