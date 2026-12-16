// Unit tests for DB UX & perf fixes:
// - DbSchemaTreeStore.refreshNode (scoped node invalidation + reload without collapsing siblings)
// - isSavedQueryDirty + discardConfirmPrompt + QueryEditor okToDiscard & ⌘S/⇧⌘S save behavior
// - SchemaTree openHit parity with tree onClick + per-node Refresh calling refreshNode
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { discardConfirmPrompt } from '../src/modules/database/queryTabClose.ts';

type Node = { id: string; label: string; kind: string; has_children?: boolean };

function setupTree(root: Node[] = []) {
  const posts: Array<{ url: string; body: any; d: ReturnType<typeof deferred<unknown>> }> = [];
  let completionsRefreshed = 0;
  const client = {
    api: {
      get: () => Promise.resolve(root),
      post: (url: string, body: unknown) => {
        const d = deferred<unknown>();
        posts.push({ url, body, d });
        return d.promise;
      },
    },
    isAbortError: () => false,
    ApiError: class extends Error {},
    dbCloseConnection: async () => {},
  };
  const imports = {
    'lib/api/client': client,
    'lib/toast.svelte': { toasts: { error() {}, success() {}, info() {}, warn() {} } },
    'lib/toastError': { toastError() {} },
    'lib/stores/workspace.svelte': { ws: { currentId: 'w1' } },
    'lib/stores/dbPrefs.svelte': { dbPrefs: {}, saveFlag() {} },
    'lib/poll': { mapLimit: async () => {}, pollWhileVisible: () => ({ stop() {} }) },
    'lib/router.svelte': { router: { module: 'database' } },
    'lib/stores/database/model': { KEEP_ALIVE_MS: 1, WARM_CONCURRENCY: 1, blankTab: () => ({}), isDbKind: () => true },
  };
  const dir = new URL('../src/lib/stores/database/', import.meta.url);
  const { ConnEpochs } = loadSource(new URL('connections.svelte.ts', dir), imports, {}, { relative: true });
  const { DbSchemaTreeStore } = loadSource(new URL('schemaTree.svelte.ts', dir), imports, {}, { relative: true });

  const host: Record<string, any> = {
    selectedConnId: 'c1',
    openConnIds: ['c1'],
    schemaRoot: [] as Node[],
    childrenCache: new Map<string, Node[]>(),
    builderTablesCache: new Map<string, unknown[]>(),
    expanded: new Set<string>(),
    loadingNodes: new Set<string>(),
    nodeFilters: new Map<string, string>(),
    schemaLoading: false,
    showCounts: false,
    activeDb: null,
    connBase: (id: string) => `/connections/${id}/db`,
    refreshCompletions: async () => { completionsRefreshed++; },
    conn: { mergeConnStatus() {}, setConnStatus() {} },
  };
  host.epochs = new ConnEpochs(() => host.openConnIds);
  host.tree = new DbSchemaTreeStore(host);
  return { host, posts, completionsRefreshed: () => completionsRefreshed };
}

