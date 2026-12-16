import { componentFunctions } from './componentFunctions.ts';
import { readIssue } from '../src/lib/readIssue.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

// (Arrays a loaded store creates live in the harness's VM realm, so they are
// compared by content/length, not with deepEqual against this realm's [].)
// The DatabaseStore façade delegates history, saved queries and the DB
// Assistant to sub-stores in lib/stores/database/. These run each one against
// a fake host (the façade's side of the contract) and a scripted transport.

const toastsSeen: string[] = [];
const toasts = {
  error: (t: string) => void toastsSeen.push(`error:${t}`),
  success: (t: string) => void toastsSeen.push(`success:${t}`),
};
const common = {
  '../../toast.svelte': { toasts },
  '../../toastError': { toastError: (t: string) => void toastsSeen.push(`error:${t}`) },
  '../../readIssue': { readIssue },
  '../../loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
  '../../confirm.svelte': { confirmer: { ask: async () => true } },
};

test('history: a late response for a connection the user left never lands', async () => {
  const pending = deferred<unknown>();
  const urls: string[] = [];
  const { DbHistoryStore } = loadSource(new URL('../src/lib/stores/database/history.svelte.ts', import.meta.url), {
    ...common,
    '../../api/client': { api: { get: (url: string) => { urls.push(url); return pending.promise; } } },
  });
  let selected: string | null = 'a';
  const opened: string[] = [];
  const h = new DbHistoryStore({ selectedConnId: () => selected, accessEpoch: () => 0, newTab: (s: string) => opened.push(s) });
  const load = h.loadHistory();
  assert.equal(urls[0], '/connections/a/db/history?limit=100');
  selected = 'b';
  pending.resolve([{ id: '1', statement: 'SELECT a' }]);
  await load;
  assert.equal(h.history.length, 0, 'connection a’s rows must not show under b');
  // A load for a connection that is not the visible one is skipped outright.
  await h.loadHistory('a');
  assert.equal(urls.length, 1);
});

test('history: "Load more" grows the window by 100 up to the API cap', async () => {
  const urls: string[] = [];
  const { DbHistoryStore } = loadSource(new URL('../src/lib/stores/database/history.svelte.ts', import.meta.url), {
    ...common,
    '../../api/client': { api: { get: async (url: string) => { urls.push(url); return []; } } },
  });
  const h = new DbHistoryStore({ selectedConnId: () => 'a', accessEpoch: () => 0, newTab: () => {} });
  h.history = Array.from({ length: 100 }, (_, i) => ({ id: String(i), statement: '' }));
  assert.equal(h.canLoadMoreHistory, true);
  await h.loadMoreHistory();
  assert.equal(urls.at(-1), '/connections/a/db/history?limit=200');
  h.historyLimit = 1000;
  await h.loadMoreHistory();
  assert.equal(urls.length, 1, 'no fetch past the 1000-row cap');
});

test('saved queries: a save made before a workspace switch does not land in the new list', async () => {
  const post = deferred<unknown>();
  const { DbSavedQueriesStore } = loadSource(new URL('../src/lib/stores/database/savedQueries.svelte.ts', import.meta.url), {
    ...common,
    '../../api/client': { api: { post: () => post.promise } },
  });
  let base = '/workspaces/w1/db';
  const tab = { id: 7, name: 'Query', statement: 'SELECT 1' };
  const persisted: string[] = [];
  const s = new DbSavedQueriesStore({
    wsBase: () => base,
    accessEpoch: () => 0,
    selectedConnId: () => 'c1',
    tabs: () => [tab],
    activeTab: () => tab,
    locateTab: () => ({ connId: 'c1', tab }),
    persistTabsNow: (c: string) => persisted.push(c),
    persistTabs: () => {},
    focusQueryTab: () => {},
    newTab: () => {},
  });
  const save = s.saveQuery('Mine', 'SELECT 1');
  base = '/workspaces/w2/db';
  post.resolve({ id: 'q1', name: 'Mine', statement: 'SELECT 1' });
  await save;
  assert.equal(s.savedQueries.length, 0);
  assert.deepEqual(persisted, [], 'the tab is not re-bound to a query of another workspace');
});

