// Tier B (<2.0s) deterministic UI performance regression guards.
//
// Zero wall-clock timers, zero DOM/Playwright dependencies — every test asserts
// deterministic state, eviction, batch, lane, or network-call counters and runs
// in PR CI via `CRITICAL_UNIT_RE` (`node scripts/run-unit-tests.mjs --critical`).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  TermPark,
  RUNTIME_PARK_BUDGET_BYTES,
  RUNTIME_PARK_CAP,
  RUNTIME_PARK_CELL_BYTES,
  parkedTerminalBytes,
} from '../src/lib/components/termPark.ts';
import { FAST_BATCH_DELAY_MS, PaneMountQueue } from '../src/modules/agents/paneMountQueue.ts';
import { fetchFocusPrs } from '../src/modules/git/focusPrLoader.ts';
import { graphCache, type GraphSnapshot } from '../src/modules/git/graph-cache.ts';
import * as blobText from '../src/lib/database/blob-text.ts';
import * as plural from '../src/lib/plural.ts';
import * as wipTree from '../src/modules/git/wip/wipTree.ts';
import { loadSource } from './sourceHarness.ts';

function fakeTimers() {
  let nextId = 1;
  const scheduled: Array<{ id: number; ms: number; fn: () => void; cancelled: boolean }> = [];
  const setT = (fn: () => void, ms: number) => {
    const id = nextId++;
    scheduled.push({ id, ms, fn, cancelled: false });
    return id as unknown as ReturnType<typeof setTimeout>;
  };
  const clearT = (id: ReturnType<typeof setTimeout>) => {
    const num = id as unknown as number;
    const entry = scheduled.find((e) => e.id === num);
    if (entry) entry.cancelled = true;
  };
  const flushNext = (): boolean => {
    const entry = scheduled.find((e) => !e.cancelled);
    if (!entry) return false;
    entry.cancelled = true;
    entry.fn();
    return true;
  };
  return { scheduled, setT, clearT, flushNext };
}

test('TermPark parks and adopts 8 wide (200x560) terminals with 0 evictions', () => {
  assert.ok(RUNTIME_PARK_CAP >= 12, `expected RUNTIME_PARK_CAP >= 12, got ${RUNTIME_PARK_CAP}`);
  assert.ok(RUNTIME_PARK_CELL_BYTES <= 24, `expected cell bytes <= 24, got ${RUNTIME_PARK_CELL_BYTES}`);
  assert.ok(RUNTIME_PARK_BUDGET_BYTES >= 64 * 1024 * 1024, 'expected budget >= 64 MiB');

  interface FakeTerm {
    id: string;
    cols: number;
    lastFocus: number;
    buffer: { normal: { length: number }; alternate: { length: number } };
  }

  const evicted: string[] = [];
  const { setT, clearT } = fakeTimers();
  const park = new TermPark<FakeTerm>(
    (_v, k) => evicted.push(k),
    RUNTIME_PARK_CAP,
    5 * 60 * 1000,
    setT,
    clearT,
    (t) => parkedTerminalBytes(t),
    RUNTIME_PARK_BUDGET_BYTES,
    (t) => t.lastFocus,
    true,
  );

  const created: FakeTerm[] = [];
  for (let i = 0; i < 8; i++) {
    const term: FakeTerm = {
      id: `agent-${i + 1}`,
      cols: 200,
      lastFocus: i + 1,
      buffer: { normal: { length: 560 }, alternate: { length: 0 } },
    };
    created.push(term);
    park.put(term.id, term);
  }

  assert.equal(evicted.length, 0, '8 wide terminals must fit with 0 evictions');
  assert.equal(park.size, 8);
  assert.ok(park.bytes <= RUNTIME_PARK_BUDGET_BYTES);

  // Adopt all 8 back in O(1) without losing a single terminal.
  for (const term of created) {
    const adopted = park.take(term.id);
    assert.equal(adopted, term);
  }
  assert.equal(park.size, 0);
  assert.equal(evicted.length, 0);

  // Pushing past RUNTIME_PARK_CAP evicts lowest-priority (oldest lastFocus) entry.
  for (let i = 0; i < RUNTIME_PARK_CAP + 1; i++) {
    park.put(`overflow-${i}`, {
      id: `overflow-${i}`,
      cols: 200,
      lastFocus: i === 0 ? 10_000 : i,
      buffer: { normal: { length: 560 }, alternate: { length: 0 } },
    });
  }
  assert.equal(evicted.length, 1);
  assert.equal(evicted[0], 'overflow-1', 'highest-priority (focused) pane must not be evicted first');
  assert.equal(park.has('overflow-0'), true);
});