test('refreshNode invalidates only target node + descendants, reloads them, and preserves sibling schemas', async () => {
  const { host, posts, completionsRefreshed } = setupTree();
  const dbA: Node = { id: 'db:a', label: 'a', kind: 'database', has_children: true };
  const folderATables: Node = { id: 'db:a/folder:tables', label: 'Tables', kind: 'folder', has_children: true };
  const tableOld: Node = { id: 'db:a/table:old_t', label: 'old_t', kind: 'table', has_children: true };
  const tableNew: Node = { id: 'db:a/table:new_t', label: 'new_t', kind: 'table', has_children: true };
  const dbB: Node = { id: 'db:b', label: 'b', kind: 'database', has_children: true };
  const tableB: Node = { id: 'db:b/table:keep', label: 'keep', kind: 'table', has_children: true };

  // Seed both db:a (with nested expanded folder + expanded table) and sibling db:b.
  host.schemaRoot = [dbA, dbB];
  host.childrenCache = new Map([
    [dbA.id, [folderATables]],
    [folderATables.id, [tableOld]],
    [tableOld.id, [{ id: 'db:a/table:old_t/col:id', label: 'id', kind: 'column' }]],
    [dbB.id, [tableB]],
  ]);
  host.builderTablesCache = new Map([
    [dbA.id, [{ label: 'old_t', path: tableOld.id, kind: 'table' }]],
    [dbB.id, [{ label: 'keep', path: tableB.id, kind: 'table' }]],
  ]);
  host.expanded = new Set([dbA.id, folderATables.id, tableOld.id, dbB.id]);

  const run = host.tree.refreshNode(dbA);
  // Immediately: db:a + its descendants dropped; db:b untouched in cache, builder cache, and expanded.
  assert.equal(host.childrenCache.has(dbA.id), false);
  assert.equal(host.childrenCache.has(folderATables.id), false);
  assert.equal(host.childrenCache.has(tableOld.id), false);
  assert.equal(host.childrenCache.has(dbB.id), true, 'sibling db:b cache preserved');
  assert.equal(host.builderTablesCache.has(dbA.id), false);
  assert.equal(host.builderTablesCache.has(dbB.id), true, 'sibling builder cache preserved');
  assert.equal(host.expanded.has(dbB.id), true, 'sibling db:b stays expanded');
  assert.equal(host.expanded.has(dbA.id), true, 'refreshed node stays expanded');
  assert.equal(completionsRefreshed(), 1);

  // Resolve db:a children (folderATables still exists).
  assert.equal(posts.length, 1);
  assert.equal(posts[0].body.path, dbA.id);
  posts[0].d.resolve([folderATables]);
  await new Promise((r) => setImmediate(r));

  // Previously-expanded folderATables reloads automatically.
  assert.equal(posts.length, 2);
  assert.equal(posts[1].body.path, folderATables.id);
  posts[1].d.resolve([tableNew]);
  await run;

  assert.deepEqual(host.childrenCache.get(folderATables.id).map((n: Node) => n.label), ['new_t']);
  assert.equal(host.expanded.has(folderATables.id), true, 'still-present descendant stays expanded');
  assert.equal(host.expanded.has(tableOld.id), false, 'dropped descendant removed from expanded');
  assert.equal(host.expanded.has(dbB.id), true, 'sibling schema still expanded after reload');
  assert.deepEqual(host.childrenCache.get(dbB.id).map((n: Node) => n.label), ['keep']);
});

test('isSavedQueryDirty compares linked tab statement against savedQueries map', () => {
  const { isSavedQueryDirty } = loadSource(new URL('../src/lib/stores/database/model.ts', import.meta.url), {
    '../../api/client': { ApiError: class extends Error {} },
    '../../database/sql-util': { defaultVarSpec: () => ({ value: '', type: 'string', escape: true }) },
    '../../editor-history': { forgetEditorState() {} },
    '../../database/grid-tab-state': { dropGridState() {} },
    '../db-result-budget': { resultBudget: { forget() {} } },
    '../../id': { newId: () => 'u1' },
  });
  const saved = new Map([['q1', 'SELECT 1']]);
  assert.equal(isSavedQueryDirty({ savedQueryId: undefined, statement: 'SELECT 1' }, saved), false);
  assert.equal(isSavedQueryDirty({ savedQueryId: 'q1', statement: 'SELECT 1' }, saved), false);
  assert.equal(isSavedQueryDirty({ savedQueryId: 'q1', statement: 'SELECT 2' }, saved), true);
  assert.equal(isSavedQueryDirty({ savedQueryId: 'missing', statement: 'SELECT 2' }, saved), false);
  // C-144: a tab that never touched its text is not dirty when the list moved on.
  assert.equal(isSavedQueryDirty({ savedQueryId: 'q1', statement: 'SELECT 0', savedBase: 'SELECT 0' }, saved), false);
  assert.equal(isSavedQueryDirty({ savedQueryId: 'q1', statement: 'SELECT 9', savedBase: 'SELECT 0' }, saved), true);
});

