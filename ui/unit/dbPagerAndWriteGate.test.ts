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
  let nextPlan: () => Promise<unknown> = async () => ({});
  let nextStatus: () => Promise<unknown> = async () => ({ status: 'unknown' });
  const api = {
    get: async () => [],
    post: async (path: string, body: any) => {
      posts.push({ path, body });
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
  const mod = loadSource(
    new URL('../src/lib/stores/database.svelte.ts', import.meta.url),
    withSrcKeys({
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
  db.selectedConnId = 'a';
  db.openConnIds = ['a'];
  // A tab showing page 1 of an auto-limited result.
  const t = db.tab;
  t.result = { columns: ['id'], rows: [[1]], auto_limited: 50 };
  t.ran_statement = 'SELECT * FROM orders';
  t.ran_node = null;
  t.offset = 0;
  return {
    db, t, toasts, prompts, queries, posts, asked,
    setNext: (fn: () => Promise<unknown>) => (nextQuery = fn),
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