test('desktop Terminal resize avoids 2-stage 200+150ms deferral and PaneMountQueue batches parked panes in 1 tick', () => {
  const {
    DESKTOP_RESIZE_SETTLE_MS,
    PHONE_RESIZE_CONFIRM_MS,
    PHONE_RESIZE_SETTLE_MS,
    resizeSendStep,
    shouldDeferLocalResize,
  } = loadSource(
    new URL('../src/lib/components/termGridSync.ts', import.meta.url),
    {},
    {},
    { relative: true },
  );

  // Desktop agent panes must never defer local xterm resize (0 2-stage freeze timers).
  assert.equal(
    shouldDeferLocalResize({ preferDom: true, connected: true, phone: false }),
    false,
    'desktop preferDom agent pane must resize locally on rAF without 2-stage deferral',
  );
  assert.equal(
    shouldDeferLocalResize({ preferDom: false, connected: true, phone: false }),
    false,
  );
  assert.equal(
    shouldDeferLocalResize({ preferDom: true, connected: true, phone: true }),
    true,
    'phone software keyboard still uses 2-stage settle',
  );
  assert.ok(DESKTOP_RESIZE_SETTLE_MS <= 80, `desktop trailing PTY resize settle ${DESKTOP_RESIZE_SETTLE_MS}ms > 80ms`);
  assert.ok(PHONE_RESIZE_SETTLE_MS >= 150 && PHONE_RESIZE_CONFIRM_MS >= 100);

  // Adopting a parked pane whose measured grid matches lastCols x lastRows skips resize IPC.
  assert.equal(
    resizeSendStep({
      force: false,
      timerPending: false,
      grid: { cols: 140, rows: 42 },
      last: { cols: 140, rows: 42 },
      localReflowed: false,
    }),
    'skip',
  );

  // PaneMountQueue mounts the focused pane synchronously and all 7 remaining parked panes in <= 1 fast batch.
  const { scheduled, setT, clearT, flushNext } = fakeTimers();
  const snapshots: Array<ReadonlySet<string>> = [];
  const ids = Array.from({ length: 8 }, (_, i) => `pane-${i + 1}`);
  const q = new PaneMountQueue((admitted) => snapshots.push(admitted), {
    setT,
    clearT,
    isVisible: () => true,
    isFast: () => true,
  });

  q.sync(ids, 'pane-1');
  assert.equal(snapshots.length, 1);
  assert.deepEqual([...snapshots[0]], ['pane-1']);
  assert.equal(scheduled.length, 1, 'all 7 remaining parked panes share 1 fast batch timer');
  assert.ok(scheduled[0].ms <= FAST_BATCH_DELAY_MS && scheduled[0].ms <= 16);

  assert.equal(flushNext(), true);
  assert.equal(snapshots.length, 2, 'all 8 parked panes mounted in <= 1 batch after priority pane');
  assert.equal(snapshots[1].size, 8);
  assert.equal(scheduled.length, 1, 'no further cold stagger timers scheduled');
});

test('KeepAlivePool retains >= 12 hot modules (incl. home/product/design/containers/scheduled-tasks, excl. rooms/browser) and restores ui.railOverride on blur', () => {
  const { KeepAlivePool, KEEP_ALIVE_CAP, KEEP_ALIVE_PAGES } = loadSource(
    new URL('../src/shell/keepAlive.svelte.ts', import.meta.url),
    {}, {}, { relative: true },
  );
  assert.ok(KEEP_ALIVE_CAP >= 12, `expected KEEP_ALIVE_CAP >= 12, got ${KEEP_ALIVE_CAP}`);

  const pool = new KeepAlivePool();
  const hotPages = [
    'home', 'agents', 'connections', 'database', 'git', 'threads',
    'usage', 'ide', 'product', 'design', 'containers', 'scheduled-tasks',
  ];
  for (const key of hotPages) assert.equal(KEEP_ALIVE_PAGES.has(key), true, `${key} must be keep-alive eligible`);
  assert.equal(KEEP_ALIVE_PAGES.has('rooms'), false, 'rooms must stay out of keep-alive (WebRTC)');
  assert.equal(KEEP_ALIVE_PAGES.has('browser'), false, 'browser must stay out of keep-alive (native WKWebView)');

  const comps = new Map<string, object>();
  let remountCount = 0;
  const visit = (key: string) => {
    const alreadyMounted = pool.has(key);
    let comp = comps.get(key);
    if (!comp) {
      comp = { name: key };
      comps.set(key, comp);
    }
    const beforeLen = pool.slots.length;
    pool.touch(key, comp);
    if (alreadyMounted && pool.slots.length !== beforeLen) remountCount++;
  };

  for (const key of hotPages) visit(key);
  assert.equal(pool.slots.length, 12, 'all 12 hot pages stay mounted');

  const slotsAfterWarm = pool.slots;
  // Revisit every page in reverse and return to agents: zero evictions, zero remounts, stable DOM order.
  for (const key of [...hotPages].reverse()) {
    assert.equal(pool.has(key), true, `${key} was evicted prematurely`);
    visit(key);
  }
  assert.equal(remountCount, 0);
  assert.equal(pool.slots, slotsAfterWarm, 'warm revisit must keep exact slot array & DOM order');

  // Verify foldNavWhileMounted restores ui.railOverride === null when page becomes inactive (blur).
  const ui = { railOverride: null as null | { folded: boolean; set(v: boolean): void } };
  const viewport = { isDesktop: true };
  const hook: { rerun: (() => void) | null; cleanup: (() => void) | null } = { rerun: null, cleanup: null };
  const reactiveEffect = Object.assign(
    (fn: () => void | (() => void)) => {
      hook.rerun = () => {
        if (hook.cleanup) {
          const c = hook.cleanup;
          hook.cleanup = null;
          c();
        }
        const res = fn();
        if (typeof res === 'function') hook.cleanup = res;
      };
      hook.rerun();
    },
    {
      root: (fn: () => void) => {
        fn();
        return () => {
          if (hook.cleanup) {
            const c = hook.cleanup;
            hook.cleanup = null;
            c();
          }
        };
      },
    },
  );

  const { foldNavWhileMounted } = loadSource(
    new URL('../src/lib/foldNavWhileMounted.svelte.ts', import.meta.url),
    {
      './stores/ui.svelte': { ui },
      './stores/viewport.svelte': { viewport },
    },
    { $effect: reactiveEffect },
  );

  let active = true;
  let prefFolded = true;
  const dispose = foldNavWhileMounted(
    { get: () => prefFolded, set: (v: boolean) => { prefFolded = v; } },
    () => active,
  );
  assert.notEqual(ui.railOverride, null, 'active agents/threads page applies railOverride');
  assert.equal(ui.railOverride?.folded, true);

  // Page blurs (switches to Connections/Database while kept alive): railOverride must clear.
  active = false;
  hook.rerun?.();
  assert.equal(ui.railOverride, null, 'blurring kept-alive page must restore ui.railOverride to null');

  // Page reactivates: railOverride returns.
  active = true;
  hook.rerun?.();
  assert.notEqual(ui.railOverride, null);
  dispose();
  assert.equal(ui.railOverride, null);
});

