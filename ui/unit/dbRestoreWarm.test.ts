// Database Explorer restore: every tab chip at once, the ACTIVE connection
// dials first, the rest warm in the background at most 3 at a time without
// moving focus, and a close mid-warm writes nothing back.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as resultBudgetMod from '../src/lib/stores/db-result-budget.ts';
import * as filterChips from '../src/lib/database/filter-chips.ts';
import * as sqlDialect from '../src/lib/database/sql-dialect.ts';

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

type Call = { method: string; path: string; lane: 'int' | 'bg' | 'long' };

function setup(ids: string[], selected: string, opts: { onClick?: boolean } = {}) {
  const calls: Call[] = [];
  const schema = new Map<string, ReturnType<typeof deferred<unknown>>>();
  const schemaHeaders = new Map<string, (headers: Headers) => void>();
  const tests = new Map<string, ReturnType<typeof deferred<unknown>>>();
  let bgInFlight = 0;
  let bgPeak = 0;
  const route = (method: string, path: string, lane: 'int' | 'bg' | 'long'): Promise<unknown> => {
    calls.push({ method, path, lane });
    const m = /^\/connections\/([^/]+)\/db\/schema$/.exec(path);
    if (m) {
      const d = deferred<unknown>();
      schema.set(`${lane}:${m[1]}`, d);
      if (lane === 'bg') {
        bgInFlight++;
        bgPeak = Math.max(bgPeak, bgInFlight);
        return d.promise.finally(() => bgInFlight--);
      }
      return d.promise;
    }
    const tm = /^\/connections\/([^/]+)\/db\/test$/.exec(path);
    if (tm && lane === 'long') {
      const d = deferred<unknown>();
      tests.set(tm[1], d);
      return d.promise;
    }
    if (path.endsWith('/capabilities')) {
      return Promise.resolve({ engine: 'mysql', query_language: 'sql', joins: true });
    }
    return Promise.resolve(path.includes('/test') ? { ok: true, message: '' } : []);
  };
  class ApiError extends Error {}
  const get = (lane: 'int' | 'bg') => (path: string, _signal?: AbortSignal, options?: { onHeaders?: (headers: Headers) => void }) => {
    const m = /^\/connections\/([^/]+)\/db\/schema$/.exec(path);
    if (m && options?.onHeaders) schemaHeaders.set(`${lane}:${m[1]}`, options.onHeaders);
    return route('GET', path, lane);
  };
  const api = {
    get: get('int'),
    post: (p: string) => route('POST', p, 'int'),
    patch: (p: string) => route('PATCH', p, 'int'),
    del: (p: string) => route('DELETE', p, 'int'),
    bg: {
      get: get('bg'),
      post: (p: string) => route('POST', p, 'bg'),
    },
    long: {
      get: (p: string) => route('GET', p, 'long'),
      post: (p: string) => route('POST', p, 'long'),
    },
  };
  const poll = loadSource(new URL('../src/lib/poll.ts', import.meta.url), {
    './api/lane': { inLane: (_l: unknown, fn: () => unknown) => fn(), tagSignal: () => {} },
  });
  const noop = () => {};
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
      },
      './auth.svelte': { auth: { isRoot: true, me: null, can: () => true } },
      './resource-access.svelte': { resourceAccess: { subscribe: noop } },
      '../confirm.svelte': { confirmer: { ask: async () => true } },
      './workspace.svelte': { ws: { currentId: 'w1' } },
      '../toast.svelte': { toasts: { error: noop, info: noop, warn: noop, success: noop } }, '../toastError': { toastError: () => {} },
      '../router.svelte': { router: { module: 'database' } },
      '../components/exporters': { downloadText: noop },
      '../database/mongo-format': { formatMongo: (s: string) => s },
      '../database/sql-util': {
        defaultVarSpec: (v: string) => ({ value: v, type: 'string', escape: true }),
        stripJavaStringConcat: (s: string) => s,
        maskQueryPlaceholders: (s: string) => s,
        unmaskQueryPlaceholders: (s: string) => s,
      },
      '../jsonTree/bson': { bsonScalar: (v: unknown) => v },
      '../database/filter-chips': filterChips,
      '../database/sql-dialect': sqlDialect,
      '../clipboard': { copyTextOrThrow: async () => {} },
      '../poll': poll,
      '../editor-history': {
        forgetEditorState: noop,
        forgetEditorStates: noop,
        hydrateEditorHistory: async () => {},
      },
      '../database/grid-tab-state': { dropGridState: noop, parkedEditCount: () => 0, releaseGridResult: noop },
      './db-result-budget': resultBudgetMod,
      '../database/error-normalize': { normalizeDbError: (_e: unknown, msg: string) => ({ title: msg }) },
      './clipHistory.svelte': { clipHistory: { setGuard: noop } },
      './dbPrefs.svelte': (() => {
        const prefs = {
          warmRestored: 'background' as 'background' | 'on-click',
          keepAlive: true,
          setWarmRestored(mode: 'background' | 'on-click') { prefs.warmRestored = mode; },
          setKeepAlive(on: boolean) { prefs.keepAlive = on; },
          onKeepAliveChange: () => noop,
        };
        return {
          dbPrefs: prefs,
          loadFlag: (key: string, def: boolean) => { const v = localStorage.getItem(key); return v === null ? def : v === '1'; },
          saveFlag: (key: string, on: boolean) => localStorage.setItem(key, on ? '1' : '0'),
        };
      })(),
      '../lazyModule': { announceModule: noop },
      '../loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
    }),
    { localStorage, crypto: globalThis.crypto, performance: globalThis.performance, sessionStorage: { getItem: () => null, setItem: noop, removeItem: noop } },
    { relative: true },
  );
  const db = mod.database;
  if (opts.onClick) db.setWarmRestored('on-click');
  db.connections = ids.map((id) => ({ id, name: id, kind: 'mysql' }));
  localStorage.setItem('otto_db_open', JSON.stringify({ open: ids, selected }));
  return { db, calls, schema, schemaHeaders, tests, store, peak: () => bgPeak };
}

