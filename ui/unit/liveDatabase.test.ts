// The Database page follows queries, schema changes and agents' work from other
// windows, and catches up after a dropped socket, without touching what the
// person opened, filtered or scrolled to.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { mergeNewestPage } from '../src/modules/database/history-all.ts';

const store = (name: string) => new URL(`../src/lib/stores/database/${name}.svelte.ts`, import.meta.url);
const hist = (id: string) => ({ id, connection_id: 'c' }) as any;
const cursor = { before_created_at: '2026-01-01T00:00:00Z', before_id: 'a' };
const ids = (rows: { id: string }[]) => Array.from(rows, (r) => r.id);

test('history of every connection: new rows on top, pages read further back stay unless a hole would hide', () => {
  const rows = ['c', 'b', 'a', 'z'].map(hist);
  let out = mergeNewestPage(rows, { items: ['d', 'c', 'b'].map(hist), next_cursor: cursor });
  assert.deepEqual([ids(out.rows), out.keptOlder], [['d', 'c', 'b', 'a', 'z'], true]);
  out = mergeNewestPage(rows, { items: ['h', 'g'].map(hist), next_cursor: cursor });
  assert.deepEqual([ids(out.rows), out.keptOlder], [['h', 'g'], false]);
  out = mergeNewestPage(rows, { items: ['d', 'c'].map(hist), next_cursor: null });
  assert.deepEqual(ids(out.rows), ['d', 'c'], 'the whole history: what it lacks was deleted');
  const other = mergeNewestPage([{ id: 'c', connection_id: 'x' } as any], { items: [hist('c')], next_cursor: cursor });
  assert.equal(other.rows.length, 1, 'rows are told apart by connection too');
});

test('history of every connection: a failed background read keeps the rows', async () => {
  const view = componentFunctions(new URL('../src/modules/database/HistoryAll.svelte', import.meta.url), ['refreshNewest'], {
    loading: false, loadingMore: false, loadSeq: 1, rows: [hist('a')], error: null, listEl: null, connId: '', search: '', nextCursor: null,
    api: { get: async () => { throw new Error('offline'); } }, buildAllHistoryPath: () => '/x', historyConnections: () => [],
    database: { connections: [] }, ALL_HISTORY_PER_CONN: 50, mergeNewestPage, holdScroll: async (_r: unknown, _s: string, f: () => void) => f(),
  });
  await view.refreshNewest();
  assert.deepEqual([ids(view.rows), view.error, view.loading], [['a'], null, false]);
});

test('history of one connection: a quiet read shows no loading and keeps the rows on failure', async () => {
  let answer = deferred<any>();
  const { DbHistoryStore } = loadSource(store('history'), {
    '../../api/client': { api: { get: () => answer.promise } }, '../../toastError': { toastError: assert.fail },
  });
  const h = new DbHistoryStore({ selectedConnId: () => 'c', accessEpoch: () => 1, newTab() {} });
  h.restore([hist('a')]);
  let pending = h.loadHistory('c', true);
  assert.equal(h.historyLoading, false);
  answer.resolve([hist('b'), hist('a')]);
  await pending;
  assert.deepEqual(ids(h.history), ['b', 'a']);
  answer = deferred<any>();
  pending = h.loadHistory('c', true);
  answer.reject(new Error('offline'));
  await pending;
  assert.deepEqual([ids(h.history), h.historyError], [['b', 'a'], null]);
});

function page(state: Record<string, unknown>) {
  const loads: unknown[][] = [], dirty: unknown[] = [];
  const database = {
    selectedConnId: 'c', sideTab: 'history', activePane: null, mainTab: 'structure',
    conn: { markHistoryDirty: (...a: unknown[]) => dirty.push(a) }, loadHistory: async (...a: unknown[]) => { loads.push(a); },
    tree: { refreshQuietly: async () => true }, objects: { refreshObjectQuietly: async () => { loads.push(['object']); } }, ...state,
  };
  const view = componentFunctions(new URL('../src/modules/database/followDatabase.svelte.ts', import.meta.url), ['historyChanged', 'lookAgain'], { database });
  return { view, loads, dirty };
}

test('a query elsewhere re-reads the history on screen, and marks every other one', async () => {
  const shown = page({});
  await shown.view.historyChanged();
  assert.deepEqual([shown.dirty, shown.loads], [[[]], [['c', true]]]);
  const hidden = page({ sideTab: 'schema' });
  await hidden.view.historyChanged();
  assert.deepEqual([hidden.dirty.length, hidden.loads.length], [1, 0]);
});