test('isLongPath routes slow /db/*, /sftp/*, /repos/*, and /git/focus/prs paths to alt lane', () => {
  const { isLongPath } = loadSource(
    new URL('../src/lib/api/client.ts', import.meta.url),
    {
      '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
      './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
    },
    { location: { port: '7700', origin: 'http://127.0.0.1:7700' }, fetch: async () => new Response('{}') },
  );

  const mustBeLong = [
    '/connections/c1/db/capabilities',
    '/connections/c1/db/schema',
    '/connections/c1/db/schema/children',
    '/connections/c1/db/schema/counts',
    '/connections/c1/db/query',
    '/connections/c1/db/explain',
    '/connections/c1/db/completion',
    '/connections/c1/db/object',
    '/connections/c1/db/processes',
    '/connections/c1/db/export',
    '/connections/c1/db/import',
    '/connections/c1/db/multirun',
    '/connections/c1/sftp',
    '/connections/c1/sftp?path=/tmp',
    '/repos/r1/commits',
    '/repos/r1/log',
    '/repos/r1/refs',
    '/repos/r1/status',
    '/repos/r1/overview',
    '/repos/r1/stashes',
    '/repos/r1/push-target',
    '/repos/r1/pull-mode',
    '/repos/r1/push-outlook',
    '/repos/r1/worktrees',
    '/repos/r1/blame',
    '/repos/r1/prs?state=open',
    '/git/focus/prs',
    '/git/focus/prs?fresh=true',
    '/telemetry/navigation?days=30',
    '/mcp/approvals',
  ];
  for (const path of mustBeLong) {
    assert.equal(isLongPath(path), true, `expected isLongPath(${path}) === true`);
  }

  const mustStayInteractive = [
    '/sessions',
    '/sessions/s1',
    '/connections',
    '/workspaces',
    '/auth/me',
  ];
  for (const path of mustStayInteractive) {
    assert.equal(isLongPath(path), false, `expected interactive path ${path} to stay off LONG_PATHS`);
  }
});