const flush = () => new Promise((r) => setTimeout(r, 0));
const schemaCalls = (calls: Call[]) =>
  calls.filter((c) => /\/db\/schema$/.test(c.path)).map((c) => `${c.lane}:${c.path.split('/')[2]}`);

test('schema versions follow the active and warming connections without extra probes', async () => {
  const { db, calls, schema, schemaHeaders } = setup(['a', 'b'], 'a');
  db.connections[0].kind = 'mongodb';
  const done = db.restoreWorkbench();
  await flush();
  schemaHeaders.get('int:a')!(new Headers({ 'x-otto-server-version': '7.0.15' }));
  schemaHeaders.get('bg:b')!(new Headers({ 'X-Otto-Server-Version': '8.0.36' }));
  schema.get('int:a')!.resolve([]);
  schema.get('bg:b')!.resolve([]);
  await done;
  await flush();
  assert.equal(db.connStatus.get('a').serverVersion, '7.0.15');
  assert.equal(db.connStatus.get('b').serverVersion, '8.0.36');
  for (const headers of [new Headers(), new Headers({ 'X-Otto-Server-Version': '  ' })]) {
    const refresh = db.tree.loadSchemaRoot('a');
    schemaHeaders.get('int:a')!(headers);
    schema.get('int:a')!.resolve([]);
    assert.equal(await refresh, true);
    assert.equal(db.connStatus.get('a').serverVersion, '7.0.15');
  }
  assert.deepEqual(schemaCalls(calls), ['int:a', 'bg:b', 'int:a', 'int:a']);
  assert.equal(calls.some(c => c.path.endsWith('/db/test')), false);
});

test('closing during a schema fetch discards the late version and status', async () => {
  const { db, schema, schemaHeaders } = setup(['a', 'b'], 'a');
  const done = db.restoreWorkbench();
  await flush();
  db.closeConnection('b');
  db.closeConnection('a');
  for (const key of ['int:a', 'bg:b']) {
    schemaHeaders.get(key)!(new Headers({ 'X-Otto-Server-Version': 'stale' }));
    schema.get(key)!.resolve([]);
  }
  await done;
  await flush();
  assert.equal(db.connStatus.size, 0);
});

test('restore: active connection first, the rest warm 3 at a time without stealing focus', async () => {
  const ids = ['a', 'b', 'c', 'd', 'e'];
  const { db, calls, schema, peak } = setup(ids, 'c');
  const done = db.restoreWorkbench();
  await flush();
  // Every chip at once; the others are "not connected yet" (or connecting).
  assert.deepEqual([...db.openConnIds], ids);
  assert.equal(db.selectedConnId, 'c');
  const first = schemaCalls(calls);
  assert.equal(first[0], 'int:c', 'the selected connection dials first');
  assert.deepEqual(first.slice(1).sort(), ['bg:a', 'bg:b', 'bg:d'], 'three background warms in flight');
  assert.equal(db.connStatus.get('e').phase, 'idle');
  // The active one lands; the warms keep the selection where it is.
  schema.get('int:c')!.resolve([{ id: 'db:x', label: 'x', kind: 'database' }]);
  await done;
  schema.get('bg:a')!.resolve([]);
  await flush();
  await flush();
  assert.ok(schemaCalls(calls).includes('bg:e'), 'the 4th background warm starts once a slot frees');
  for (const id of ['b', 'd', 'e']) schema.get(`bg:${id}`)!.resolve([]);
  await flush();
  await flush();
  assert.ok(peak() <= 3, `at most 3 concurrent warms (saw ${peak()})`);
  assert.equal(db.selectedConnId, 'c', 'focus never moved during the warm-up');
  assert.equal(db.connStatus.get('b').phase, 'ready');
});

