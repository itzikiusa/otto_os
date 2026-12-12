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

test('one DELETE offers Count rows: the count runs read-only and the confirm says it (C-008)', async () => {
  const asked: string[] = [];
  const posts: any[] = [];
  const mod = loadSource(new URL('../src/modules/database/destructive-gate.ts', import.meta.url), {
    '../../lib/confirm.svelte': {
      confirmer: {
        ask: async (m: string) => { asked.push(m); return true; },
        choose: async (_m: string, o: { options: { value: string }[] }) => ({ value: o.options[0].value, remember: false }),
      },
    },
    '../../lib/api/client': { api: { post: async (path: string, body: unknown) => { posts.push({ path, body }); return { columns: ['c'], rows: [[1204]] }; } } },
    '../../lib/stores/database.svelte': { database: { selectedConn: dev, activeDb: 'shop', connBase: (id: string) => `/connections/${id}/db` } },
    '../../lib/stores/database/runSafety.svelte': { runSafety: { confirmDestructive: true } },
  }, {}, { relative: true });
  assert.equal(await mod.confirmRun('DELETE FROM orders', dev, 'c1'), true);
  assert.equal(posts.length, 1);
  assert.equal(posts[0].path, '/connections/c1/db/query');
  assert.equal(posts[0].body.read_only, true);
  assert.equal(posts[0].body.node, 'shop');
  let changed = false;
  const target = { label: 'Staging', activeDb: 'orders', current: () => false, onChanged: () => { changed = true; } };
  assert.equal(await mod.confirmRun('DELETE FROM orders', dev, 'c1', target), false);
  assert.equal(changed, true);
  assert.equal(posts.length, 1, 'do not issue a preview query after a target change');
  assert.equal(posts[0].body.statement, 'SELECT COUNT(*) FROM (\nSELECT * FROM orders\n) AS otto_preview');
  assert.match(asked[0], /It touches 1,?204 rows right now\./);
});