test('the slow look reads the structure on screen after the tree, and backs off when the server is down', async () => {
  const ok = page({});
  assert.equal(await ok.view.lookAgain(), true);
  assert.deepEqual(ok.loads, [['object']]);
  const down = page({ tree: { refreshQuietly: async () => false } });
  assert.equal(await down.view.lookAgain(), false);
  assert.deepEqual(down.loads, []);
});

const node = (id: string, has_children = true) => ({ id, name: id, kind: has_children ? 'folder' : 'table', has_children });

function tree(over: Record<string, unknown> = {}) {
  const server: Record<string, any[]> = { '': [node('db'), node('closed')], db: [node('t1', false)], closed: [node('x', false)] };
  const reads: string[] = [], cleared: string[] = [];
  const state = { down: false };
  const bg = {
    get: async () => { if (state.down) throw new Error('down'); reads.push(''); return server['']; },
    post: async (_p: string, b: { path: string }) => { reads.push(b.path); if (!server[b.path]) throw new Error('gone'); return server[b.path]; },
  };
  const { DbSchemaTreeStore } = loadSource(store('schemaTree'), {
    '../../api/client': { api: { bg, get: assert.fail, post: assert.fail }, isAbortError: () => false },
    '../../toastError': { toastError: assert.fail }, '../dbPrefs.svelte': { saveFlag() {} },
  }, { AbortController });
  const db: any = {
    selectedConnId: 'c', connStatus: new Map([['c', { phase: 'ready' }]]), selectedConn: { kind: 'mysql' }, schemaLoading: false,
    epochs: { of: () => 1, live: () => true }, connBase: () => '/c', conn: { snapshots: new Map([['c', {}], ['d', {}]]) },
    schemaRoot: [node('db'), node('closed')], childrenCache: new Map([['db', [node('t1', false)]], ['closed', [node('x', false)]]]),
    expanded: new Set(['db']), loadingNodes: new Set(), nodeFilters: new Map(), showCounts: false, builderTablesCache: new Map([['k', 1]]),
    refreshCompletions: async () => { cleared.push('completions'); }, objects: { invalidateCache: () => cleared.push('objects'), refreshObjectQuietly: async () => {} },
    ...over,
  };
  return { t: new DbSchemaTreeStore(db), db, server, reads, cleared, state };
}

test('a table created elsewhere appears in the open branch; nothing collapses or shows loading', async () => {
  const h = tree();
  h.server.db.push(node('live_t', false));
  h.db.childrenCache = new Map(h.db.childrenCache).set('db', [node('t1', false)]);
  assert.equal(await h.t.schemaChanged(), true);
  assert.deepEqual(ids(h.db.childrenCache.get('db')), ['t1', 'live_t']);
  assert.ok(h.db.expanded.has('db'));
  assert.equal(h.db.schemaLoading, false);
  assert.deepEqual(h.reads, ['', 'db'], 'a closed branch is not read');
  assert.equal(h.db.childrenCache.has('closed'), false, 'it loads again when opened');
  assert.deepEqual(h.cleared, ['objects', 'completions']);
});

test('a database dropped elsewhere leaves the tree with everything under it', async () => {
  const h = tree();
  h.server[''] = [node('closed')];
  await h.t.schemaChanged();
  assert.deepEqual(ids(h.db.schemaRoot), ['closed']);
  assert.equal(h.db.expanded.has('db'), false);
  assert.equal(h.db.childrenCache.has('db'), false);
});

test('the slow look without a change replaces and clears nothing; a server that is down keeps the tree', async () => {
  const h = tree();
  const { childrenCache, schemaRoot } = h.db;
  assert.equal(await h.t.refreshQuietly(), true);
  assert.equal(h.db.childrenCache, childrenCache);
  assert.equal(h.db.schemaRoot, schemaRoot);
  assert.deepEqual(h.cleared, []);
  h.state.down = true;
  assert.equal(await h.t.refreshQuietly(), false);
  assert.equal(h.db.schemaRoot, schemaRoot);
});

