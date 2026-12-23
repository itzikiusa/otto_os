// rc.7 should #8: a .sql file runs from the IDE editor on a saved connection, chosen once
// per file. The run goes through the DB Explorer's query route and guards unchanged: a
// production write is held until the Explorer's typed confirm, and is never re-sent with
// confirm_write when the person does not confirm.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { webcrypto } from 'node:crypto';
import { loadSource } from './sourceHarness.ts';

type Post = { url: string; body: Record<string, unknown> };

const CONNS = [
  { id: 'dev', name: 'orders-dev', kind: 'mysql', environment: 'dev', read_only: false },
  { id: 'prod', name: 'orders-prod', kind: 'mysql', environment: 'prod', read_only: false },
  { id: 'cache', name: 'cache', kind: 'redis', environment: 'dev', read_only: false },
];

function harness(opts: { pick?: string | null; typed?: 'confirmed' | 'declined' | 'mismatch'; confirmRun?: boolean } = {}) {
  const posts: Post[] = [];
  const store = new Map<string, string>();
  const asked: { options: string[] }[] = [];
  let guardedAsks = 0;
  const tabs: string[] = [];
  const api = {
    post: async (url: string, body: Record<string, unknown>) => {
      posts.push({ url, body });
      if (url.endsWith('/db/query') && /^\s*delete/i.test(String(body.statement)) && url.includes('/prod/') && !body.confirm_write) {
        throw new Error('write_blocked: production connection orders-prod: confirm the write');
      }
      return { columns: [{ name: 'n' }], rows: [[1]], elapsed_ms: 2 };
    },
  };
  const database = {
    connections: CONNS,
    connectionsError: null,
    rowLimit: 1000,
    loadConnections: async () => {},
    runs: { confirmGuardedWrite: async () => { guardedAsks += 1; return opts.typed ?? 'declined'; } },
  };
  const { ideSqlRun, sqlConnectionIdFor } = loadSource(new URL('../src/modules/ide/sql/ideSqlRun.svelte.ts', import.meta.url), {
    '../../../lib/api/client': { api, withDeadline: () => ({ signal: undefined, done() {} }), READ_DEADLINE_MS: 20_000 },
    './ideSqlStop': { sqlStopNote: (o?: string) => ({ tone: 'info', text: String(o) }) },
    '../../../lib/confirm.svelte': { confirmer: { choose: async (_m: string, o: { options: { label: string; value: string }[] }) => { asked.push({ options: o.options.map((x) => x.label) }); return { value: opts.pick === undefined ? 'dev' : opts.pick, remember: false }; } } },
    '../../../lib/loadError': { loadErrorText: (e: unknown) => String((e as Error)?.message ?? e) },
    '../../../lib/router.svelte': { router: { go() {} } },
    '../../../lib/storage': { lsGet: (k: string) => store.get(k) ?? null, lsSet: (k: string, v: string) => store.set(k, v) },
    '../../../lib/stores/database.svelte': { database },
    '../../../lib/stores/database/model': { isWriteBlocked: (e: unknown) => String((e as Error)?.message).startsWith('write_blocked:') },
    '../../../lib/stores/database/statement': { parseExplicitLimit: () => null },
    '../../../lib/toast.svelte': { toasts: { error() {}, info() {}, push() {} } },
    '../../../lib/sqlResultsPort': { confirmSqlRun: async () => opts.confirmRun ?? true },
    '../../../lib/id': { newId: () => webcrypto.randomUUID() },
    '../ideStore.svelte': { ide: { openBottomTab: (t: string) => tabs.push(t) } },
  }, { crypto: webcrypto, AbortController });
  return { sq: ideSqlRun, sqlConnectionIdFor, posts, asked, tabs, guardedAsks: () => guardedAsks };
}

const queries = (posts: Post[]) => posts.filter((p) => p.url.endsWith('/db/query'));

test('the first run of a file asks for a SQL connection once, then remembers it for that file', async () => {
  const h = harness();
  await h.sq.run('/repo/q.sql', 'SELECT 1');
  assert.equal(h.asked.length, 1);
  assert.deepEqual(h.asked[0].options, ['orders-dev', 'orders-prod · Production'], 'SQL engines only');
  assert.equal(h.sqlConnectionIdFor('/repo/q.sql'), 'dev');
  await h.sq.run('/repo/q.sql', 'SELECT 2');
  assert.equal(h.asked.length, 1, 'not asked again for the same file');
  assert.deepEqual(queries(h.posts).map((p) => [p.url, p.body.statement, p.body.confirm_write]), [
    ['/connections/dev/db/query', 'SELECT 1', false],
    ['/connections/dev/db/query', 'SELECT 2', false],
  ]);
  assert.equal(h.sq.result.rows[0][0], 1);
  assert.deepEqual(h.tabs, ['sql', 'sql']);
  await h.sq.run('/repo/other.sql', 'SELECT 3');
  assert.equal(h.asked.length, 2, 'another file asks for its own connection');
});

test('no connection picked: nothing runs', async () => {
  const h = harness({ pick: null });
  await h.sq.run('/repo/q.sql', 'SELECT 1');
  assert.equal(queries(h.posts).length, 0);
  assert.equal(h.sqlConnectionIdFor('/repo/q.sql'), null);
});

test('the Explorer\'s pre-run confirm declined: nothing runs', async () => {
  const h = harness({ confirmRun: false });
  await h.sq.run('/repo/q.sql', 'DELETE FROM orders');
  assert.equal(queries(h.posts).length, 0);
});

test('a production write is held by the daemon and only re-sent after the typed confirm', async () => {
  const h = harness({ pick: 'prod', typed: 'declined' });
  await h.sq.run('/repo/q.sql', 'DELETE FROM orders');
  assert.equal(h.guardedAsks(), 1);
  assert.deepEqual(queries(h.posts).map((p) => p.body.confirm_write), [false], 'never re-sent with confirm_write');
  assert.equal(h.sq.result, null);
  assert.match(h.sq.error, /not confirmed/);

  const ok = harness({ pick: 'prod', typed: 'confirmed' });
  await ok.sq.run('/repo/q.sql', 'DELETE FROM orders');
  assert.deepEqual(queries(ok.posts).map((p) => p.body.confirm_write), [false, true]);
  assert.equal(ok.sq.error, null);
});
