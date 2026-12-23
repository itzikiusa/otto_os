import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mcpView, TABS } from '../src/modules/mcp/mcpRoutes.ts';

const tab = (path: string) => mcpView(path.split('/').slice(1)).tab;

test('three tabs', () => {
  assert.deepEqual(TABS.map((t) => t.label), ['Requests', 'Access', 'Connections']);
});

test('every older MCP address still opens its part', () => {
  for (const path of ['mcp', 'mcp/home', 'mcp/home/ap1', 'mcp/activity', 'mcp/requests', 'mcp/unknown']) {
    assert.deepEqual(mcpView(path.split('/').slice(1)), { tab: 'requests', part: 'all' }, path);
  }
  assert.deepEqual(mcpView(['approvals']), { tab: 'requests', part: 'queue' });
  assert.deepEqual(mcpView(['audit']), { tab: 'requests', part: 'history' });
  for (const path of ['mcp/otto', 'mcp/tools', 'mcp/access', 'mcp/profiles']) assert.equal(tab(path), 'access', path);
  assert.deepEqual(mcpView(['profiles']), { tab: 'access', part: 'profiles' });
  for (const path of ['mcp/servers', 'mcp/servers/rules', 'mcp/servers/01ABC', 'mcp/connections', 'mcp/connections/clients']) assert.equal(tab(path), 'connections', path);
});

test('Connections: a server by its link, the policies drawer, the clients page', () => {
  assert.deepEqual(mcpView(['servers']), { tab: 'connections', clients: false, server: null, rules: false, open: false });
  assert.deepEqual(mcpView(['servers', '01ABC']), { tab: 'connections', clients: false, server: '01ABC', rules: false, open: true });
  assert.deepEqual(mcpView(['servers', 'rules']), { tab: 'connections', clients: false, server: null, rules: true, open: true });
  assert.deepEqual(mcpView(['connections']), { tab: 'connections', clients: true, server: null, rules: false, open: false });
  assert.deepEqual(mcpView(['connections', 'clients']), { tab: 'connections', clients: true, server: null, rules: false, open: true });
});
