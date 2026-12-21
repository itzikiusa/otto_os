// Database Explorer store: the footer pager's offset follows the page that is
// actually on screen (ui-correctness-2-05), and the typed guarded-write gate is
// titled by environment and explains a mistyped name (ux-design-2-02).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as resultBudgetMod from '../src/lib/stores/db-result-budget.ts';
import * as filterChips from '../src/lib/database/filter-chips.ts';
import * as sqlDialect from '../src/lib/database/sql-dialect.ts';
import { countStatements } from '../src/lib/database/sql-util.ts';

/** The store is a façade over lib/stores/database/* (model, statement,
 *  dashboards), loaded for real through the harness's `relative` mode. Its
 *  parts import the same modules by other relative paths, so every stub is
 *  also given under its src-relative key (`../api/client` → `lib/api/client`). */
function withSrcKeys(m: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = { ...m };
  for (const [k, v] of Object.entries(m)) {
    if (k.startsWith('../')) out[`lib/${k.slice(3)}`] = v;
    else if (k.startsWith('./')) out[`lib/stores/${k.slice(2)}`] = v;
  }
  return out;
}

class ApiError extends Error {}

function setup(opts: { typed?: string | null; fastTimers?: boolean; ask?: boolean } = {}) {
  const asked: string[] = [];
  const noop = () => {};
  const toasts: string[] = [];
  const prompts: { message: string; title: string }[] = [];
  let nextQuery: () => Promise<unknown> = async () => ({ columns: [], rows: [] });
  const queries: any[] = [];
  const posts: { path: string; body: any }[] = [];
  let nextCancel: () => Promise<unknown> = async () => ({});
  let nextPlan: () => Promise<unknown> = async () => ({});
  let nextStatus: () => Promise<unknown> = async () => ({ status: 'unknown' });
  const api = {
    get: async () => [],
    post: async (path: string, body: any) => {
      posts.push({ path, body });
      if (path.endsWith('/cancel')) return nextCancel();
      if (path.endsWith('/query-plan')) return nextPlan();
      if (path.endsWith('/query-status')) return nextStatus();
      if (path.endsWith('/query')) {
        queries.push(body);
        return nextQuery();
      }
      return {};
    },
    patch: async () => ({}),
    del: async () => ({}),
    bg: { get: async () => [], post: async () => ({}) },
  };
  const poll = loadSource(new URL('../src/lib/poll.ts', import.meta.url), {
    './api/lane': { inLane: (_l: unknown, fn: () => unknown) => fn(), tagSignal: () => {} },
  });
  const store = new Map<string, string>();
  const localStorage = {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
    removeItem: (k: string) => void store.delete(k),
  };
  const library = loadSource(new URL('../src/lib/stores/connectionList.svelte.ts', import.meta.url), {
    '../api/client': { api }, './workspace.svelte': { ws: { currentId: 'w1' } },
    '../rememberWork': { rememberWork: noop }, '../live': { appLive: { on: noop, onResync: noop } },
    '../storage': { lsGet: () => null, lsSet: noop },
  });
  const mod = loadSource(
    new URL('../src/lib/stores/database.svelte.ts', import.meta.url),
    withSrcKeys({
      './connectionList.svelte': library,
      '../api/client': {
        api,
        ApiError,
        isAbortError: (e: unknown) => e instanceof DOMException && e.name === 'AbortError',
        dbAssistStart: noop,
        dbAssistSummary: noop,
        dbAssistClose: noop,
        dbCloseConnection: () => Promise.resolve(),
        withDeadline: (p: Promise<unknown>) => p,
        READ_DEADLINE_MS: 1,
      },
      './auth.svelte': { auth: { isRoot: true, me: null, can: () => true } },
      './resource-access.svelte': { resourceAccess: { subscribe: noop } },
      '../confirm.svelte': {
        confirmer: {
          ask: async (message: string) => { asked.push(message); return opts.ask ?? true; },
          promptText: async (message: string, o: { title: string }) => {
            prompts.push({ message, title: o.title });
            return opts.typed ?? null;
          },
        },
      },
      './workspace.svelte': { ws: { currentId: 'w1' } },
      '../toast.svelte': {
        toasts: {
          error: (t: string) => toasts.push(`error:${t}`),
          info: (t: string) => toasts.push(`info:${t}`),
          warn: noop,
          success: noop,
        },
      },
      '../toastError': { toastError: () => {} },
      '../router.svelte': { router: { module: 'database' } },
      '../components/exporters': { downloadText: noop },
      '../database/mongo-format': { formatMongo: (s: string) => s },
      '../database/sql-util': {
        defaultVarSpec: (v: string) => ({ value: v, type: 'string', escape: true }),
        stripJavaStringConcat: (s: string) => s,
        maskQueryPlaceholders: (s: string) => s,
        unmaskQueryPlaceholders: (s: string) => s,
        isDdl: () => false,
        countStatements,
      },
      '../jsonTree/bson': { bsonScalar: (v: unknown) => v },
      '../database/filter-chips': filterChips,
      '../database/sql-dialect': sqlDialect,
      '../clipboard': { copyTextOrThrow: async () => {} },
      '../poll': poll,
      '../editor-history': { forgetEditorState: noop, forgetEditorStates: noop, hydrateEditorHistory: async () => {} },
      '../database/grid-tab-state': { dropGridState: noop, parkedEditCount: () => 0, releaseGridResult: noop },
      './db-result-budget': resultBudgetMod,
      '../database/error-normalize': { normalizeDbError: (_e: unknown, msg: string) => ({ title: msg }) },
      './clipHistory.svelte': { clipHistory: { setGuard: noop } },
      './dbPrefs.svelte': {
        dbPrefs: { warmRestored: 'background', keepAlive: false, setWarmRestored: noop, setKeepAlive: noop, onKeepAliveChange: () => noop },
        loadFlag: (_k: string, def: boolean) => def,
        saveFlag: noop,
      },
      '../lazyModule': { announceModule: noop },
      '../loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
    }),
    {
      localStorage, crypto: globalThis.crypto, performance: globalThis.performance, sessionStorage: { getItem: () => null, setItem: noop, removeItem: noop },
      ...(opts.fastTimers ? { setTimeout: (fn: () => void) => setImmediate(fn) } : {}),
    },
    { relative: true },
  );
  const db = mod.database;
  db.connections = [{ id: 'a', name: 'orders', kind: 'mysql', environment: 'dev' }];
  library.connectionList.rows = db.connections;
  db.selectedConn = db.connections[0]; // sourceHarness does not recompute Svelte derived fields
  db.selectedConnId = 'a';
  db.openConnIds = ['a'];
  // A tab showing page 1 of an auto-limited result.
  const t = db.tab;
  t.result = { columns: ['id'], rows: [[1]], auto_limited: 50 };
  t.ran_statement = 'SELECT * FROM orders';
  t.ran_node = null;
  t.offset = 0;
  return {
    db, t, toasts, prompts, queries, posts, asked, connectionList: library.connectionList,
    setNext: (fn: () => Promise<unknown>) => (nextQuery = fn),
    setCancel: (fn: () => Promise<unknown>) => (nextCancel = fn),
    setPlan: (fn: () => Promise<unknown>) => (nextPlan = fn),
    setStatus: (fn: () => Promise<unknown>) => (nextStatus = fn),
  };
}