test('discardConfirmPrompt covers grid edits, single/multiple dirty saved queries, and combined cases', () => {
  assert.equal(discardConfirmPrompt(0, []), null);
  assert.match(discardConfirmPrompt(2, [])!.title, /Discard 2 changes/);
  assert.match(discardConfirmPrompt(0, ['Orders'])!.title, /Discard edits to “Orders”/);
  assert.match(discardConfirmPrompt(0, ['Orders', 'Users'])!.title, /2 saved queries/);
  const both = discardConfirmPrompt(1, ['Orders'])!;
  assert.equal(both.title, 'Discard unsaved changes?');
  assert.match(both.body, /1 un-applied change.*Orders/);
});

test('QueryEditor okToDiscard confirms before closing a tab with unsaved edits to a linked saved query', async () => {
  const asked: Array<{ body: string; opts: any }> = [];
  const savedById = new Map([['q1', 'SELECT 1'], ['q2', 'SELECT 2']]);
  const cleanTab = { uid: 'u1', name: 'Orders', savedQueryId: 'q1', statement: 'SELECT 1' };
  const dirtyTab = { uid: 'u2', name: 'Orders', savedQueryId: 'q1', statement: 'SELECT 1 LIMIT 5' };
  const dirtyTab2 = { uid: 'u3', name: 'Users', savedQueryId: 'q2', statement: 'SELECT * FROM users' };
  const unlinkedTab = { uid: 'u4', name: 'Scratch', statement: 'SELECT 42' };

  const ctx = componentFunctions(
    new URL('../src/modules/database/QueryEditor.svelte', import.meta.url),
    ['pendingEditsFor', 'unappliedEdits', 'okToDiscard'],
    {
      database: { tab: cleanTab, livePendingEdits: 0 },
      isSavedDirty: (t: any) => {
        if (!t.savedQueryId) return false;
        const s = savedById.get(t.savedQueryId);
        return s !== undefined && t.statement !== s;
      },
      discardConfirmPrompt,
      parkedEditCount: () => 0,
      confirmer: {
        ask: async (body: string, opts: any) => {
          asked.push({ body, opts });
          return false;
        },
      },
    },
  );

  assert.equal(await ctx.okToDiscard([cleanTab]), true);
  assert.equal(await ctx.okToDiscard([unlinkedTab]), true);
  assert.equal(asked.length, 0, 'clean and unlinked tabs close without prompting');

  assert.equal(await ctx.okToDiscard([dirtyTab]), false);
  assert.equal(asked.length, 1);
  assert.match(asked[0].opts.title, /Orders/);
  assert.match(asked[0].body, /Orders/);

  assert.equal(await ctx.okToDiscard([dirtyTab, dirtyTab2]), false);
  assert.equal(asked.length, 2);
  assert.match(asked[1].opts.title, /2 saved queries/);
});

test('QueryEditor ⌘S saves linked query in place while unlinked ⌘S and ⇧⌘S open the Save bar', () => {
  let inPlaceCalls = 0;
  let openSaveCalls = 0;
  const ctx = componentFunctions(
    new URL('../src/modules/database/QueryEditor.svelte', import.meta.url),
    ['handleShortcut'],
    {
      rootEl: null,
      tab: { running: false },
      shortcutsOpen: false,
      database: { selectedConnId: 'c1', queryLanguage: 'sql', tabs: [{}], activeTab: 0 },
      canEdit: true,
      hasStatement: true,
      savedLinked: true,
      saveInPlace: () => { inPlaceCalls++; },
      openSave: () => { openSaveCalls++; },
    },
  );
  const ev = (over: Record<string, unknown>) => ({
    metaKey: true, ctrlKey: false, shiftKey: false, altKey: false,
    key: 's', code: 'KeyS', prevented: false,
    preventDefault() { this.prevented = true; },
    ...over,
  });

  // ⌘S on linked saved query → direct in-place save, no save bar.
  ctx.handleShortcut(ev({}));
  assert.equal(inPlaceCalls, 1);
  assert.equal(openSaveCalls, 0);

  // ⇧⌘S on linked saved query → opens Save bar ("Save as new…").
  ctx.handleShortcut(ev({ shiftKey: true }));
  assert.equal(inPlaceCalls, 1);
  assert.equal(openSaveCalls, 1);

  // ⌘S on unlinked query → opens Save bar.
  ctx.savedLinked = false;
  ctx.handleShortcut(ev({}));
  assert.equal(inPlaceCalls, 1);
  assert.equal(openSaveCalls, 2);
});

