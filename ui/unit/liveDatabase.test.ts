// The Database page follows queries, schema changes and agents' work from other
// windows, and catches up after a dropped socket, without touching what the
// person opened, filtered or scrolled to.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { setImmediate as settle } from 'node:timers/promises';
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

const allHistory = {
  loading: false, loadingMore: false, loadSeq: 1, rows: [hist('a')], error: null, listEl: null, connId: '', search: '', nextCursor: null,
  buildAllHistoryPath: () => '/x', historyConnections: () => [], database: { connections: [] }, ALL_HISTORY_PER_CONN: 50,
  mergeNewestPage, holdScroll: async (_r: unknown, _s: string, f: () => void) => f(),
};

test('history of every connection: a failed background read keeps the rows', async () => {
  const view = componentFunctions(new URL('../src/modules/database/HistoryAll.svelte', import.meta.url), ['refreshNewest'], {
    ...allHistory, api: { get: async () => { throw new Error('offline'); } },
  });
  await view.refreshNewest();
  assert.deepEqual([ids(view.rows), view.error, view.loading], [['a'], null, false]);
});

test('history of every connection: overlapping reads end on the newer one, and Load more loses no new row', async () => {
  const answers: ReturnType<typeof deferred<any>>[] = [], timers: (() => void)[] = [], shared: unknown[] = [];
  const view = componentFunctions(new URL('../src/modules/database/HistoryAll.svelte', import.meta.url), ['refreshNewest'], {
    ...allHistory, setTimeout: (fn: () => void) => timers.push(fn),
    api: { get: (_p: string, _s: unknown, o?: { noDedupe?: boolean }) => { shared.push(!o?.noDedupe); const d = deferred<any>(); answers.push(d); return d.promise; } },
  });
  const answer = (...rows: string[]) => ({ items: rows.map(hist), next_cursor: null, connections: [], skipped: 0 });
  const one = view.refreshNewest(), two = view.refreshNewest();
  answers[1].resolve(answer('c', 'b', 'a'));
  await two;
  answers[0].resolve(answer('b', 'a'));
  await one;
  assert.deepEqual(ids(view.rows), ['c', 'b', 'a']);
  assert.deepEqual(shared, [false, false], 'never the answer of a read that began before the query');
  const three = view.refreshNewest();
  view.loadSeq++;
  view.loadingMore = true;
  answers[2].resolve(answer('d'));
  await three;
  assert.equal(timers.length, 1, 'asks again after Load more');
});

test('history of one connection: a query that ran during a visible load is read by a request of its own', async () => {
  const gets: { fresh: unknown; answer: ReturnType<typeof deferred<any>> }[] = [];
  const { DbHistoryStore } = loadSource(store('history'), {
    '../../api/client': { api: { get: (_p: string, _s: unknown, o?: { noDedupe?: boolean }) => { const answer = deferred<any>(); gets.push({ fresh: o?.noDedupe, answer }); return answer.promise; } } }, '../../toastError': { toastError: assert.fail },
  });
  const h = new DbHistoryStore({ selectedConnId: () => 'c', accessEpoch: () => 1, newTab() {} });
  const first = h.loadHistory('c'), cue = h.loadHistory('c', true);
  assert.deepEqual(gets.map((g) => g.fresh), [false, true]);
  gets[0].answer.resolve([hist('a')]);
  await first;
  assert.equal(h.historyLoading, true, 'the person still waits, now for the newer read');
  gets[1].answer.reject(new Error('offline'));
  await cue;
  assert.equal(h.historyLoading, false);
  assert.match(h.historyError, /offline/);
});