test('saved queries: the canvas is saved with the tab and restored on open; a stale one is not (C-489)', async () => {
  const bodies: Record<string, unknown>[] = [];
  const { DbSavedQueriesStore } = loadSource(new URL('../src/lib/stores/database/savedQueries.svelte.ts', import.meta.url), {
    ...common,
    '../../api/client': { api: { post: async (_u: string, b: Record<string, unknown>) => { bodies.push(b); return { id: 'q1', name: 'Mine', statement: 'SELECT 1' }; } } },
  });
  const doc = { v: 1, sql: 'SELECT 1', tables: [{ x: 40 }] };
  let tab: Record<string, unknown> = { id: 7, name: 'Query', statement: 'SELECT 1', builder: doc };
  const s = new DbSavedQueriesStore({
    wsBase: () => '/workspaces/w1/db', accessEpoch: () => 0, selectedConnId: () => 'c1',
    tabs: () => [], activeTab: () => tab, locateTab: () => null,
    persistTabsNow: () => {}, persistTabs: () => {}, focusQueryTab: () => {},
    newTab: (statement: string) => { tab = { id: 8, statement }; },
  });
  await s.saveQuery('Mine', 'SELECT 1');
  assert.equal(bodies[0].builder, doc);
  tab = { id: 7, statement: 'SELECT 2', builder: doc };
  await s.saveQuery('Edited', 'SELECT 2');
  assert.equal(bodies[1].builder, null, 'a doc that no longer matches is not saved');

  s.openSavedQuery({ id: 'q1', name: 'Mine', statement: 'SELECT 1', builder: doc });
  assert.equal(tab.mode, 'visual');
  assert.equal(tab.builder, doc);
  s.openSavedQuery({ id: 'q2', name: 'Text', statement: 'SELECT 3', builder: doc });
  assert.equal(tab.mode, undefined, 'the statement wins over a stale doc');
  assert.equal(tab.builder, undefined);
});

test('assist: inserting the agent’s SQL asks before replacing the editor text, and keeps it on No', async () => {
  const answers = [false, true];
  const asked: string[] = [];
  const { DbAssistStore } = loadSource(new URL('../src/lib/stores/database/assist.svelte.ts', import.meta.url), {
    ...common,
    '../../api/client': { dbAssistStart: async () => ({}), dbAssistSummary: async () => ({}), dbAssistClose: async () => {} },
    '../auth.svelte': { auth: { can: () => true } },
    '../../confirm.svelte': { confirmer: { ask: async (msg: string) => { asked.push(msg); return answers.shift(); } } },
    '../../components/exporters': { downloadText: () => {} },
  });
  const inserted: string[] = [];
  const a = new DbAssistStore({
    selectedConnId: () => 'c1',
    connName: () => 'c1',
    activeDb: () => null,
    currentTab: () => ({ id: 1, statement: 'SELECT mine' }),
    insertIntoQuery: (sql: string) => inserted.push(sql),
    runReadOnly: async () => {},
  });
  a.openAssist('nl');
  assert.equal(a.assistConnId, 'c1');
  a.assistProposedSql = 'SELECT theirs';
  assert.equal(await a.insertAssistSql(), false);
  assert.deepEqual(inserted, []);
  assert.equal(await a.insertAssistSql(), true);
  assert.deepEqual(inserted, ['SELECT theirs']);
  assert.equal(asked.length, 2);
});

// C-144: ⌘S must not overwrite a version saved elsewhere after the tab loaded it.
test('saved queries: the save decision asks only when the stored text moved under the tab', () => {
  const { savedQuerySaveDecision: d } = loadSource(new URL('../src/lib/stores/database/savedQueries.svelte.ts', import.meta.url), { ...common, '../../api/client': { api: {} } });
  assert.equal(d('A', 'A', 'A2'), 'save');
  assert.equal(d('A', 'B', 'A2'), 'ask');
  assert.equal(d('A', 'B', 'B'), 'clean');
  assert.equal(d(undefined, 'B', 'A2'), 'save', 'an older tab without a base keeps today’s behaviour');
});

test('saved queries: ⌘S asks before overwriting a newer version, and keeps it on No', async () => {
  const patches: unknown[] = [];
  const asked: string[] = [];
  const { DbSavedQueriesStore } = loadSource(new URL('../src/lib/stores/database/savedQueries.svelte.ts', import.meta.url), {
    ...common,
    '../../confirm.svelte': { confirmer: { ask: async (m: string) => { asked.push(m); return false; } } },
    '../../api/client': { api: {
      get: async () => [{ id: 'q1', name: 'Mine', statement: 'SELECT theirs' }],
      patch: async (_u: string, b: unknown) => { patches.push(b); return { id: 'q1', name: 'Mine', statement: 'x' }; },
    } },
  });
  const tab = { id: 7, name: 'Mine', statement: 'SELECT mine', savedQueryId: 'q1', savedBase: 'SELECT original' };
  const s = new DbSavedQueriesStore({
    wsBase: () => '/workspaces/w1/db', accessEpoch: () => 0, selectedConnId: () => 'c1',
    tabs: () => [tab], activeTab: () => tab, locateTab: () => null,
    persistTabsNow: () => {}, persistTabs: () => {}, focusQueryTab: () => {}, newTab: () => {},
  });
  s.savedQueries = [{ id: 'q1', name: 'Mine', statement: 'SELECT original' }];
  assert.equal(await s.saveActiveTab(''), null);
  assert.equal(asked.length, 1);
  assert.deepEqual(patches, [], 'the newer version stays');
});