test('a failed Next leaves the pager on the page still on screen', async () => {
  const h = setup();
  h.setNext(async () => { throw new ApiError('boom'); });
  const r = await h.db.runPage(1);
  assert.equal(r, null);
  assert.equal(h.queries[0].offset, 50, 'the page request asked for the next page');
  assert.equal(h.t.offset, 0, 'the footer must not say 51–100 over rows 1–50');
});

test('a stopped Next leaves the pager on the page still on screen', async () => {
  const h = setup();
  const pending = deferred<unknown>();
  h.setNext(() => pending.promise);
  const paging = h.db.runPage(1);
  await new Promise((r) => setTimeout(r, 0));
  h.db.abortQuery(h.t.id, { report: false });
  pending.reject(new DOMException('stopped', 'AbortError'));
  assert.equal(await paging, null);
  assert.equal(h.t.offset, 0);
  assert.ok(h.t.result, 'the page still on screen stays');
});

test('stopping a different statement drops the result it would sit under', async () => {
  const h = setup();
  const pending = deferred<unknown>();
  h.setNext(() => pending.promise);
  const run = h.db.runQuery('SELECT * FROM customers');
  await new Promise((r) => setTimeout(r, 0));
  h.db.abortQuery(h.t.id, { report: false });
  pending.reject(new DOMException('stopped', 'AbortError'));
  assert.equal(await run, null);
  assert.equal(h.t.result, null, 'the orders result must not show under the customers statement');
});

