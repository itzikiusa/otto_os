import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { McpServerStatus } from '../src/lib/api/types.ts';
import { mcpReloadMessage, mcpReloadReport } from '../src/modules/threads/runtime/mcpReload.ts';
import { mcpServerRows, mcpSummary, type GovernedServer } from '../src/modules/threads/runtime/mcpServers.ts';

const calendar: GovernedServer = { name: 'Calendar', health_status: 'healthy', health_error: null, tools: 1 };
const configured = 'Configured in this workspace. Tools loaded in this thread may differ.';

test('a verified zero-tool reconnect can coexist with one configured workspace tool', () => {
  const before: McpServerStatus[] = [{ name: 'otto', source: 'otto', state: 'failed', reason: 'Disconnected' }];
  const report = mcpReloadReport(before, before);
  const rows = mcpServerRows(report.servers, [calendar], 'Codex');

  assert.equal(mcpReloadMessage(0), 'Otto reconnected. No tools are available.');
  assert.deepEqual(rows.find(row => row.name === 'Calendar'), {
    name: 'Calendar', from: 'Through Otto · 1 tool', status: 'Connected', tone: 'success', reason: configured,
  });
  assert.equal(rows.find(row => row.from === 'Otto')?.reason, null);
  assert.equal(mcpSummary(rows), 'MCP · 2 servers');
});

test('configured counts stay separate from prior connection reports and specific failures', () => {
  const servers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'connected' },
    { name: 'Standalone', source: 'cli', state: 'connected' },
    { name: 'Docs', source: 'workspace', state: 'connected' },
  ];
  const rows = mcpServerRows(servers, [
    { ...calendar, tools: 3 },
    { ...calendar, name: 'Notes', tools: 0 },
    { ...calendar, name: 'Search', health_status: 'unhealthy', health_error: 'Service offline' },
  ], 'Codex', true);
  const row = (name: string) => rows.find(r => r.name === name)!;
  assert.equal(row('Calendar').from, 'Through Otto · 3 tools');
  assert.equal(row('Calendar').status, 'Last reported connected');
  assert.equal(row('Calendar').reason, configured);
  assert.equal(row('Notes').status, 'No tools');
  assert.match(row('Notes').reason!, /None of its tools is turned on/);
  assert.equal(row('Search').reason, 'Service offline');
  assert.equal(row('Standalone').reason, null);
  assert.equal(row('Docs').reason, null);
  assert.equal(mcpSummary(rows), 'MCP · 6 servers · 2 need attention');
});