test('history of one connection: a quiet read shows no loading and keeps the rows on failure', async () => {
  let answer = deferred<any>();
  const fresh: unknown[] = [];
  const { DbHistoryStore } = loadSource(store('history'), {
    '../../api/client': { api: { get: (_p: string, _s: unknown, o?: { noDedupe?: boolean }) => { fresh.push(o?.noDedupe); return answer.promise; } } }, '../../toastError': { toastError: assert.fail },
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
  assert.deepEqual(fresh, [true, true], 'never the answer of a read that began before the query');
});

function page(state: Record<string, unknown>) {
  const loads: unknown[][] = [], dirty: unknown[] = [];
  const database = {
    selectedConnId: 'c', sideTab: 'history', activePane: null, mainTab: 'structure',
    conn: { markHistoryDirty: (...a: unknown[]) => dirty.push(a) }, loadHistory: async (...a: unknown[]) => { loads.push(a); },
    tree: { refreshQuietly: async () => true }, objects: { refreshObjectQuietly: async () => { loads.push(['object']); } }, ...state,
  };
  const view = componentFunctions(new URL('../src/modules/database/followDatabase.svelte.ts', import.meta.url), ['historyChanged', 'lookAgain', 'schemaCues'], { database });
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

test('the slow look reads only what is on screen, and backs off when the server is down', async () => {
  const looks = async (state: Record<string, unknown>) => {
    const seen: string[] = [];
    const p = page({ tree: { refreshQuietly: async () => { seen.push('tree'); return true; } }, objects: { refreshObjectQuietly: async () => { seen.push('structure'); } }, ...state });
    assert.equal(await p.view.lookAgain(), true);
    return seen;
  };
  assert.deepEqual(await looks({ sideTab: 'schema' }), ['tree', 'structure']);
  assert.deepEqual(await looks({ sideTab: 'connections', mainTab: 'query' }), ['tree']);
  assert.deepEqual(await looks({ sideTab: 'history' }), ['structure']);
  assert.deepEqual(await looks({ sideTab: 'history', mainTab: 'query' }), []);
  assert.deepEqual(await looks({ sideTab: 'schema', activePane: 'ssh' }), []);
  const down = page({ sideTab: 'schema', tree: { refreshQuietly: async () => false } });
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
    '../../api/client': { api: { bg, get: async () => [node('pressed')], post: assert.fail }, isAbortError: () => false },
    '../../toastError': { toastError: assert.fail }, '../dbPrefs.svelte': { saveFlag() {} },
  }, { AbortController });
  const db: any = {
    selectedConnId: 'c', connStatus: new Map([['c', { phase: 'ready' }]]), selectedConn: { kind: 'mysql' }, schemaLoading: false,
    epochs: { of: () => 1, live: () => true }, connBase: () => '/c', conn: { snapshots: new Map([['d', {}]]), mergeConnStatus() {}, setConnStatus() {} },
    schemaRoot: [node('db'), node('closed')], childrenCache: new Map([['db', [node('t1', false)]], ['closed', [node('x', false)]]]),
    expanded: new Set(['db']), loadingNodes: new Set(), nodeFilters: new Map(), showCounts: false, builderTablesCache: new Map([['k', 1]]),
    refreshCompletions: async () => { cleared.push('completions'); }, objects: { invalidateCache: () => cleared.push('objects'), refreshObjectQuietly: async () => {} },
    ...over,
  };
  return { t: new DbSchemaTreeStore(db), db, bg, server, reads, cleared, state };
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

test('a change on another connection reads nothing here; that one catches up when shown', async () => {
  const h = tree();
  await h.t.schemaChanged(['d', 'closed-one']);
  assert.deepEqual([h.reads, h.cleared], [[], []]);
  h.db.selectedConnId = 'd';
  h.db.connStatus.set('d', { phase: 'ready' });
  h.t.catchUpSelected();
  await settle();
  assert.equal(h.reads[0], '');
  await h.t.schemaChanged(['d']);
  assert.ok(h.reads.length > 2);
});

test('the ids of a burst of schema cues; every connection when a cue has none or some were missed', () => {
  const cues = page({}).view.schemaCues();
  cues.note({ id: 'a' }); cues.note({ id: 'b' }); cues.note({ id: 'a' });
  assert.deepEqual(Array.from(cues.take()), ['a', 'b']);
  cues.note({ id: 'a' }); cues.note({});
  assert.equal(cues.take(), undefined);
  cues.note(null);
  assert.equal(cues.take(), undefined);
  cues.note({ id: 'c' });
  assert.deepEqual(Array.from(cues.take()), ['c'], 'taken once');
});

test('changes during a slow refresh: one more read after it, and the newest tree stays', async () => {
  const h = tree(), answers: ReturnType<typeof deferred<any>>[] = [];
  h.bg.post = () => { const d = deferred<any>(); answers.push(d); return d.promise; };
  const one = h.t.schemaChanged();
  await settle();
  const more = [h.t.schemaChanged(), h.t.schemaChanged(), h.t.refreshQuietly()];
  await settle();
  assert.equal(answers.length, 1, 'never two at a time');
  answers[0].resolve([node('t1', false)]);
  await settle();
  answers[1].resolve([node('t1', false), node('t2', false)]);
  await Promise.all([one, ...more]);
  assert.equal(answers.length, 2);
  assert.deepEqual(ids(h.db.childrenCache.get('db')), ['t1', 't2']);
  h.reads.length = 0;
  h.t.catchUpSelected();
  assert.deepEqual(h.reads, [], 'nothing left to catch up');
});

test('a Refresh pressed during a quiet read wins over the older answer', async () => {
  const h = tree(), slow = deferred<any>();
  h.bg.get = () => slow.promise;
  const quiet = h.t.refreshQuietly();
  await h.t.loadSchemaRoot('c'); // reads 'pressed'
  slow.resolve([node('db')]);
  await quiet;
  assert.deepEqual(ids(h.db.schemaRoot), ['pressed']);
});

test('a change told while the tree is loading is caught up once it stands', async () => {
  const h = tree({ connStatus: new Map([['c', { phase: 'connecting' }]]) });
  await h.t.schemaChanged(['c']);
  assert.deepEqual(h.reads, []);
  h.db.connStatus.set('c', { phase: 'ready' });
  h.t.catchUpSelected();
  await settle();
  assert.equal(h.reads[0], '');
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