test('SchemaTree openHit routes through onClick(hitNode(hit)) and per-node Refresh calls refreshNode', () => {
  const clicked: any[] = [];
  const refreshedNodes: any[] = [];
  let fullRefreshes = 0;
  let shownItems: any[] = [];
  const ctx = componentFunctions(
    new URL('../src/modules/database/SchemaTree.svelte', import.meta.url),
    ['schemaOf', 'qualifiedNameOf', 'hitNode', 'openHit', 'showMenu'],
    {
      OBJECT_KINDS: new Set(['table', 'view', 'procedure', 'function', 'collection', 'key']),
      onClick: (node: any) => clicked.push(node),
      openStructure() {},
      explain() {},
      copyName() {},
      fmtNum: (n: number) => String(n),
      ctxMenu: { show: (_e: unknown, items: any[]) => { shownItems = items; } },
      database: {
        capabilities: { sql: true },
        activeDb: null,
        rowLimit: 1000,
        refreshNode: (node: any) => refreshedNodes.push(node),
        refreshSchema: () => { fullRefreshes++; },
      },
    },
  );

  ctx.openHit({ path: 'db:shop/table:orders', name: 'orders', kind: 'table', schema: 'shop' });
  assert.equal(clicked.length, 1);
  assert.deepEqual({ ...clicked[0] }, { id: 'db:shop/table:orders', label: 'orders', kind: 'table', has_children: true });

  const dbNode = { id: 'db:shop', label: 'shop', kind: 'database', has_children: true };
  ctx.showMenu({}, dbNode);
  const refreshItem = shownItems.find((it) => it.label === 'Refresh');
  assert.ok(refreshItem, 'context menu includes Refresh for expandable node');
  refreshItem.action();
  assert.equal(refreshedNodes.length, 1);
  assert.equal(refreshedNodes[0].id, 'db:shop');
  assert.equal(fullRefreshes, 0, 'per-node Refresh must not trigger full refreshSchema');
});

test('refreshSchema re-opens the branches that were open (C-322)', async () => {
  const dbA: Node = { id: 'db:a', label: 'a', kind: 'database', has_children: true };
  const folder: Node = { id: 'db:a/folder:tables', label: 'Tables', kind: 'folder', has_children: true };
  const dbB: Node = { id: 'db:b', label: 'b', kind: 'database', has_children: true };
  const { host, posts } = setupTree([dbA, dbB]);
  host.schemaRoot = [dbA, dbB];
  host.childrenCache = new Map([[dbA.id, [folder]], [folder.id, []]]);
  host.expanded = new Set([dbA.id, folder.id]);
  const run = host.tree.refreshSchema();
  await new Promise((r) => setImmediate(r));
  assert.equal(posts.length, 1, 'only the open database reloads, not db:b');
  assert.equal(posts[0].body.path, dbA.id);
  posts[0].d.resolve([folder]);
  await new Promise((r) => setImmediate(r));
  assert.equal(posts[1].body.path, folder.id, 'its open folder reloads too');
  posts[1].d.resolve([{ id: 'db:a/table:t', label: 't', kind: 'table' }]);
  await run;
  assert.deepEqual([...host.expanded].sort(), [dbA.id, folder.id]);
  assert.equal(host.childrenCache.get(folder.id).length, 1);
});

