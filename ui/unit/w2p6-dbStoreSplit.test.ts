import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

// architecture-1-10: the DatabaseStore façade split its connections, schema
// tree, object operations, query runs and workbench persistence into
// lib/stores/database/*.svelte.ts. The parts share one open-generation token
// (`ConnEpochs`) instead of a private map on the façade. These drive the REAL
// parts against a fake host (the façade's reactive working set) and a scripted
// transport.

type Node = { id: string; label: string; kind: string; has_children?: boolean };

function setup() {
  const gets: Array<{ url: string; d: ReturnType<typeof deferred<unknown>> }> = [];
  const posts: Array<{ url: string; body: unknown; d: ReturnType<typeof deferred<unknown>> }> = [];
  const warned: string[] = [];
  const errors: string[] = [];
  const client = {
    api: {
      get: (url: string) => { const d = deferred<unknown>(); gets.push({ url, d }); return d.promise; },
      post: (url: string, body: unknown) => { const d = deferred<unknown>(); posts.push({ url, body, d }); return d.promise; },
    },
    isAbortError: () => false,
    ApiError: class extends Error {},
    dbCloseConnection: async () => {},
  };
  const imports = {
    'lib/api/client': client,
    'lib/toast.svelte': { toasts: { error() {}, success() {}, info() {}, warn: (t: string) => warned.push(t) } },
    'lib/toastError': { toastError: (title: string) => errors.push(title) },
    'lib/stores/workspace.svelte': { ws: { currentId: 'w1' } },
    'lib/stores/dbPrefs.svelte': { dbPrefs: {}, saveFlag() {} },
    'lib/poll': { mapLimit: async () => {}, pollWhileVisible: () => ({ stop() {} }) },
    'lib/clipboard': { copyTextOrThrow: async () => {} },
    'lib/router.svelte': { router: { module: 'database' } },
    'lib/stores/database/model': { KEEP_ALIVE_MS: 1, WARM_CONCURRENCY: 1, blankTab: () => ({}), isDbKind: () => true },
    'lib/confirm.svelte': { confirmer: { promptText: async (_m: string, o: { initial?: string }) => prompt.answer ?? o.initial ?? null } },
  };
  const prompt: { answer: string | null } = { answer: null };
  const dir = new URL('../src/lib/stores/database/', import.meta.url);
  const { ConnEpochs } = loadSource(new URL('connections.svelte.ts', dir), imports, {}, { relative: true });
  const { DbSchemaTreeStore } = loadSource(new URL('schemaTree.svelte.ts', dir), imports, {}, { relative: true });
  const objectOps = loadSource(new URL('objectOps.svelte.ts', dir), imports, {}, { relative: true });
  const { DbObjectOpsStore } = objectOps;

  const tabs: Array<{ statement: string; name?: string }> = [];
  const statuses: Array<[string, unknown]> = [];
  // The façade's working set the parts read and write (their `…Host` contract).
  const host: Record<string, any> = {
    selectedConnId: 'c1',
    openConnIds: ['c1'],
    selectedConn: { id: 'c1', kind: 'mysql' },
    schemaRoot: [] as Node[],
    childrenCache: new Map<string, Node[]>(),
    builderTablesCache: new Map(),
    expanded: new Set<string>(),
    loadingNodes: new Set<string>(),
    nodeFilters: new Map<string, string>(),
    schemaLoading: false,
    showCounts: false,
    activeDb: null,
    connBase: (id: string) => `/connections/${id}/db`,
    refreshCompletions: async () => {},
    conn: {
      mergeConnStatus: (id: string, s: unknown) => statuses.push([id, s]),
      setConnStatus: (id: string, s: unknown) => statuses.push([id, s]),
    },
    newTab: (statement: string) => { tabs.push({ statement }); },
    get tab() { return tabs[tabs.length - 1]; },
  };
  host.epochs = new ConnEpochs(() => host.openConnIds);
  host.tree = new DbSchemaTreeStore(host);
  host.objects = new DbObjectOpsStore(host);
  /** Close then re-open `id` — what `closeConnection` + `openConnection` do to the epoch. */
  const reconnect = (id: string) => {
    host.epochs.bump(id);
    host.openConnIds = host.openConnIds.filter((x: string) => x !== id);
    host.openConnIds = [...host.openConnIds, id];
  };
  return { host, gets, posts, tabs, statuses, warned, errors, reconnect, prompt, objectOps };
}

const db: Node = { id: 'db:shop', label: 'shop', kind: 'database', has_children: true };

test('failed expansion reports the cause once and allows an explicit retry', async () => {
  const h = setup();
  const inline: string[] = [];
  const first = h.host.tree.expand(db, (reason: string) => inline.push(reason));
  h.posts[0].d.reject({ status: 503, message: 'Schema temporarily unavailable' });
  await first;
  assert.deepEqual(inline, ['Schema temporarily unavailable']);
  assert.deepEqual(h.errors, []);
  assert.equal(h.host.expanded.has(db.id), false);
  assert.equal(h.host.loadingNodes.has(db.id), false);
  const retry = h.host.tree.expand(db);
  h.posts[1].d.resolve([]);
  await retry;
  assert.equal(h.host.expanded.has(db.id), true);
  assert.deepEqual(h.host.childrenCache.get(db.id), []);
});