test('Database Explorer: 8 open DB tabs cause 0 snapshot evictions, sideTab=schema fires 0 /db/history calls, and read-only SELECT fires 0 POST /db/object calls', async () => {
  const historyCalls: string[] = [];
  const capCalls: string[] = [];
  const schemaCalls: string[] = [];
  const client = {
    api: {
      get: async (url: string) => {
        if (url.includes('/capabilities')) {
          capCalls.push(url);
          return { sql: true, autocomplete: true };
        }
        return [];
      },
      post: async () => ({}),
    },
    isAbortError: () => false,
    ApiError: class extends Error {},
    dbCloseConnection: async () => {},
  };

  const dir = new URL('../src/lib/stores/database/', import.meta.url);
  const { DbConnectionsStore, ConnEpochs } = loadSource(
    new URL('connections.svelte.ts', dir),
    {
      'lib/api/client': client,
      'lib/toast.svelte': { toasts: { error() {}, success() {}, info() {}, warn() {} } },
      'lib/toastError': { toastError() {} },
      'lib/stores/workspace.svelte': { ws: { currentId: 'w1' } },
      'lib/stores/connectionList.svelte': {
        connectionList: {
          stampOpened() {},
          onRefreshed: () => () => {},
          rows: [],
          sections: [],
          check() { return null; },
          setCheck() {},
          mergeCheck() {},
        },
      },
      'lib/stores/dbPrefs.svelte': { dbPrefs: { autoLoadRowCounts: false }, saveFlag() {} },
      'lib/poll': { mapLimit: async () => {}, pollWhileVisible: () => ({ stop() {} }) },
      'lib/router.svelte': { router: { module: 'database' } },
      'lib/stores/database/model': {
        KEEP_ALIVE_MS: 60_000,
        WARM_CONCURRENCY: 2,
        blankTab: () => ({ id: 't1', title: 'Query 1', sql: '', result: null }),
        isDbKind: () => true,
      },
      'lib/stores/database/gridViewCache': {
        cancelInactiveGridCacheEvict() {},
        scheduleInactiveGridCacheEvict() {},
      },
    },
    {},
    { relative: true },
  );

  const db: Record<string, any> = {
    connections: Array.from({ length: 8 }, (_, i) => ({ id: `db-${i + 1}`, name: `DB ${i + 1}`, kind: 'mysql' })),
    otherConnections: [],
    selectedConnId: null as string | null,
    openConnIds: [] as string[],
    activePane: null,
    capabilities: null,
    testResult: null,
    activeDb: null,
    schemaRoot: [] as Array<{ id: string; label: string; kind: string }>,
    childrenCache: new Map<string, unknown[]>(),
    expanded: new Set<string>(),
    loadingNodes: new Set<string>(),
    schemaLoading: false,
    selectedObjectPath: null,
    objectDetail: null,
    objectError: null,
    objectSearching: false,
    objectSearchQuery: '',
    objectSearchHits: null,
    objectSearchTruncated: false,
    objectSearchScanned: 0,
    builderTablesCache: new Map<string, unknown[]>(),
    tabs: [{ id: 't1', title: 'Query 1', sql: '', result: null }],
    activeTab: 0,
    history: [],
    historyError: null,
    historyLimit: 50,
    mainTab: 'query',
    sideTab: 'schema',
    connView: 'query',
    connStatus: new Map(),
    connBase: (id: string) => `/connections/${id}/db`,
    loadHistory: async (id: string) => { historyCalls.push(id); },
    persist: {
      restoring: false,
      restoreTombstones: new Set<string>(),
      persistWorkbench() {},
      flushPersistTabs() {},
      restoreTabs: () => null,
      restoreView: () => null,
      viewKey: () => null,
    },
    tree: {
      objectSearchSeq: 0,
      objectSearchError: null,
      objectSearchErrorQuery: '',
      clearObjectSearch() {},
      loadSchemaRoot: async (id: string) => {
        schemaCalls.push(id);
        db.schemaRoot = [{ id: `db:${id}_main`, label: `${id}_main`, kind: 'database' }];
      },
    },
    runs: { reattachPendingTabs() {} },
    objects: { clear() {} },
  };
  db.epochs = new ConnEpochs(() => db.openConnIds);
  const conns = new DbConnectionsStore(db);

  // Open 8 DB tabs with sideTab === 'schema'.
  for (let i = 1; i <= 8; i++) {
    await conns.openConnection(`db-${i}`);
  }
  assert.equal(db.openConnIds.length, 8);
  assert.equal(historyCalls.length, 0, 'opening 8 DB tabs with sideTab=schema must fire 0 /db/history calls');
  const capsAfterOpen = capCalls.length;
  const schemasAfterOpen = schemaCalls.length;

  // Cycle back through all 8 open DB tabs: 0 snapshot evictions, 0 schema/cap refetches, 0 history calls.
  for (let i = 1; i <= 8; i++) {
    await conns.openConnection(`db-${i}`);
    assert.ok(db.schemaRoot.length > 0, `db-${i} snapshot schemaRoot was evicted`);
  }
  assert.equal(capCalls.length, capsAfterOpen, 'tab switching across 8 open DB tabs must not re-fetch capabilities');
  assert.equal(schemaCalls.length, schemasAfterOpen, 'tab switching across 8 open DB tabs must not re-fetch schemaRoot');
  assert.equal(historyCalls.length, 0, 'tab switching with sideTab=schema must fire 0 /db/history calls');

  // Read-only SELECT: EditFlow.resolveTarget(false) fires 0 POST /db/object calls until ensureTarget() is triggered.
  let fetchObjectCalls = 0;
  const { EditFlow } = loadSource(new URL('../src/modules/database/EditFlow.svelte.ts', import.meta.url), {
    '../../lib/database/blob-text': blobText,
    '../../lib/toast.svelte': { toasts: { info() {}, success() {}, error() {}, warn() {} } },
    './review-batch': {},
    './review-reconcile': {},
    './delete-guard': {},
    '../../lib/stores/database.svelte': {
      database: {
        capabilities: { sql: true },
        objects: { peekObject: () => null },
        fetchObject: async () => {
          fetchObjectCalls++;
          return {
            columns: [{ name: 'id', primary_key: true }, { name: 'name', primary_key: false }],
            foreign_keys: [],
          };
        },
      },
    },
    './results-format': {
      cellStr: (v: unknown) => String(v),
      looksLikeSql: () => false,
      isComplex: (v: unknown) => typeof v === 'object' && v !== null,
      SET_NULL: '\u0000otto:set-null',
      SET_EMPTY: '\u0000otto:set-empty',
    },
    './edit-types': {
      adapterFor: () => ({
        target: () => ({ target: { db: 'shop', table: 'orders', pkCols: [] } }),
      }),
    },
    './edit-sql': { scopeDatabase: (n: string | null) => n, editKey: () => ({ cols: ['id'], unique: false }) },
    './edit-mongo': {},
    '../../lib/jsonTree/expansion-plan': {},
    './edit-typed': {},
    './edit-check': loadSource(new URL('../src/modules/database/edit-check.ts', import.meta.url), {}, {}, { relative: true }),
    './insert-flow.svelte': { InsertFlow: class { target = null; form = null; } },
    '../../lib/toastError': { toastError() {} },
    '../../lib/plural': plural,
  });

  const flow = new EditFlow();
  Object.assign(flow, {
    editable: true,
    engine: 'mysql',
    connectionId: 'db-1',
    statement: 'SELECT * FROM shop.orders LIMIT 12',
    resultCount: 1,
    result: { columns: [{ name: 'id' }, { name: 'name' }] },
    liveRows: [[1, 'alice']],
  });

  await flow.resolveTarget(false);
  assert.equal(fetchObjectCalls, 0, 'read-only SELECT must fire 0 POST /db/object calls');
  assert.equal(flow.deferredTarget, true, 'target lookup is cleanly deferred until edit intent');

  // Explicit edit intent via ensureTarget() fetches object metadata once.
  await flow.ensureTarget();
  assert.equal(fetchObjectCalls, 1);
});