test('restore: a close during the warm-up writes no snapshot', async () => {
  const { db, schema } = setup(['a', 'b'], 'a');
  const done = db.restoreWorkbench();
  await flush();
  schema.get('int:a')!.resolve([]);
  await done;
  db.closeConnection('b');
  schema.get('bg:b')?.resolve([]);
  await flush();
  await flush();
  assert.equal(db.conn.snapshots.has('b'), false);
  assert.equal(db.connStatus.has('b'), false);
});

test('restore: "connect on click only" leaves the other tabs idle', async () => {
  const { db, calls, schema } = setup(['a', 'b', 'c'], 'b', { onClick: true });
  const done = db.restoreWorkbench();
  await flush();
  schema.get('int:b')!.resolve([]);
  await done;
  await flush();
  assert.deepEqual(schemaCalls(calls), ['int:b']);
  assert.equal(db.connStatus.get('a').phase, 'idle');
  assert.equal(db.connStatus.get('c').phase, 'idle');
});

test('a tab keeps its uid and its run start time across a reload', async () => {
  const { db, schema } = setup(['a'], 'a');
  const done = db.restoreWorkbench();
  await flush();
  schema.get('int:a')!.resolve([]);
  await done;
  const t = db.tabs[0];
  assert.match(t.uid, /\S{8,}/);
  t.pending = { queryId: 'q1', connId: 'a', sql: 'SELECT SLEEP(5)', node: null, startedAt: 1_700_000_000_000 };
  db.persist.persistTabsNow('a');
  const back = db.persist.restoreTabs('a');
  assert.equal(back.tabs[0].uid, t.uid, 'the undo-history key survives');
  assert.equal(back.tabs[0].pending.startedAt, 1_700_000_000_000, 'the timer keeps counting from the real start');
  assert.notEqual(back.tabs[0].id, undefined);
});

test('a daemon restart marks open connections stale and re-warms them', async () => {
  const { db, calls, schema } = setup(['a', 'b'], 'a');
  const done = db.restoreWorkbench();
  await flush();
  schema.get('int:a')!.resolve([]);
  await done;
  schema.get('bg:b')!.resolve([{ id: 'db:x', label: 'x', kind: 'database' }]);
  await flush();
  await flush();
  assert.equal(db.connStatus.get('b').phase, 'ready');
  const before = schemaCalls(calls).length;
  db.onDaemonRestart();
  await flush();
  const after = schemaCalls(calls).slice(before);
  assert.deepEqual([...after].sort(), ['bg:b', 'int:a'], 'selected reloads, the other re-warms');
  assert.equal(db.connStatus.get('b').phase, 'connecting');
  schema.get('bg:b')!.resolve([{ id: 'db:y', label: 'y', kind: 'database' }]);
  await flush();
  await flush();
  assert.equal(db.conn.snapshots.get('b').schemaRoot[0].id, 'db:y', 'the parked tree is refilled in place');
});

test('restoreWorkbench(priorityId): DB deep-link opens FIRST without blocking behind saved tab A, and defers bg warming', async () => {
  const { db, calls, schema } = setup(['a', 'c'], 'a');
  db.connections = ['a', 'b', 'c'].map((id) => ({ id, name: id, kind: 'mysql' }));
  // Deep-link directly to B while saved tabs are [a, c] with selected = a.
  await db.restoreWorkbench('b');
  await flush();
  assert.deepEqual([...db.openConnIds], ['a', 'c', 'b'], 'priority DB tab added immediately alongside saved tabs');
  assert.equal(db.selectedConnId, 'b', 'priority DB tab focused immediately');
  assert.equal(db.connStatus.get('a').phase, 'idle', 'saved tab a stays idle while b dials');
  assert.equal(db.connStatus.get('c').phase, 'idle', 'saved tab c stays idle while b dials');
  assert.deepEqual(schemaCalls(calls), ['int:b'], 'only b dialed so far — no stale dial for a, no bg warm yet');
  // Once b settles, background warming starts for a and c.
  schema.get('int:b')!.resolve([]);
  await flush();
  await flush();
  assert.deepEqual(schemaCalls(calls).slice(1).sort(), ['bg:a', 'bg:c'], 'other saved tabs warm after priority tab settles');
});