test('a stale failure stays silent and an action outside the tree still reports an error', async () => {
  const h = setup();
  const first = h.host.tree.expand(db, () => assert.fail('stale expansion reached the view'));
  h.reconnect('c1');
  h.posts[0].d.reject(new Error('previous connection'));
  await first;
  h.host.expanded = new Set();
  const second = h.host.tree.expand(db);
  h.posts[1].d.reject(new Error('temporary outage'));
  await second;
  assert.deepEqual(h.errors, ['Couldn’t load children']);
});

test('a children response from before a reconnect is dropped; the new generation lands', async () => {
  const h = setup();
  const first = h.host.tree.expand(db);
  assert.equal(h.posts.length, 1);
  assert.ok(h.host.loadingNodes.has(db.id), 'the node shows as loading');

  h.reconnect('c1');
  h.posts[0].d.resolve([{ id: 'db:shop/table:stale', label: 'stale', kind: 'table' }]);
  await first;
  assert.equal(h.host.childrenCache.has(db.id), false, 'the stale generation wrote nothing');

  // The re-opened connection loads its own children, and those land.
  h.host.expanded = new Set();
  const second = h.host.tree.expand(db);
  h.posts[1].d.resolve([{ id: 'db:shop/table:orders', label: 'orders', kind: 'table' }]);
  await second;
  assert.deepEqual(h.host.childrenCache.get(db.id).map((n: Node) => n.label), ['orders']);
});

test('a schema root from before a reconnect neither replaces the tree nor touches status', async () => {
  const h = setup();
  h.host.schemaRoot = [db];
  const load = h.host.tree.refreshSchema();
  h.reconnect('c1');
  h.gets[0].d.resolve([{ id: 'db:other', label: 'other', kind: 'database' }]);
  await load;
  assert.deepEqual(h.host.schemaRoot.map((n: Node) => n.id), ['db:shop']);
  assert.deepEqual(h.statuses.map(([, s]) => (s as { phase: string }).phase), ['connecting'], 'only the start-of-load status, no "ready"');
  assert.equal(h.host.epochs.live('c1', 0), false);
  assert.equal(h.host.epochs.live('c1', 1), true);
});

test('a refresh after a drop removes the dropped table from the tree', async () => {
  const h = setup();
  const orders: Node = { id: 'db:shop/table:orders', label: 'orders', kind: 'table' };
  const users: Node = { id: 'db:shop/table:users', label: 'users', kind: 'table' };
  const opened = h.host.tree.expand(db);
  h.posts[0].d.resolve([orders, users]);
  await opened;
  assert.deepEqual(h.host.childrenCache.get(db.id).map((n: Node) => n.label), ['orders', 'users']);

  // Drop queues a reviewed statement in a new tab (it never runs on its own).
  await h.host.objects.dropObject(users);
  assert.match(h.tabs[0].statement, /^DROP TABLE .*users.*;$/);
  assert.equal(h.tabs[0].name, 'DROP users');
  assert.equal(h.warned[0], 'Review before running');

  // After the DROP ran, Refresh re-reads the tree from the server.
  const refreshed = h.host.tree.refreshSchema();
  assert.equal(h.host.childrenCache.size, 0, 'refresh drops the cached children');
  h.gets[0].d.resolve([db]);
  // The open database re-opens by itself (C-322) and re-reads its children.
  await new Promise((r) => setImmediate(r));
  h.posts[1].d.resolve([orders]);
  await refreshed;
  assert.equal(h.host.expanded.has(db.id), true);
  assert.deepEqual(h.host.childrenCache.get(db.id).map((n: Node) => n.label), ['orders'], 'the dropped table is gone');
  assert.equal(h.statuses.at(-1)?.[1] && (h.statuses.at(-1)![1] as { phase: string }).phase, 'ready');
});