function savedEditor() {
  const tab = { id: 7, name: 'Mine', statement: 'SELECT mine', savedQueryId: 'q1', savedBase: 'SELECT original' };
  const row = { id: 'q1', name: 'Mine', statement: tab.savedBase };
  const reads = deferred<unknown>();
  const patches: string[] = [], persisted: string[] = [];
  const approval = deferred<boolean>(), prompted = deferred<void>();
  const { DbSavedQueriesStore } = loadSource(new URL('../src/lib/stores/database/savedQueries.svelte.ts', import.meta.url), {
    ...common,
    '../../confirm.svelte': { confirmer: { ask: () => { prompted.resolve(); return approval.promise; } } },
    '../../api/client': { api: {
      get: () => reads.promise,
      patch: async (_url: string, body: { statement: string }) => {
        patches.push(body.statement);
        return { ...row, ...body, name: 'Mine' };
      },
      post: async () => ({ ...row, id: 'new' }),
      del: async () => {},
    } },
  });
  const host = {
    wsBase: () => '/workspaces/w1/db', accessEpoch: () => 0, selectedConnId: () => 'c1',
    tabs: () => [tab], activeTab: () => tab, locateTab: (): unknown => ({ connId: 'c1', tab }),
    persistTabsNow: (id: string) => persisted.push(id), persistTabs: () => persisted.push(host.selectedConnId()),
  };
  const store = new DbSavedQueriesStore(host);
  store.savedQueries = [row];
  return { host, store, reads, patches, persisted, approval, prompted, row, tab };
}

test('saved queries: failed freshness check cannot PATCH over another editor', async () => {
  const h = savedEditor();
  const saving = h.store.saveActiveTab('');
  h.reads.reject(new Error('offline'));
  await saving;
  assert.deepEqual(h.patches, []);
  assert.match(h.store.savedQueriesError, /offline/);
});

test('saved queries: typing while checking for conflicts leaves later text unsaved', async () => {
  const h = savedEditor();
  const saving = h.store.saveActiveTab('');
  h.tab.statement = 'SELECT half_written';
  h.reads.resolve([h.row]);
  await saving;
  assert.deepEqual(h.patches, ['SELECT mine']);
  assert.equal(h.tab.savedBase, 'SELECT mine');
  assert.equal(h.tab.statement, 'SELECT half_written');
});

test('saved queries: overwrite approval is invalid after the tab closes', async () => {
  const h = savedEditor();
  const saving = h.store.saveActiveTab('');
  h.reads.resolve([{ ...h.row, statement: 'SELECT theirs' }]);
  await h.prompted.promise;
  h.host.locateTab = () => null;
  h.approval.resolve(true);
  await saving;
  assert.deepEqual(h.patches, []);
});

test('saved queries: the updated base persists on the parked connection', async () => {
  const h = savedEditor();
  const saving = h.store.saveActiveTab('');
  h.host.selectedConnId = () => 'c2';
  h.reads.resolve([h.row]);
  await saving;
  assert.deepEqual(h.persisted, ['c1']);
});

test('saved queries: an older list response cannot undo a new save or deletion', async () => {
  const h = savedEditor();
  const loading = h.store.loadSavedQueries();
  await h.store.saveQuery('Mine', h.tab.statement);
  await h.store.deleteSavedQuery('q1');
  h.reads.resolve([h.row]);
  await loading;
  assert.equal(h.store.savedQueriesLoading, false);
  assert.deepEqual(Array.from(h.store.savedQueries, (q: any) => q.id), ['new']);
});

test('history: supplementary characters in a clipped statement cannot hide a missing suffix', async () => {
  const preview = 'SELECT "🍒' + 'a'.repeat(16375);
  const full = preview + '"';
  assert.equal(preview.length, [...full].length);
  const rows: string[] = [];
  const api = { get: async () => ({ statement: full }) };
  const { DbHistoryStore } = loadSource(new URL('../src/lib/stores/database/history.svelte.ts', import.meta.url), {
    ...common, '../../api/client': { api },
  });
  const database = { selectedConnId: 'b', newTab: (sql: string) => rows.push(sql) };
  const h = new DbHistoryStore({ selectedConnId: () => 'b', accessEpoch: () => 0, newTab: database.newTab });
  const row = { id: '1', connection_id: 'b', statement: preview, statement_len: [...full].length };
  await h.openHistory(row);
  await componentFunctions(new URL('../src/modules/database/HistoryAll.svelte', import.meta.url), ['open'], {
    api, database,
  }).open(row);
  assert.deepEqual(rows.map(s => s.slice(-2)), ['a"', 'a"']);
});