test('a successful Next keeps the new offset', async () => {
  const h = setup();
  h.setNext(async () => ({ columns: ['id'], rows: [[51]], auto_limited: 50 }));
  const r = await h.db.runPage(1);
  assert.ok(r);
  assert.equal(h.t.offset, 50);
});

test('guarded-write gate: titled by environment, no glyph', async () => {
  const h = setup({ typed: null });
  assert.equal(await h.db.confirmGuardedWrite({ name: 'orders', environment: 'dev' }), 'declined');
  assert.equal(await h.db.confirmGuardedWrite({ name: 'orders', environment: 'prod' }), 'declined');
  assert.deepEqual(h.prompts.map((p) => p.title), ['Confirm write on a read-only connection', 'Confirm production write']);
  assert.deepEqual(h.toasts, [], 'a plain cancel is reported by the caller, not the gate');
});

test('guarded-write gate: a mistyped name is explained and answers mismatch', async () => {
  const h = setup({ typed: 'order' });
  assert.equal(await h.db.confirmGuardedWrite({ name: 'orders', environment: 'prod' }), 'mismatch');
  assert.deepEqual(h.toasts, ['info:Nothing was changed']);
  const ok = setup({ typed: '  ORDERS ' });
  assert.equal(await ok.db.confirmGuardedWrite({ name: 'orders', environment: 'prod' }), 'confirmed');
});


test('Explain works on one statement: the one given, never a buffer of several (C-001)', async () => {
  const h = setup();
  h.db.capabilities = { sql: true, engine: 'mysql' };
  h.t.statement = 'SELECT 1; DELETE FROM t;';
  await h.db.runs.explainPlan();
  assert.equal(h.posts.length, 0, 'a buffer of two statements is refused, not explained');
  assert.ok(h.toasts.includes('error:Explain one statement at a time'));
  h.setPlan(async () => { throw new ApiError('no plan'); });
  await h.db.runs.explainPlan({ statement: 'SELECT 1' });
  assert.deepEqual(h.posts.map((p) => [p.path.split('/').pop(), p.body.statement]), [
    ['query-plan', 'SELECT 1'],
    ['query', 'EXPLAIN SELECT 1'],
  ], 'the plan request and its raw fallback carry only the statement at the caret');
});

test('the raw EXPLAIN fallback is a tracked run: Stop cancels it and the grid names the plan (C-095)', async () => {
  const h = setup();
  h.db.capabilities = { sql: true, engine: 'mysql' };
  const pending = deferred<unknown>();
  h.setNext(() => pending.promise);
  const run = h.db.runs.runExplain({ statement: 'SELECT * FROM orders' });
  await Promise.resolve();
  const queryId = h.queries[0].query_id;
  assert.ok(queryId, 'the EXPLAIN carries a query_id');
  h.db.abortQuery();
  const cancel = h.posts.find((p) => p.path.endsWith('/cancel'));
  assert.equal(cancel?.body.query_id, queryId, 'Stop asks the server to cancel this run');
  pending.resolve({ columns: ['id'], rows: [] });
  await run;
  const h2 = setup();
  h2.db.capabilities = { sql: true, engine: 'mysql' };
  h2.setNext(async () => ({ columns: ['id', 'select_type'], rows: [[1, 'SIMPLE']] }));
  await h2.db.runs.runExplain({ statement: 'SELECT * FROM orders' });
  assert.equal(h2.t.ran_statement, 'EXPLAIN SELECT * FROM orders');
});

test('a lost run keeps being polled past five failures and installs its result (C-099)', async () => {
  const h = setup({ fastTimers: true });
  let calls = 0;
  const api = h.db.runs;
  const t = h.t;
  t.pending = { queryId: 'q1', connId: 'a', sql: 'SELECT 1', node: null, startedAt: Date.now() };
  h.setStatus(async () => {
    if (++calls <= 6) throw new Error('daemon unreachable');
    return { status: 'done', result: { columns: ['x'], rows: [[1]] } };
  });
  await api.reattach(t);
  assert.equal(calls, 7, 'polled again after the fifth failure');
  assert.equal(t.running, false);
  assert.deepEqual(JSON.parse(JSON.stringify(t.result.rows)), [[1]], 'the result is installed');
  assert.equal(t.ran_statement, 'SELECT 1');
  assert.ok(!t.pending, 'the marker is cleared');
});