test('a late children answer superseded by a newer load of the same node is dropped (C-326)', async () => {
  const ks: Node = { id: 'kdb:0', label: 'db0', kind: 'keyspace', has_children: true };
  const { host, posts } = setupTree();
  host.schemaRoot = [ks];
  const slow = host.tree.applyNodeFilter(ks, 'user:');
  const fast = host.tree.applyNodeFilter(ks, 'user:42');
  assert.equal(posts.length, 2);
  posts[1].d.resolve([{ id: 'kdb:0/key:user:42', label: 'user:42', kind: 'key' }]);
  await fast;
  posts[0].d.resolve([{ id: 'kdb:0/key:user:1', label: 'user:1', kind: 'key' }, { id: 'kdb:0/key:user:42', label: 'user:42', kind: 'key' }]);
  await slow;
  assert.deepEqual(host.childrenCache.get(ks.id).map((n: Node) => n.label), ['user:42']);
  assert.equal(host.loadingNodes.has(ks.id), false);
});

test('pinned tables: per connection, sorted by name, kept across a reload (C-330)', () => {
  const { host } = setupTree();
  const t = (n: string): Node => ({ id: `db:a/table:${n}`, label: n, kind: 'table' });
  assert.equal(host.tree.loadPins().length, 0);
  host.tree.togglePin(t('orders'));
  assert.equal(host.tree.togglePin(t('accounts')).map((p: Node) => p.label).join(), ['accounts', 'orders'].join());
  const reloaded = new host.tree.constructor(host); // a fresh store reads the saved list
  assert.equal(reloaded.loadPins().map((p: Node) => p.label).join(), ['accounts', 'orders'].join());
  host.selectedConnId = 'c2';
  assert.equal(host.tree.loadPins().length, 0, 'another connection has its own pins');
  host.selectedConnId = 'c1';
  assert.equal(host.tree.togglePin(t('orders')).map((p: Node) => p.label).join(), ['accounts'].join(), 'toggling again unpins');
});

test('reveal opens the database and folder down to a table (C-335 Locate)', async () => {
  const { host, posts } = setupTree();
  const dbA: Node = { id: 'db:a', label: 'a', kind: 'database', has_children: true };
  const views: Node = { id: 'db:a/folder:views', label: 'Views', kind: 'folder', has_children: true };
  const tables: Node = { id: 'db:a/folder:tables', label: 'Tables', kind: 'folder', has_children: true };
  host.schemaRoot = [{ id: 'db:b', label: 'b', kind: 'database', has_children: true }, dbA];
  const found = host.tree.reveal('db:a/table:orders');
  await new Promise((r) => setImmediate(r));
  assert.equal(posts[0].body.path, 'db:a', 'only the owning database loads');
  posts[0].d.resolve([views, tables]);
  await new Promise((r) => setImmediate(r));
  posts[1].d.resolve([]);
  await new Promise((r) => setImmediate(r));
  assert.equal(posts[2].body.path, tables.id);
  posts[2].d.resolve([{ id: 'db:a/table:orders', label: 'orders', kind: 'table' }]);
  assert.equal(await found, true);
  assert.deepEqual([...host.expanded].sort(), ['db:a', 'db:a/folder:tables']);
});