test('Git UI guards: graphCache retains >= 12 repos, FocusView batches via /git/focus/prs, wipLineCounts uses bg lane, branchPrs.forget keeps accountProviders', async () => {
  // 1. graphCache retains >= 12 repos without evicting repo-1.
  const makeSnap = (id: string): GraphSnapshot => ({
    refs: { head: null, branches: [], tags: [], remotes: [] } as unknown as GraphSnapshot['refs'],
    commits: [{ sha: `sha-${id}` } as unknown as GraphSnapshot['commits'][number]],
    stashes: [],
    stashesKnown: true,
    worktrees: [],
    submodules: [],
    hasMore: false,
    skipCursor: 1,
  });
  for (let i = 1; i <= 12; i++) {
    graphCache.set(`perf-guard-repo-${i}`, makeSnap(String(i)));
  }
  for (let i = 1; i <= 12; i++) {
    assert.notEqual(graphCache.peek(`perf-guard-repo-${i}`), undefined, `repo-${i} evicted before cap of 12`);
  }
  for (let i = 1; i <= 12; i++) graphCache.drop(`perf-guard-repo-${i}`);

  // 2. FocusView batches 168 Bitbucket repos into 1 GET /git/focus/prs call.
  const bgPaths: string[] = [];
  const candidates = Array.from({ length: 168 }, (_, i) => ({
    id: `bb-${i}`,
    name: `repo-${i}`,
    provider: 'bitbucket',
  })) as Parameters<typeof fetchFocusPrs>[0]['candidates'];
  const ctl = new AbortController();
  const focusRes = await fetchFocusPrs({
    candidates,
    force: false,
    signal: ctl.signal,
    isStale: () => false,
    bgGet: async <T>(path: string) => {
      bgPaths.push(path);
      return { rows: [], errors: 0, checked_repos: 168, stale: false } as unknown as T;
    },
    onIncremental: () => {},
  });
  assert.notEqual(focusRes, null);
  assert.deepEqual(bgPaths, ['/git/focus/prs'], '168 repos must resolve via 1 /git/focus/prs call');

  // 3. wipLineCounts dispatches exclusively via api.bg.get (never interactive api.get).
  const { setT, clearT, flushNext } = fakeTimers();
  let intGets = 0;
  const bgDiffGets: string[] = [];
  const { wipLineCounts } = loadSource(
    new URL('../src/modules/git/wip/wipLineCounts.svelte.ts', import.meta.url),
    {
      './wipTree': wipTree,
      '../../../lib/api/client': {
        api: {
          get: async () => { intGets++; return { files: [] }; },
          bg: {
            get: async (url: string) => {
              bgDiffGets.push(url);
              return { files: [{ path: 'a.ts', is_binary: false, added: 3, deleted: 1 }] };
            },
          },
        },
      },
    },
    {
      setTimeout: setT,
      clearTimeout: clearT,
      $effect: (fn: () => void) => { fn(); },
    },
  );
  wipLineCounts(() => ({
    repoId: 'r1',
    untracked: [],
    unstaged: 2001,
    staged: 1,
    unstagedKey: 'u1',
    stagedKey: 's1',
  }));
  while (flushNext()) {
    // flush debounced timers deterministically
  }
  assert.equal(intGets, 0, 'wipLineCounts must never consume interactive lane');
  assert.equal(bgDiffGets.length, 2, 'wipLineCounts should dispatch worktree + staged diffs on bg lane');
  assert.ok(bgDiffGets.every((u) => u.includes('summary=true')));

  // 4. branchPrs.forget(repo, branch) preserves cached accountProviders (no extra /git/accounts fetch).
  let accountsFetches = 0;
  let prListFetches = 0;
  const { branchPrs } = loadSource(
    new URL('../src/lib/stores/branchPrs.svelte.ts', import.meta.url),
    {
      '../api/client': {
        api: {
          get: async (path: string) => {
            if (path === '/git/accounts') accountsFetches++;
            return [{ id: 'acc1', provider: 'github', username: 'alice' }];
          },
        },
      },
      '../api/git': {
        gitApi: {
          prs: {
            list: async () => {
              prListFetches++;
              return { items: [] };
            },
          },
        },
      },
      '../gitNextStep': { forgeLabel: () => 'GitHub' },
    },
  );
  const repo = { id: 'r1', name: 'demo', provider: 'github', git_account_id: null };
  branchPrs.prFor(repo, 'main');
  await new Promise((r) => setImmediate(r));
  await new Promise((r) => setImmediate(r));
  assert.equal(accountsFetches, 1);
  assert.equal(prListFetches, 1);

  branchPrs.forget(repo, 'main');
  branchPrs.prFor(repo, 'main');
  await new Promise((r) => setImmediate(r));
  await new Promise((r) => setImmediate(r));
  assert.equal(accountsFetches, 1, 'branchPrs.forget(repo, branch) must preserve cached accountProviders');
  assert.equal(prListFetches, 2);
});