test('restoreWorkbench(priorityId): SSH / Kafka deep-link restores saved DB tabs idle without dialing saved DB tab A', async () => {
  const { db, calls } = setup(['a', 'c'], 'a');
  // 'ssh-1' is not in db.connections (it is an SSH profile or Kafka cluster).
  await db.restoreWorkbench('ssh-1');
  assert.deepEqual([...db.openConnIds], ['a', 'c'], 'saved DB tab chips appear immediately');
  assert.equal(db.selectedConnId, null, 'does not hijack selection to saved DB tab a');
  assert.equal(db.connStatus.get('a').phase, 'idle');
  assert.equal(schemaCalls(calls).length, 0, 'no DB dial ran synchronously before the SSH/Kafka deep-link starts');
  // After macrotask tick, bg warming begins for saved DB tabs.
  await flush();
  assert.deepEqual(schemaCalls(calls).sort(), ['bg:a', 'bg:c']);
});

test('hydrateOpenTabs lightly populates openConnIds with zero network calls and respects closes before restoreWorkbench', async () => {
  const { db, calls, schema } = setup(['a', 'b', 'c'], 'a');
  db.hydrateOpenTabs(db.connections);
  assert.deepEqual([...db.openConnIds], ['a', 'b', 'c']);
  assert.equal(db.selectedConnId, null);
  assert.equal(db.connStatus.get('a').phase, 'idle');
  assert.equal(schemaCalls(calls).length, 0, 'hydrateOpenTabs triggers zero network dials');
  // User closes tab 'c' from Connections home screen before visiting workbench.
  db.closeConnection('c');
  assert.deepEqual([...db.openConnIds], ['a', 'b']);
  await db.restoreWorkbench('b');
  await flush();
  assert.deepEqual([...db.openConnIds], ['a', 'b'], 'closed tab c stays closed on restore');
  assert.equal(db.selectedConnId, 'b');
  assert.deepEqual(schemaCalls(calls), ['int:b']);
  schema.get('int:b')!.resolve([]);
  await flush();
});

test('closeTabsToRight closes unpinned query tabs to the right while preserving pinned tabs and active focus', () => {
  const { db } = setup(['a'], 'a');
  db.tabs[0].statement = 'SELECT 0';
  db.newTab('SELECT 1');
  db.newTab('SELECT 2');
  db.newTab('SELECT 3');
  db.switchTab(3); // active is rightmost
  db.closeTabsToRight(1);
  assert.deepEqual([...db.tabs.map((t: { statement: string }) => t.statement)], ['SELECT 0', 'SELECT 1']);
  assert.equal(db.activeTab, 1, 'focus moves to target tab when active tab was closed');
  // If active tab is left of target, focus stays on active tab.
  db.newTab('SELECT 2');
  db.switchTab(0);
  db.closeTabsToRight(1);
  assert.deepEqual([...db.tabs.map((t: { statement: string }) => t.statement)], ['SELECT 0', 'SELECT 1']);
  assert.equal(db.activeTab, 0, 'focus stays on left active tab');
});

test('openConnection stamps lastOpened and does NOT fire a redundant /db/test probe on open', async () => {
  const { db, calls, schema, store } = setup(['a'], 'a', { onClick: true });
  const opening = db.openConnection('a');
  await flush();
  schema.get('int:a')!.resolve([{ id: 'db:shop', label: 'shop', kind: 'database' }]);
  await opening;
  await flush();
  assert.equal(db.connStatus.get('a')?.phase, 'ready');
  assert.deepEqual(
    calls.filter((c) => c.path.endsWith('/db/test')),
    [],
    'opening a DB must not automatically fire POST /db/test',
  );
  const openedRaw = store.get('otto.connections.opened');
  assert.ok(openedRaw, 'openConnection persists stampOpened timestamp');
  const opened = JSON.parse(openedRaw!) as Record<string, string>;
  assert.ok(typeof opened.a === 'string' && opened.a.length > 0, 'connection a stamped as opened');
});