test('a plan belongs to its tab, and one that lands after a tab switch is dropped (C-132)', async () => {
  const h = setup();
  h.db.capabilities = { sql: true, engine: 'mysql' };
  h.setPlan(async () => ({ engine: 'mysql', root: {} }));
  await h.db.runs.explainPlan({ statement: 'SELECT 1' });
  const first = h.db.tab.uid;
  assert.equal(h.db.runs.planTabUid, first, 'the plan names the explained tab');
  h.db.closePlan();
  const pending = deferred<unknown>();
  h.setPlan(() => pending.promise);
  const run = h.db.runs.explainPlan({ statement: 'SELECT 1' });
  h.db.newTab('SELECT 2');
  assert.notEqual(h.db.tab.uid, first);
  pending.resolve({ engine: 'mysql', root: {} });
  await run;
  assert.equal(h.db.planOpen, false, 'a late plan does not pop open over the other tab');
  assert.equal(h.db.queryPlan, null);
});

// C-276: the pager asks before un-applied edits on this page are dropped; Stay sends nothing.
test('paging away from un-applied edits asks first', async () => {
  const stay = setup({ ask: false });
  stay.db.livePendingEdits = 2;
  assert.equal(await stay.db.runPage(1), null);
  assert.equal(stay.asked.length, 1);
  assert.equal(stay.queries.length, 0, 'Stay sends no query');
  assert.equal(stay.t.offset, 0);
  const go = setup();
  go.db.livePendingEdits = 1;
  go.setNext(async () => ({ columns: ['id'], rows: [[51]], auto_limited: 50 }));
  assert.ok(await go.db.runPage(1));
  assert.equal(go.queries.length, 1);
  const agent = setup({ ask: false });
  agent.db.livePendingEdits = 1;
  await agent.db.runPage(1, { readOnly: true });
  assert.equal(agent.asked.length, 0, 'an agent page command is not a person at the pager');
});

// C-217: jump to page 40 asks for offset 39 × page size, without the next-page cursor.
test('a page jump requests its offset and no keyset cursor', async () => {
  const h = setup();
  h.t.result = { ...h.t.result, next_cursor: 'c1' };
  h.setNext(async () => ({ columns: ['id'], rows: [[1951]], auto_limited: 50 }));
  await h.db.runPage(39);
  assert.equal(h.queries[0].offset, 39 * 50);
  assert.equal(h.queries[0].cursor, undefined);
  assert.equal(h.t.offset, 39 * 50);
});

// C-190: a page the 32 MiB budget cut after 160 of 500 rows continues at row 161.
test('Next after a size-clipped page continues at the first unseen row', async () => {
  const h = setup();
  h.t.result = { columns: ['id'], rows: Array.from({ length: 160 }, (_, i) => [i]), auto_limited: 500, truncated: true, truncated_reason: 'bytes' };
  h.setNext(async () => ({ columns: ['id'], rows: [[160]], auto_limited: 500 }));
  await h.db.runPage(1);
  assert.equal(h.queries[0].offset, 160);
  assert.equal(h.queries[0].max_rows ?? h.queries[0].maxRows, 500, 'the page size stays the LIMIT');
  assert.equal(h.t.offset, 160);
});

// C-102: the tab's "Keep running after a failed statement" reaches the request.
test('continue on error rides the run request only when the tab asks for it', async () => {
  const h = setup();
  h.setNext(async () => ({ columns: ['id'], rows: [[1]] }));
  await h.db.runQuery('SELECT 1; SELECT 2');
  assert.equal(h.queries[0].continue_on_error, undefined);
  h.t.continue_on_error = true;
  await h.db.runQuery('SELECT 1; SELECT 2');
  assert.equal(h.queries[1].continue_on_error, true);
});