test('a Redis key list is never read by the refresh, and another connection catches up when shown', async () => {
  const redis = tree({ selectedConn: { kind: 'redis' } });
  await redis.t.refreshQuietly();
  assert.deepEqual(redis.reads, ['']);
  const h = tree();
  await h.t.schemaChanged();
  h.db.selectedConnId = 'd';
  h.db.connStatus.set('d', { phase: 'ready' });
  h.reads.length = 0;
  h.t.catchUpSelected();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.reads[0], '');
  h.reads.length = 0;
  h.t.catchUpSelected();
  assert.deepEqual(h.reads, [], 'once');
});

const activity = (over: Record<string, unknown>) => ({
  type: 'db_mcp_activity', activity_id: 'q1', connection_id: 'c', status: 'started', statement: 'SELECT SLEEP(20)', ts: new Date().toISOString(), ...over,
});

function agentQueries(recent: () => Promise<unknown>) {
  const { DbMcpActivityStore } = loadSource(store('mcpActivity'), {
    '../../api/client': { api: { get: recent } }, '../db-result-budget': { estimateResultBytes: () => 1, resultBudget: { touch() {}, evict() {} } },
  }, {}, { relative: true });
  const seen: any[] = [];
  const s = new DbMcpActivityStore({ openConnIds: ['c'] } as any);
  // Which tab an event lands in is its own test; here: which events are taken.
  s.handleMcpActivity = (ev: any) => { seen.push(ev); };
  return { s, seen };
}

test('after a dropped socket an agent query that ended is told to its tab; one the daemon forgot ends too', async () => {
  let recent: any[] = [activity({ status: 'completed' })];
  const h = agentQueries(async () => recent);
  h.s.activities = [activity({})];
  await h.s.catchUp();
  assert.deepEqual(h.seen.map((e) => e.status), ['completed']);
  h.seen.length = 0;
  recent = [];
  await h.s.catchUp();
  assert.equal(h.seen[0].status, 'error');
  assert.match(h.seen[0].error, /lost touch/);
});

test('after a dropped socket nothing is told twice, and a failed read changes nothing', async () => {
  const h = agentQueries(async () => [activity({}), activity({ activity_id: 'before', ts: '2020-01-01T00:00:00Z' })]);
  h.s.activities = [activity({})];
  await h.s.catchUp();
  assert.deepEqual(h.seen, []);
  const down = agentQueries(async () => { throw new Error('offline'); });
  down.s.activities = [activity({})];
  await down.s.catchUp();
  assert.deepEqual(down.seen, []);
});

function assistant(get: (path: string) => Promise<unknown>) {
  const { DbAssistStore } = loadSource(store('assist'), {
    '../../toast.svelte': { toasts: {} }, '../../toastError': { toastError() {} }, '../auth.svelte': { auth: { can: () => true } },
    '../../confirm.svelte': { confirmer: {} }, '../../components/exporters': {},
    '../../api/client': { api: { get }, dbAssistClose: async () => {}, dbAssistStart: async () => ({ assist_id: 'a1', session_id: 's', sql: 'SELECT 1', note: '' }), dbAssistSummary: async () => ({}) },
  });
  return new DbAssistStore({ selectedConnId: () => 'c', connName: () => 'c', activeDb: () => null, currentTab: () => null, insertIntoQuery() {}, runReadOnly: async () => {} });
}

test('after a dropped socket the assistant shows the SQL proposed meanwhile, unless a newer update came', async () => {
  const answer = deferred<unknown>(), paths: string[] = [];
  const a = assistant((path) => { paths.push(path); return answer.promise; });
  await a.catchUp();
  assert.deepEqual(paths, [], 'nothing is asked while the panel is closed');
  a.openAssist('nl');
  await a.startAssist('orders?');
  const pending = a.catchUp();
  answer.resolve({ assist_id: 'a1', session_id: 's', sql: 'SELECT 2', note: 'by day' });
  await pending;
  assert.deepEqual(paths, ['/connections/c/db/assist/a1']);
  assert.deepEqual([a.assistProposedSql, a.assistNote], ['SELECT 2', 'by day']);

  const slow = deferred<unknown>(), b = assistant(() => slow.promise);
  b.openAssist('nl');
  await b.startAssist('orders?');
  const late = b.catchUp();
  b.applyAssistUpdate('a1', 'c', 'SELECT 3', '');
  slow.resolve({ assist_id: 'a1', session_id: 's', sql: 'SELECT 2', note: '' });
  await late;
  assert.equal(b.assistProposedSql, 'SELECT 3');
});