test('keepAliveTick pings only ready tabs, skips idle/error tabs, and ignores overlapping ticks', async () => {
  const { db, calls, schema, tests } = setup(['a', 'b', 'c'], 'a', { onClick: true });
  const done = db.restoreWorkbench();
  await flush();
  schema.get('int:a')!.resolve([]);
  await done;
  // b is idle, c is in error, only a is ready.
  db.conn.setConnStatus('c', { phase: 'error', error: 'down' });
  assert.equal(db.connStatus.get('a')?.phase, 'ready');
  assert.equal(db.connStatus.get('b')?.phase, 'idle');
  assert.equal(db.connStatus.get('c')?.phase, 'error');

  // Recently active connection a is skipped while within KEEP_ALIVE_MS.
  await db.keepAliveTick();
  assert.deepEqual(
    calls.filter((c) => c.path.endsWith('/db/test')),
    [],
    'recently active connection a is skipped by keepAliveTick',
  );
  // Age lastActivityAt past KEEP_ALIVE_MS so keepAliveTick pings a.
  db.conn.lastActivityAt.set('a', Date.now() - 11 * 60_000);

  const tick1 = db.keepAliveTick();
  const tick2 = db.keepAliveTick(); // overlapping tick must be skipped
  await flush();
  assert.deepEqual(
    calls.filter((c) => c.path.endsWith('/db/test')).map((c) => `${c.lane}:${c.path}`),
    ['long:/connections/a/db/test'],
    'only ready connection a is pinged once on the long lane',
  );
  tests.get('a')!.resolve({ ok: true, latency_ms: 19, server_version: '8.0.36' });
  await Promise.all([tick1, tick2]);
  assert.equal(db.connStatus.get('a')?.latencyMs, 19);
  assert.equal(db.connStatus.get('a')?.serverVersion, '8.0.36');
});

async function openPair() {
  const h = setup(['a', 'b'], 'a');
  for (const id of ['a', 'b']) {
    const opening = h.db.openConnection(id);
    h.schema.get('int:' + id)!.resolve([{ id: 'db0', kind: 'keyspace' }]);
    await opening;
  }
  return h;
}

test('history interrupted by switching connections reloads even within the freshness window', async () => {
  const { db, calls } = await openPair();
  db.sideTab = 'history';
  db.conn.ensureHistoryLoaded('b');
  assert.equal(db.historyLoading, true);
  await db.openConnection('a');
  await flush();
  await db.openConnection('b');
  await flush();
  assert.equal(db.historyLoading, false);
  assert.equal(calls.filter(c => c.path.includes('/b/db/history')).length, 2);
});

test('a parked history window retains its own Load more limit', async () => {
  const { db } = await openPair();
  db.history = Array.from({ length: 100 }, () => ({ statement: 'SELECT 1' }));
  await db.openConnection('a');
  await db.loadMoreHistory();
  assert.equal(db.historyLimit, 200);
  await db.openConnection('b');
  assert.equal(db.canLoadMoreHistory, true);
  await db.openConnection('a');
  assert.equal(db.historyLimit, 200);
});

test('Redis keyspace filters return with their own connection and cached rows', async () => {
  const { db } = await openPair();
  await db.tree.applyNodeFilter(db.schemaRoot[0], 'beta:');
  await db.openConnection('a');
  assert.equal(db.tree.nodeFilter('db0'), '');
  await db.tree.applyNodeFilter(db.schemaRoot[0], 'alpha:');
  await db.openConnection('b');
  assert.equal(db.tree.nodeFilter('db0'), 'beta:');
});

test('a late schema error cannot replace the newer successful retry', async () => {
  const { db, schema } = await openPair();
  const first = db.tree.loadSchemaRoot('b');
  const old = schema.get('int:b')!;
  const second = db.tree.loadSchemaRoot('b');
  schema.get('int:b')!.resolve([{ id: 'fresh' }]);
  assert.equal(await second, true);
  old.reject(new Error('obsolete'));
  assert.equal(await first, false);
  assert.equal(db.connStatus.get('b').phase, 'ready');
  assert.equal(db.schemaRoot[0].id, 'fresh');
});

test('a late schema success cannot stop the newer spinner or repopulate stale rows', async () => {
  const { db, schema } = await openPair();
  const first = db.tree.loadSchemaRoot('b');
  const old = schema.get('int:b')!;
  const second = db.tree.loadSchemaRoot('b');
  old.resolve([{ id: 'old' }]);
  await first;
  assert.equal(db.schemaLoading, true);
  assert.equal(db.schemaRoot[0].id, 'db0');
  schema.get('int:b')!.resolve([{ id: 'fresh' }]);
  await second;
  assert.equal(db.schemaRoot[0].id, 'fresh');
});

test('DB assistant replacement approval is bound to the original tab even with identical text', async () => {
  const { db } = await openPair();
  db.setStatement('mine');
  db.openAssist('nl');
  db.assistProposedSql = 'SELECT 1';
  const pending = db.insertAssistSql();
  db.newTab('mine');
  assert.equal(await pending, false);
  assert.equal(db.tab.statement, 'mine');
});