test('editing the SQL buffer preserves paging for the displayed statement', async () => {
  const h = setup();
  h.t.offset = 100;
  h.db.setStatement('SELECT * FROM customers');
  await h.db.runPage(1);
  assert.equal(h.queries[0].statement, 'SELECT * FROM orders');
  assert.equal(h.queries[0].offset, 150);
  assert.equal(h.t.statement, 'SELECT * FROM customers');
});

test('a failed fresh run leaves the displayed offset and a successful one resets it', async () => {
  const h = setup();
  h.t.offset = 100;
  h.setNext(async () => { throw new ApiError('unavailable'); });
  await h.db.runQuery(h.t.ran_statement);
  assert.equal(h.t.offset, 100);
  h.setNext(async () => ({ columns: ['id'], rows: [[1]] }));
  await h.db.runQuery(h.t.ran_statement);
  assert.equal(h.t.offset, 0);
  assert.ok(h.queries.every((q) => q.offset === undefined));
});

test('a detached page restores its own offset through tab persistence', async () => {
  const h = setup();
  const query = deferred<unknown>();
  h.setNext(() => query.promise);
  const run = h.db.runPage(3);
  h.db.persist.flushPersistTabs();
  const restored = h.db.persist.restoreTabs('a').tabs[0];
  restored.statement = 'SELECT id FROM another_table';
  query.resolve({ columns: ['id'], rows: [[151]] });
  await run;
  h.setStatus(async () => ({ status: 'done', result: { columns: ['id'], rows: [[151]] } }));
  await h.db.runs.reattach(restored);
  assert.equal(restored.ran_statement, 'SELECT * FROM orders');
  assert.equal(restored.statement, 'SELECT id FROM another_table');
  assert.equal(restored.offset, 150);
  assert.equal(restored.result.rows[0][0], 151);
});

test('the pager cannot use a discard approval for a replacement result', async () => {
  const h = setup();
  h.db.livePendingEdits = 1;
  const run = h.db.runPage(1);
  h.t.result = { columns: ['id'], rows: [[5]], auto_limited: 10 };
  h.t.ran_statement = 'SELECT * FROM customers';
  await run;
  assert.equal(h.queries.length, 0);
});

test('a lost query shows running until the status poll finishes', async () => {
  const h = setup();
  const poll = deferred<unknown>();
  h.setNext(async () => { throw new TypeError('connection interrupted'); });
  h.setStatus(() => poll.promise);
  await h.db.runPage(1);
  const during = { running: h.t.running, offset: h.t.offset };
  poll.resolve({ status: 'unknown' });
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(during, { running: true, offset: 0 });
  assert.equal(h.t.running, false);
  assert.equal(h.t.offset, 0);
});

test('a replacement detached query gets its own status poll on the same tab', async () => {
  const h = setup();
  const first = deferred<unknown>();
  h.t.pending = { queryId: 'old', connId: 'a' };
  h.setStatus(() => first.promise);
  const old = h.db.runs.reattach(h.t);
  h.t.pending = { queryId: 'new', connId: 'a', sql: 'SELECT 2' };
  h.setStatus(async () => ({ status: 'done', result: { columns: ['id'], rows: [[2]] } }));
  await h.db.runs.reattach(h.t);
  first.resolve({ status: 'done', result: { columns: ['id'], rows: [[1]] } });
  await old;
  assert.equal(h.t.ran_statement, 'SELECT 2');
  assert.equal(h.t.result.rows[0][0], 2);
  assert.equal(h.t.pending, null);
});

test('background completion clears the pending marker on the owning connection', async () => {
  const h = setup();
  const query = deferred<unknown>();
  h.setNext(() => query.promise);
  const run = h.db.runQuery('SELECT 1');
  h.db.persist.flushPersistTabs();
  h.db.conn.snapshots.set('a', { tabs: [h.t], activeTab: 0, activeDb: null });
  h.db.selectedConnId = 'b';
  h.db.tabs = [];
  query.resolve({ columns: ['id'], rows: [[1]] });
  await run;
  h.db.persist.flushPersistTabs();
  assert.equal(h.db.persist.restoreTabs('a').tabs[0].pending, null);
});

test('Next cannot run an old result on a reconfigured SSH destination', async () => {
  const h = setup();
  h.setNext(async () => ({ columns: ['id'], rows: [[1]], auto_limited: 50 }));
  await h.db.runQuery('SELECT * FROM orders');
  h.connectionList.upsert({ ...h.db.connections[0], params: { host: 'another', ssh: { host: 'bastion' } } }, true);
  await h.db.runPage(1);
  assert.equal(h.queries.length, 1);
});