function queryStrip() {
  const approval = deferred<boolean>();
  const closes: string[] = [];
  const a = { uid: 'a', name: 'A', statement: 'SELECT mine', savedBase: 'SELECT base', savedQueryId: 'q1',
    mode: 'visual', builder: { v: 1, sql: 'SELECT mine' }, continue_on_error: true };
  const b = { ...a, uid: 'b', name: 'B' };
  const database: any = { tabs: [a, b], tab: a, selectedConnId: 'one', livePendingEdits: 0,
    newTab: (statement: string) => { database.tab = { statement }; }, switchTab() {},
    closeAllTabs: () => closes.push('all'), closeOtherTabs: () => closes.push('others'),
    closeTabsToRight: () => closes.push('right'), closeTab: () => closes.push('one') };
  let closed: unknown;
  const ctx = componentFunctions(new URL('../src/modules/database/QueryEditor.svelte', import.meta.url),
    ['pendingEditsFor', 'unappliedEdits', 'okToDiscard', 'rememberClosed', 'reopenClosedTab', 'closeTabAt',
      'closeOthersAt', 'closeAll', 'closeRightAt', 'closeGroup'], {
      database, isSavedDirty: () => true, parkedEditCount: () => 0, discardConfirmPrompt,
      pushClosedTabs: (_: string, tabs: unknown[]) => { closed = tabs[0]; }, popClosedTab: () => closed,
      confirmer: { ask: () => approval.promise },
    });
  return { ctx, approval, a, b, database, closes };
}

test('QueryEditor close all cannot discard the replacement connection after approval', async () => {
  const h = queryStrip();
  const close = h.ctx.closeAll();
  h.database.selectedConnId = 'two';
  h.database.tabs = [{ ...h.a, uid: 'other' }];
  h.approval.resolve(true);
  await close;
  assert.deepEqual(h.closes, []);
});

test('QueryEditor close others and close right cannot include an unreviewed new tab', async () => {
  for (const action of ['closeOthersAt', 'closeRightAt']) {
    const h = queryStrip();
    const close = h.ctx[action](0);
    h.database.tabs.push({ ...h.a, uid: 'extra' });
    h.approval.resolve(true);
    await close;
    assert.deepEqual(h.closes, []);
  }
});

test('QueryEditor an unchanged close still reopens with the saved base, canvas and batch setting', async () => {
  const h = queryStrip();
  h.approval.resolve(true);
  await h.ctx.closeTabAt(0);
  assert.deepEqual(h.closes, ['one']);
  h.ctx.reopenClosedTab();
  assert.equal(h.database.tab.savedBase, h.a.savedBase);
  assert.equal(h.database.tab.mode, 'visual');
  assert.equal(h.database.tab.builder.sql, h.a.statement);
  assert.equal(h.database.tab.continue_on_error, true);
});

test('QueryEditor Esc dismisses shortcuts before cancelling a running query', () => {
  let stops = 0;
  const h = componentFunctions(new URL('../src/modules/database/QueryEditor.svelte', import.meta.url), ['handleShortcut'],
    { tab: { running: true }, shortcutsOpen: true, kbdWrapEl: null, rootEl: null, database: { abortQuery: () => { stops++; } } });
  h.handleShortcut({ key: 'Escape', preventDefault() {} });
  assert.equal(stops, 0);
  assert.equal(h.shortcutsOpen, false);
  h.handleShortcut({ key: 'Escape', preventDefault() {} });
  assert.equal(stops, 1);
});

test('QueryEditor a save bar opened on A cannot rename B or fork B with A’s title', async () => {
  const calls: string[] = [];
  const ctx = componentFunctions(new URL('../src/modules/database/QueryEditor.svelte', import.meta.url),
    ['openSave', 'confirmSave', 'confirmSaveAsNew'], {
      database: { saveActiveTab: (name: string) => calls.push(name), saveQuery: (name: string) => calls.push(name) },
      savePending: false, saving: false, saveName: '', tab: { name: 'Orders', statement: 'SELECT 1' },
      savedLinked: true, tick: async () => {},
    });
  for (const action of ['confirmSave', 'confirmSaveAsNew']) {
    ctx.tab = { name: 'Orders', statement: 'SELECT 1' };
    await ctx.openSave();
    ctx.tab = { name: 'Products', statement: 'SELECT 2' };
    await ctx[action]();
    assert.deepEqual(calls, []);
  }
});