test('$state.raw stores keep 5,000-row payloads completely unproxied', () => {
  // Simulate Svelte 5's deep `$state` proxy vs unproxied `$state.raw`:
  // any field mistakenly declared with `$state([])` gets wrapped in a Proxy,
  // failing `Object.is(store.list[0], raw[0])`.
  const deepProxy = <T>(val: T): T => {
    if (val === null || typeof val !== 'object') return val;
    return new Proxy(val as object, {
      get(target, prop, recv) {
        const inner = Reflect.get(target, prop, recv);
        return typeof inner === 'object' && inner !== null ? deepProxy(inner) : inner;
      },
    }) as T;
  };
  const trackingState = Object.assign((v: unknown) => deepProxy(v), {
    raw: <T>(v: T): T => v,
    snapshot: <T>(v: T): T => v,
  });

  const { connectionList } = loadSource(
    new URL('../src/lib/stores/connectionList.svelte.ts', import.meta.url),
    {
      '../api/client': { api: { get: async () => [], post: async () => ({}) }, isAbortError: () => false },
      '../storage': { lsGet: () => null, lsSet() {} },
      '../live': { appLive: { on: () => () => {} } },
      '../rememberWork': { rememberWork() {} },
      './workspace.svelte': { ws: { currentId: 'w1' } },
      '../readIssue': { readIssueOf: () => null },
    },
    { $state: trackingState },
  );

  const rawRows = Array.from({ length: 5_000 }, (_, i) => ({ id: `c-${i}`, name: `Conn ${i}`, kind: 'mysql' }));
  connectionList.rows = rawRows;
  assert.equal(Object.is(connectionList.rows, rawRows), true, 'connectionList.rows must stay unproxied ($state.raw)');
  assert.equal(Object.is(connectionList.rows[0], rawRows[0]), true);
  assert.equal(Object.is(connectionList.rows[4_999], rawRows[4_999]), true);

  const { brokers } = loadSource(
    new URL('../src/lib/stores/brokers.svelte.ts', import.meta.url),
    {
      '../api/client': { api: { get: async () => [] }, isAbortError: () => false },
      './workspace.svelte': { ws: { currentId: 'w1' } },
      '../resourceSync': { syncResource() { return { stop() {}, resume() {} }; } },
    },
    { $state: trackingState },
  );
  const rawClusters = Array.from({ length: 5_000 }, (_, i) => ({ id: `k-${i}`, name: `Kafka ${i}` }));
  brokers.clusters = rawClusters;
  assert.equal(Object.is(brokers.clusters, rawClusters), true, 'brokers.clusters must stay unproxied ($state.raw)');
  assert.equal(Object.is(brokers.clusters[0], rawClusters[0]), true);
});

test('renderMarkdownGfm and renderMarkdown hit bounded LRU cache with 0 re-parses on warm renders', () => {
  let parseCalls = 0;
  let sanitizeCalls = 0;
  const mdMod = loadSource(
    new URL('../src/lib/md.ts', import.meta.url),
    {
      marked: {
        marked: {
          parse(src: string, opts?: { breaks?: boolean }) {
            parseCalls++;
            return opts?.breaks ? `<p>${src.replace(/\n/g, '<br>')}</p>` : `<p>${src}</p>`;
          },
        },
      },
      './sanitize': {
        sanitizeHtml(html: string) {
          sanitizeCalls++;
          return html;
        },
      },
      './html.ts': loadSource(new URL('../src/lib/html.ts', import.meta.url), {}),
      './mdCache.ts': loadSource(new URL('../src/lib/mdCache.ts', import.meta.url), {}),
    },
  );

  const comments = Array.from({ length: 50 }, (_, i) => `Comment #${i}\nsecond line with **bold**`);
  for (let pass = 0; pass < 10; pass++) {
    for (const c of comments) mdMod.renderMarkdownGfm(c, { breaks: true });
  }
  assert.equal(parseCalls, 50, '50 comments x 10 renders must call marked.parse only 50 times');
  assert.equal(sanitizeCalls, 50, '50 comments x 10 renders must call sanitizeHtml only 50 times');

  // Option key separation: breaks: false must render independently from breaks: true.
  const withBreaks = mdMod.renderMarkdownGfm(comments[0], { breaks: true });
  const noBreaks = mdMod.renderMarkdownGfm(comments[0], { breaks: false });
  assert.notEqual(withBreaks, noBreaks);
  assert.equal(parseCalls, 51);
  // Warm hit on breaks: false
  assert.equal(mdMod.renderMarkdownGfm(comments[0], { breaks: false }), noBreaks);
  assert.equal(parseCalls, 51);

  // Bounded LRU eviction: inserting 450 distinct strings caps size at 400.
  for (let i = 0; i < 450; i++) mdMod.renderMarkdownGfm(`unique-entry-${i}`);
  assert.ok(mdMod.markdownCacheStats().gfmSize <= 400, 'GFM LRU cache must stay capped at 400 entries');

  // renderMarkdown also memoizes warm hits cleanly.
  mdMod.clearMarkdownCaches();
  const beforeTiny = mdMod.markdownCacheStats().tinyRenders;
  for (let pass = 0; pass < 10; pass++) {
    for (const c of comments) mdMod.renderMarkdown(c);
  }
  assert.equal(mdMod.markdownCacheStats().tinyRenders - beforeTiny, 50);
});