test('failed plan never runs raw EXPLAIN after switching tab, scope, or endpoint', async () => {
  for (const move of ['tab', 'schema', 'profile']) {
    const h = setup();
    h.db.capabilities = { sql: true, engine: 'mysql' };
    const plan = deferred<unknown>();
    h.setPlan(() => plan.promise);
    const run = h.db.runs.explainPlan({ statement: 'SELECT * FROM orders' });
    if (move === 'tab') h.db.newTab('SELECT 2');
    if (move === 'schema') h.db.activeDb = 'other';
    if (move === 'profile') h.connectionList.rows = [{ ...h.db.selectedConn, params: { host: 'other' } }];
    plan.reject(new ApiError('no plan'));
    await run;
    assert.equal(h.queries.length, 0, move);
  }
});

test('a slow plan cannot replace a newer plan, reopen a closed plan or cancel a newer query', async () => {
  for (const action of ['explain', 'close', 'run']) {
    const h = setup();
    h.db.capabilities = { sql: true, engine: 'mysql' };
    const old = deferred<unknown>();
    h.setPlan(() => old.promise);
    const pending = h.db.runs.explainPlan({ statement: 'SELECT 1' });
    if (action === 'explain') {
      h.setPlan(async () => ({ name: 'latest' }));
      await h.db.runs.explainPlan({ statement: 'SELECT 2' });
    } else if (action === 'close') h.db.closePlan();
    else await h.db.runQuery('SELECT 3');
    if (action === 'run') old.reject(new ApiError('no plan'));
    else old.resolve({ name: 'old' });
    await pending;
    assert.equal(h.db.queryPlan?.name, action === 'explain' ? 'latest' : undefined, action);
    assert.equal(h.queries.length, action === 'run' ? 1 : 0);
  }
});

test('read-only profiles return rows but never offer or retry denied writes for people or agents', async () => {
  for (const [agent, refusal] of [
    [false, 'read_only_connection: orders refuses writes'],
    [true, 'read_only: statement would write'],
    [false, 'write_blocked: read-only'],
  ] as const) {
    const h = setup({ typed: 'orders' });
    h.db.selectedConn.read_only = true;
    h.db.selectedConn.environment = 'prod';
    const opts = agent ? { readOnly: true, agentLabel: 'Agent', confirmWrite: async () => true } : {};
    h.setNext(async () => ({ columns: ['id'], rows: [[42]] }));
    const result = await h.db.runQuery('SELECT id FROM orders', null, opts);
    assert.equal(result.rows[0][0], 42);
    h.setNext(async () => { throw new ApiError(refusal); });
    assert.equal(await h.db.runQuery('DELETE FROM orders', null, opts), null);
    assert.ok(h.t.error.includes(refusal));
    assert.equal(h.prompts.length, 0);
    assert.equal(h.queries.length, 2);
    assert.ok(h.queries.every(q => q.confirm_write === false));
    if (agent) assert.ok(h.queries.every(q => q.read_only === true));
  }
});

test('read-only Redis can still approve a blocking read', async () => {
  const h = setup({ typed: 'orders' });
  h.db.selectedConn.kind = 'redis';
  h.db.selectedConn.read_only = true;
  h.setNext(async () => {
    h.setNext(async () => ({ columns: ['key'], rows: [['fixture']] }));
    throw new ApiError('write_blocked: KEYS blocks the Redis server');
  });
  const result = await h.db.runQuery('KEYS *');
  assert.equal(result.rows[0][0], 'fixture');
  assert.deepEqual(h.prompts.map(p => p.title), ['Confirm blocking command']);
  assert.deepEqual(h.queries.map(q => q.confirm_write), [false, true]);
});

test('confirmed retries keep the issuing tab batch options and limit', async () => {
  const h = setup({ typed: 'orders' });
  h.db.rowLimit = 100;
  h.setNext(async () => {
    h.db.newTab('SELECT 2');
    h.db.tab.continue_on_error = true;
    h.db.rowLimit = 1000;
    h.setNext(async () => ({ rows: [], columns: [] }));
    throw new ApiError('write_blocked: read-only');
  });
  await h.db.runQuery('UPDATE t SET v=1; UPDATE t SET v=2');
  assert.deepEqual(h.queries.map(q => [q.continue_on_error, q.max_rows]), [[undefined, 100], [undefined, 100]]);
});

