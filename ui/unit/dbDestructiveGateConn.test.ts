// The DB Explorer's pre-run confirm for a named connection (an IDE .sql file's), not only
// the Explorer's selected one: destructive SQL on an unguarded connection asks; on a
// production one the daemon's typed confirm decides (asking twice teaches click-through).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

function gate(selectedConn: Record<string, unknown> | null) {
  const asked: string[] = [];
  const mod = loadSource(new URL('../src/modules/database/destructive-gate.ts', import.meta.url), {
    '../../lib/confirm.svelte': { confirmer: { ask: async (_m: string, o: { title: string }) => { asked.push(o.title); return true; } } },
    '../../lib/stores/database.svelte': { database: { selectedConn } },
    '../../lib/stores/database/runSafety.svelte': { runSafety: { confirmDestructive: true } },
  }, {}, { relative: true });
  return { confirmRun: mod.confirmRun as (sql: string, conn?: unknown) => Promise<boolean>, asked };
}

const dev = { kind: 'mysql', name: 'orders-dev', environment: 'dev', read_only: false };
const prod = { kind: 'mysql', name: 'orders-prod', environment: 'prod', read_only: false };

test('a named unguarded connection asks before a destructive statement, whatever the Explorer has selected', async () => {
  const g = gate(prod);
  assert.equal(await g.confirmRun('DELETE FROM orders', dev), true);
  assert.deepEqual(g.asked, ['Run a destructive statement?']);
});

test('a named production connection leaves the write to the daemon\'s typed confirm', async () => {
  const g = gate(dev);
  assert.equal(await g.confirmRun('DELETE FROM orders', prod), true);
  assert.deepEqual(g.asked, []);
});

test('without a named connection the Explorer\'s selected one decides, as before', async () => {
  const g = gate(dev);
  await g.confirmRun('DELETE FROM orders');
  assert.deepEqual(g.asked, ['Run a destructive statement?']);
  const p = gate(prod);
  await p.confirmRun('DELETE FROM orders');
  assert.deepEqual(p.asked, []);
});