test('31 Hz RuntimeViews reasoning & command_output.delta stream via zero-clone liveItems/liveOutput overlays', () => {
  let liveListener: ((ev: { event: unknown }) => void) | null = null;
  const projMod = loadSource(new URL('../src/modules/threads/runtime/projection.ts', import.meta.url), {}, {}, { relative: true });
  const tasksMod = loadSource(new URL('../src/modules/threads/runtime/agentTasks.ts', import.meta.url), {
    '../../../lib/plural': plural,
    '../../../lib/perfCount': { perfCount() {} },
    './projection': projMod,
    './timeline': { subagentChildren: () => new Map(), workLabel: () => 'work' },
    './nativeTaskRows': { buildNativeTaskRows: () => [] },
    './backgroundTasks': { backgroundTasks: () => [] },
  }, {}, { relative: true });
  const bufferMod = loadSource(new URL('../src/modules/threads/runtime/runtimeBuffer.ts', import.meta.url), {
    './projection': projMod,
  }, {}, { relative: true });
  const rvMod = loadSource(
    new URL('../src/modules/threads/runtime/runtimeView.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': { api: { get: async () => ({ kind: 'events', events: [] }) } },
      '../../../lib/api/lane': { inLane: async (_l: string, fn: () => Promise<unknown>) => fn(), tagSignal() {} },
      '../../../lib/perfCount': { perfCount() {} },
      '../../../lib/telemetry': { startMeasurement: () => null },
      '../../../lib/live': {
        onLive: (_t: string[], fn: (ev: { event: unknown }) => void) => { liveListener = fn; return () => {}; },
        appLive: { onResync: () => () => {}, onConnection: () => () => {}, connected: () => true },
      },
      '../../../lib/poll': { pollWhileVisible: () => ({ stop() {} }) },
      '../../../lib/loadError': { loadErrorText: String },
      '../../../lib/stores/loadedEdits.svelte': { loadedEdits: {} },
      '../../../lib/conversationPosition': { initialPosition: () => null },
      '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { hold: () => () => {} } },
      './runtimeThreads.svelte': {
        runtimeThreads: { removed: () => false, isActiveOrWaiting: () => true, onSequence: () => () => {}, markGone() {} },
      },
      './projection': projMod,
      './agentTasks': tasksMod,
      './runtimeBuffer': bufferMod,
    },
    { requestAnimationFrame: (fn: () => void) => fn() },
  );

  const rv = new rvMod.RuntimeViews();
  const close = rv.open('s-stream');
  const reasonItem = {
    id: 'r-1', turn_id: 't-1', ordinal: 1, type: 'reasoning', status: 'running',
    title: null, text: 'start', streaming: true, started_at: '2026-12-15T10:00:00Z', updated_at: '2026-12-15T10:00:00Z',
  };
  const cmdItem = {
    id: 'c-1', turn_id: 't-1', ordinal: 2, type: 'command_execution', input: 'cargo test', status: 'running',
    title: null, started_at: '2026-12-15T10:00:01Z', updated_at: '2026-12-15T10:00:01Z',
  };
  const initialProj = {
    ...projMod.emptyProjection(),
    lastSequence: 10,
    turns: [{ id: 't-1', ordinal: 1, status: 'running', started_at: '2026-12-15T10:00:00Z' }],
    items: [reasonItem, cmdItem],
    output: { 'c-1': 'line-0\n' },
  };
  rv.projections['s-stream'] = initialProj;
  const view = rv.views.get('s-stream');
  view.held = null;
  view.overlaySeq = 10;

  let seq = 11;
  // 50 streaming reasoning updates + 50 streaming command_output.delta chunks = 0 projection clones!
  for (let i = 1; i <= 50; i++) {
    view.lastLiveFlushAt = 0;
    liveListener!({
      event: {
        session_id: 's-stream', sequence: seq++, ts: '2026-12-15T10:00:02Z',
        type: 'turn_item.updated', turn_item: { ...reasonItem, text: `start step-${i}` },
      },
    });
    assert.equal(Object.is(rv.projections['s-stream'], initialProj), true, 'reasoning stream must not clone projection');
    view.lastLiveFlushAt = 0;
    liveListener!({
      event: {
        session_id: 's-stream', sequence: seq++, ts: '2026-12-15T10:00:02Z',
        type: 'command_output.delta', item_id: 'c-1', chunk: `line-${i}\n`,
      },
    });
    assert.equal(Object.is(rv.projections['s-stream'], initialProj), true, 'command_output.delta must not clone projection');
  }
  assert.equal(rv.liveItems.get('s-stream')?.['r-1']?.text, 'start step-50');
  assert.ok(rv.liveOutput.get('s-stream')?.['c-1']?.endsWith('line-50\n'));
  assert.equal(rv.liveSeq.get('s-stream'), 110);

  // Non-overlay terminal event flushes both overlays cleanly into projection.
  liveListener!({
    event: {
      session_id: 's-stream', sequence: seq++, ts: '2026-12-15T10:00:05Z',
      type: 'turn.terminal', turn_id: 't-1', status: 'completed',
    },
  });
  assert.equal(rv.liveItems.has('s-stream'), false);
  assert.equal(rv.liveOutput.has('s-stream'), false);
  assert.equal(rv.projections['s-stream'].lastSequence, 111);
  assert.equal(rv.projections['s-stream'].items[0].text, 'start step-50');
  assert.ok(rv.projections['s-stream'].output['c-1'].endsWith('line-50\n'));
  close();
});