test('Stop does not leave same-text results from a different database in place', async () => {
  const h = setup();
  h.t.ran_node = 'db:first';
  const pending = h.db.runQuery(h.t.ran_statement, 'db:other');
  h.db.abortQuery();
  await pending;
  assert.equal(h.t.result, null);
});

test('a transport AbortError without Stop still reattaches to the pending query', async () => {
  const h = setup();
  h.setNext(async () => { throw new DOMException('aborted', 'AbortError'); });
  h.setStatus(async () => ({ status: 'done', result: { columns: ['id'], rows: [[42]] } }));
  await h.db.runQuery('SELECT 42');
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(h.t.result.rows[0][0], 42);
  assert.equal(h.t.pending, null);
});

test('absolute page jumps remain aligned after a byte-clipped result', async () => {
  const h = setup();
  h.t.offset = 20;
  h.t.result = { ...h.t.result, truncated_reason: 'bytes', next_cursor: 'next' };
  await h.db.runPage({ page: 2 });
  assert.equal(h.queries[0]?.offset, 50);
  assert.equal(h.queries[0]?.cursor, undefined);
});

test('normal and recovered background runs invalidate cached history while another history is visible', async () => {
  for (const detached of [false, true]) {
    const h = setup();
    const db = h.db;
    db.sideTab = 'history';
    db.schemaRoot = [{ id: 'orders' }];
    db.conn.ensureHistoryLoaded('a');
    await new Promise(resolve => setImmediate(resolve));
    const wait = deferred<unknown>();
    h.setNext(() => wait.promise);
    h.setStatus(async () => ({ status: 'done', result: { rows: [[1]], columns: ['id'] } }));
    const run = db.runQuery('SELECT 1');
    await db.openConnection('b');
    db.sideTab = 'history';
    if (detached) wait.reject(new Error('offline'));
    else wait.resolve({ rows: [[1]], columns: ['id'] });
    await run;
    await new Promise(resolve => setImmediate(resolve));
    const requested: string[] = [];
    db.loadHistory = async (id: string) => { requested.push(id); };
    await db.openConnection('a');
    assert.deepEqual(requested, ['a']);
  }
});

test('assistant Run stops when the editor changed between insert and dispatch', async () => {
  const h = setup();
  h.db.openAssist('nl');
  h.db.assistProposedSql = 'SELECT 1';
  const running = h.db.runAssistSql();
  h.db.newTab('SELECT private FROM internal');
  await running;
  assert.deepEqual(h.queries, []);
});

test('Stop immediately releases paging, keeps page 1 and reports the engine response', async () => {
  for (const [status, expected] of [
    ['aborted', /may still finish/], ['not_stoppable', /continues running/],
    ['cancelled', /confirmed cancellation/], ['not_running', /no running query/],
    ['unknown', /did not confirm/],
  ] as const) {
    const h = setup();
    const pending = deferred<unknown>();
    h.setNext(() => pending.promise);
    h.setCancel(async () => ({ status }));
    const page = h.db.runPage(1);
    await new Promise((r) => setTimeout(r, 0));
    const id = h.t.pending.queryId;
    h.db.abortQuery(h.t.id, {report:true});
    assert.equal(h.t.running, false);
    assert.equal(h.t.offset, 0);
    pending.resolve({ columns: ['id'], rows: [[51]] });
    await page;
    assert.equal(h.t.result.rows[0][0], 1);
    assert.equal(h.t.stopNotice.queryId, id);
    assert.match(h.t.stopNotice.message, expected);
  }
});

test('a late server cancel reply cannot overwrite a new run', async () => {
  const h = setup();
  const cancel = deferred<unknown>();
  const page = deferred<unknown>();
  h.setCancel(() => cancel.promise);
  h.setNext(() => page.promise);
  const pending = h.db.runPage(1);
  await new Promise((r) => setTimeout(r, 0));
  h.db.abortQuery(h.t.id, {report:true});
  h.setNext(async () => ({ columns:['id'], rows:[[10]] }));
  await h.db.runQuery('SELECT id FROM products');
  cancel.resolve({status:'not_stoppable'});
  page.resolve({columns:['id'], rows:[[51]]});
  await pending;
  assert.equal(h.t.stopNotice, undefined);
  assert.equal(h.t.result.rows[0][0],10);
});