test('tree Rename / Duplicate / database DDL per engine, prepared but never run (C-327, C-328, C-329)', async () => {
  const h = setup();
  const { renameTableSql, duplicateTableSql, databaseSql } = h.objectOps;
  assert.equal(renameTableSql('mysql', '`shop`.`o`', 'shop', 'or`ders', false), 'RENAME TABLE `shop`.`o` TO `shop`.`or``ders`;');
  assert.equal(renameTableSql('clickhouse', '`shop`.`o`', 'shop', 'orders', true), 'RENAME TABLE `shop`.`o` TO `shop`.`orders`;');
  assert.equal(renameTableSql('postgres', '"public"."o"', 'public', 'Or"ders', true), 'ALTER VIEW "public"."o" RENAME TO "Or""ders";');
  assert.match(duplicateTableSql('mysql', '`shop`.`o`', 'shop', 'o2'), /^CREATE TABLE `shop`\.`o2` LIKE `shop`\.`o`;\n.*\n-- INSERT INTO `shop`\.`o2` SELECT \* FROM `shop`\.`o`;$/);
  assert.match(duplicateTableSql('postgres', '"public"."o"', 'public', 'o2'), /^CREATE TABLE "public"\."o2" \(LIKE "public"\."o" INCLUDING ALL\);/);
  assert.match(duplicateTableSql('clickhouse', '`shop`.`o`', 'shop', 'o2'), /^CREATE TABLE `shop`\.`o2` AS `shop`\.`o`;/);
  assert.equal(databaseSql('mysql', 'new db', false), 'CREATE DATABASE `new db`;');
  assert.equal(databaseSql('postgres', 'audit', true), 'DROP SCHEMA "audit";');

  // The store prompts for the name, opens the statement in a tab and runs nothing.
  const orders: Node = { id: 'db:shop/table:orders', label: 'orders', kind: 'table' };
  h.prompt.answer = 'orders_v2';
  await h.host.objects.renameObject(orders);
  assert.equal(h.tabs.at(-1)!.statement, 'RENAME TABLE `shop`.`orders` TO `shop`.`orders_v2`;');
  h.prompt.answer = null; // accept the suggested name
  await h.host.objects.duplicateTable(orders);
  assert.match(h.tabs.at(-1)!.statement, /^CREATE TABLE `shop`\.`orders_copy` LIKE/);
  await h.host.objects.databaseDdl('shop');
  assert.equal(h.tabs.at(-1)!.statement, 'DROP DATABASE `shop`;');
  assert.equal(h.warned.at(-1), 'Review before running');
  assert.equal(h.posts.length + h.gets.length, 0, 'nothing reached the server');
});

// C-261: the tree's read command quotes a key the daemon would split differently.
test('redisReadCommand quotes keys holding a single quote', () => {
  const { host } = setup();
  assert.equal(host.objects.redisReadCommand('hash', "user:o'brien"), 'HGETALL "user:o\'brien"');
  assert.equal(host.objects.redisReadCommand('string', "'tmp'"), 'GET "\'tmp\'"');
  assert.equal(host.objects.redisReadCommand('string', 'plain:key'), 'GET plain:key');
});

const ordersNode: Node = { id: 'db:shop/table:orders', label: 'orders', kind: 'table' };
function browseHost() {
  const h = setup();
  const ran: string[] = [];
  const { host, tabs } = h;
  host.tabs = tabs;
  host.runs = { runQuery: () => ran.push(host.tab.statement) };
  host.setMainTab = () => {};
  host.switchTab = (i: number) => { host.activeTab = i; };
  return { ...h, ran };
}

test('Select Rows and preview start immediately without metadata or an implicit sort', async () => {
  for (const engine of ['mysql', 'postgres', 'clickhouse']) {
    const { host, posts, ran, tabs } = browseHost();
    host.selectedConn.kind = engine;
    const sql = engine === 'postgres' ? 'SELECT * FROM "shop"."orders"' : 'SELECT * FROM `shop`.`orders`';
    const first = host.objects.previewRows(ordersNode);
    assert.deepEqual(ran, [sql], engine);
    await first;
    await host.objects.previewRows(ordersNode);
    assert.equal(host.activeTab, 0);
    assert.equal(tabs.length, 1);
    await host.objects.selectRows(ordersNode);
    assert.equal(tabs.length, 2);
    assert.deepEqual(ran, [sql, sql]);
    assert.equal(posts.length, 0);
  }
});

test('cached keys do not add a sort and custom ORDER BY tabs stay untouched', async () => {
  const { host, posts, ran, tabs } = browseHost();
  const warm = host.objects.fetchObject(ordersNode.id);
  posts[0].d.resolve({ primary_key: ['id', 'line'] });
  await warm;
  const sql = 'SELECT * FROM `shop`.`orders`';
  host.newTab(sql + ' ORDER BY `id`');
  await host.objects.previewRows(ordersNode);
  assert.deepEqual(ran, [sql]);
  assert.equal(tabs[0].statement, sql + ' ORDER BY `id`');
  assert.equal(posts.length, 1);
});

test('a pre-refresh lookup cannot replace a newer primary key in the cache', async () => {
  const { host, posts } = browseHost();
  const old = host.objects.fetchObject(ordersNode.id);
  host.objects.invalidateCache('c1');
  const fresh = host.objects.fetchObject(ordersNode.id);
  posts[1].d.resolve({ primary_key: ['new_id'] });
  await fresh;
  posts[0].d.resolve({ primary_key: ['old_id'] });
  await old;
  assert.deepEqual(host.objects.peekObject(ordersNode.id).primary_key, ['new_id']);
});