test('database/query-settings pauses SQL auto-refresh while off database and stops poller when unused', () => {
  let nowMs = 1_000_000;
  const fakeDate = Object.assign(function (...a: unknown[]) { return new (Date as unknown as new (...x: unknown[]) => Date)(...a); }, {
    now: () => nowMs,
    parse: Date.parse,
    UTC: Date.UTC,
  });
  let runQueryCalls = 0;
  let pollerStops = 0;
  let pollCb: (() => void) | null = null;
  const router = { module: 'database' };
  const tab = {
    refreshEvery: null as number | null,
    running: false,
    error: null as string | null,
    ran_statement: 'SELECT 1',
    ran_node: null,
    result: null,
  };
  const database = {
    tab,
    tabs: [tab],
    livePendingEdits: 0,
    runQuery: async () => { runQueryCalls++; },
  };
  const qs = loadSource(
    new URL('../src/modules/database/query-settings.ts', import.meta.url),
    {
      '../../lib/confirm.svelte': { confirmer: {} },
      '../../lib/editor-history': { unpersistEditorState() {} },
      '../../lib/stores/database.svelte': { database, DEFAULT_ROW_LIMIT: 1000, ROW_LIMIT_ALL: 0, TAB_HISTORY_PREFIX: 'db:' },
      '../../lib/stores/database/runSafety.svelte': { runSafety: {} },
      '../../lib/toast.svelte': { toasts: { info() {} } },
      './destructive-gate': { confirmRun() {} },
      '../../lib/router.svelte': { router },
      '../../lib/poll': {
        pollWhileVisible(fn: () => void) {
          pollCb = fn;
          return { stop() { pollerStops++; pollCb = null; } };
        },
      },
    },
    { Date: fakeDate, document: { hidden: false } },
  );

  // Arm 5s auto-refresh while on database.
  qs.setRefresh(5);
  assert.notEqual(pollCb, null, 'setRefresh(5) must start refreshPoll');

  // Navigate to threads (database kept alive in background): 0 SQL queries even after 10s!
  router.module = 'threads';
  nowMs += 10_000;
  qs.refreshTick();
  assert.equal(runQueryCalls, 0, 'hidden database Keep-Alive slot must fire 0 auto-refresh SQL queries');

  // Return to database: next tick runs the due auto-refresh once.
  router.module = 'database';
  qs.refreshTick();
  assert.equal(runQueryCalls, 1, 'returning to database resumes due auto-refresh');

  // Turning off the last tab's refreshEvery stops and clears refreshPoll immediately.
  qs.setRefresh(0);
  assert.equal(pollerStops, 1, 'disabling auto-refresh on all tabs must stop refreshPoll');
  assert.equal(pollCb, null);
});

test('syncPollerWithPageActive pauses kept-alive pollers while hidden and resumes on return', () => {
  const pausedStates: boolean[] = [];
  const fakePoller = {
    stop() {},
    now() {},
    setPaused(p: boolean) { pausedStates.push(p); },
  };
  const hook: { rerun: (() => void) | null } = { rerun: null };
  const reactiveEffect = Object.assign(
    (fn: () => void) => {
      hook.rerun = fn;
      fn();
    },
    { root: (fn: () => void) => { fn(); return () => {}; } },
  );
  const { syncPollerWithPageActive } = loadSource(
    new URL('../src/lib/pageActive.svelte.ts', import.meta.url),
    { svelte: { getContext: () => undefined, setContext() {} } },
    { $effect: reactiveEffect },
  );

  let active = true;
  const dispose = syncPollerWithPageActive(fakePoller, () => active);
  assert.deepEqual(pausedStates, [false]);
  active = false;
  hook.rerun?.();
  assert.deepEqual(pausedStates, [false, true], 'hiding kept-alive page must pause poller');
  active = true;
  hook.rerun?.();
  assert.deepEqual(pausedStates, [false, true, false], 'returning to kept-alive page must resume poller');
  dispose();
});