test('million-row fixture uses the real pager with a bounded resident result and aborts its final wait', async () => {
  const h = setup();
  const n = 1000;
  const makePage = (offset:number) => ({
    columns:[{name:'id'},{name:'status'},{name:'payload'}],
    rows:Array.from({length:n}, (_,i) => [offset+i+1, null, {items:['',i]}]),
    auto_limited:n, truncated:offset+n<1_000_000, stats:{duration_ms:2,row_count:n},
  });
  h.t.result = makePage(0);
  let peak = 0;
  let pages = 1;
  const budget = resultBudgetMod.resultBudget;
  const original = budget.budget;
  try {
    budget.budget = 1024*1024;
    for (let offset=n; offset<1_000_000; offset+=n) {
      h.setNext(async () => makePage(offset));
      const result = await h.db.runPage(1);
      assert.equal(h.queries.at(-1).offset,offset);
      assert.equal(result.rows[0][0],offset+1);
      assert.equal(h.t.offset, offset);
      peak = Math.max(peak, budget.total);
      pages++;
    }
    assert.equal(pages,1000);
    assert.ok(peak > 0 && peak < budget.budget);
    const pending = deferred<unknown>();
    h.setNext(() => pending.promise);
    h.setCancel(async () => ({status:'cancelled'}));
    const back = h.db.runPage(-1);
    await new Promise((r) => setTimeout(r, 0));
    const start = performance.now();
    h.db.abortQuery(h.t.id, {report:true});
    assert.equal(h.t.running,false);
    console.log('Database pager fixture', {pages, estimatedPeakBytes:peak, budget:budget.budget, releaseMs:performance.now()-start});
    pending.resolve(makePage(998_000));
    await back;
    assert.equal(h.t.offset,999_000);
  } finally {
    budget.forget(h.t.uid);
    budget.budget = original;
  }
});

test('an oversized page respects the cache budget and resumes before the skipped cursor', async () => {
  const h = setup();
  const budget = resultBudgetMod.resultBudget;
  const original = budget.budget;
  try {
    budget.budget=512;
    h.setNext(async () => {
      const start = h.queries.at(-1).offset ?? 0;
      return {
        columns:[{name:'id'},{name:'name'}], stats:{row_count:50,duration_ms:2},
        rows:Array.from({length:50},(_,i) => [i+start,'x'.repeat(48)]),
        auto_limited:50,truncated:true,next_cursor:{_id:start+49},
      };
    });
    const first = await h.db.runQuery('SELECT * FROM orders ORDER BY id');
    assert.equal(first.rows.length,3);
    assert.equal(first.stats.row_count,3);
    assert.ok(resultBudgetMod.isCacheClipped(first));
    assert.equal(resultBudgetMod.estimateResultBytes(first),480);
    await h.db.runPage(1);
    assert.equal(h.queries.at(-1).cursor,undefined);
    assert.equal(h.t.offset,3);
    await h.db.runPage(1);
    assert.equal(h.t.offset,6);
    await h.db.runPage(-1);
    assert.equal(h.t.offset,3);
    budget.budget=8;
    const tooBig = await h.db.runPage(1);
    assert.equal(tooBig.rows.length,0);
    assert.match(tooBig.message,/exceeds the result cache/);
    assert.equal(tooBig.truncated,false);
  } finally {
    budget.forget(h.t.uid);
    budget.budget=original;
  }
});

test('FK navigation never escalates a rejected read-only lookup into a write retry', async () => {
  const h = setup({ typed: 'orders' });
  h.db.selectedConn.environment = 'prod';
  h.setNext(async () => { throw new ApiError('write_blocked: read-only'); });
  await h.db.runQuery('SELECT * FROM staff WHERE id = 1 LIMIT 1', null, { readOnly: true, strictReadOnly: true });
  assert.equal(h.queries.length, 1);
  assert.equal(h.queries[0].read_only, true);
  assert.equal(h.prompts.length, 0);
});
