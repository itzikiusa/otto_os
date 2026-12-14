import assert from 'node:assert/strict';
import test from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';

test('pending MCP reads follow live events even without the desktop triage watcher', async () => {
  const requests: ReturnType<typeof deferred<string[]>>[] = [];
  let change: (() => void) | undefined;
  let resync: (() => void) | undefined;
  const { mcpCpApi } = loadSource(new URL('../src/lib/api/mcp.ts', import.meta.url), {
    '../stores/approvalFeed.svelte': { approvalFeed: { user: 'u', owner: 'u', own() {}, publish: (rows: string[]) => rows } },
    './client': { api: { get(path: string, _signal: unknown, opts: { noDedupe?: boolean }) {
      assert.equal(path, '/mcp/approvals?status=pending');
      assert.equal(opts.noDedupe, true);
      const request = deferred<string[]>();
      requests.push(request);
      return request.promise;
    } } },
    '../live': { appLive: {
      on(types: string[], fn: () => void) {
        if (types.includes('mcp_approval_changed')) change = fn;
      },
      onResync(fn: () => void) { resync = fn; },
    } },
  });
  const read = () => mcpCpApi.cpPendingApprovals();
  const boot = read();
  assert.equal(read(), boot);
  requests[0].resolve([]);
  await boot;
  assert.deepEqual(await read(), []);
  assert.equal(requests.length, 1);

  // The first tool can ask immediately after the empty startup read.
  change!();
  const stale = read();
  assert.equal(requests.length, 2);
  resync!();
  const latest = read();
  assert.equal(requests.length, 3);
  requests[2].resolve(['second']);
  assert.deepEqual(await latest, ['second']);
  requests[1].resolve(['first']);
  await stale;
  assert.deepEqual(await read(), ['second']);
  assert.equal(requests.length, 3);
});
