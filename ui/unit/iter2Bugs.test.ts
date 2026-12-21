import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { isHttpUrl } from '../src/lib/safeUrl.ts';
import { isSameOrigin, SIDE_NS } from '../src/lib/sidePane.ts';
import { base64ByteLength, formatHexDump } from '../src/modules/brokers/topicDetailHelpers.ts';
import { pollBlenderJob } from '../src/modules/product/design/blenderPoll.ts';
import * as livePaths from '../src/lib/gitLivePaths.ts';
import * as latest from '../src/lib/latest.ts';

test('B2-UI-04: isHttpUrl allows only http/https schemes', () => {
  assert.equal(isHttpUrl('https://example.com/issue/1'), true);
  assert.equal(isHttpUrl('http://localhost:8080/pr/42'), true);
  assert.equal(isHttpUrl('javascript:alert(1)'), false);
  assert.equal(isHttpUrl('JAVASCRIPT:alert(1)'), false);
  assert.equal(isHttpUrl('data:text/html,<script>alert(1)</script>'), false);
  assert.equal(isHttpUrl('vbscript:msgbox(1)'), false);
  assert.equal(isHttpUrl('/relative/path'), false);
  assert.equal(isHttpUrl(''), false);
  assert.equal(isHttpUrl(null), false);
  assert.equal(isHttpUrl(undefined), false);
});

test('B2-ADV-04: base64ByteLength and formatHexDump decode MIME-wrapped and URL-safe base64 >4 KiB', () => {
  const payload = new Uint8Array(4200);
  for (let i = 0; i < payload.length; i++) payload[i] = i & 0xff;
  // Standard base64 with 76-char MIME line breaks + URL-safe chars + stripped padding
  const rawB64 = Buffer.from(payload).toString('base64');
  const wrapped = rawB64.replace(/(.{76})/g, '$1\r\n');
  const urlSafeNoPad = rawB64.replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');

  assert.equal(base64ByteLength(wrapped), 4200);
  assert.equal(base64ByteLength(urlSafeNoPad), 4200);
  assert.equal(base64ByteLength('YQ'), 1);
  assert.equal(base64ByteLength('YWI'), 2);

  for (const text of [wrapped, urlSafeNoPad]) {
    const dump = formatHexDump({
      partition: 0,
      offset: 1,
      timestamp: null,
      key: null,
      headers: [],
      size_bytes: 4200,
      value: { format: 'base64', text, size_bytes: 4200, truncated: false },
    } as any);
    // First 16 bytes are 00 01 02 ... 0f (NOT ASCII of base64 text "AAEC...")
    assert.match(dump, /^000000  00 01 02 03 04 05 06 07  08 09 0a 0b 0c 0d 0e 0f/);
    // 4200 - 4096 = 104 truncated bytes
    assert.match(dump, /104 more bytes truncated/);
  }
});

test('B2-UI-02: isSameOrigin and embedGuest ignore cross-origin MessageEvents', () => {
  const origWindow = (globalThis as any).window;
  try {
    (globalThis as any).window = { location: { origin: 'http://127.0.0.1:7700' } };
    assert.equal(isSameOrigin('http://127.0.0.1:7700'), true);
    assert.equal(isSameOrigin('https://evil.example'), false);
    assert.equal(isSameOrigin('null'), false);

    (globalThis as any).window = { location: { origin: 'null' } };
    assert.equal(isSameOrigin('null'), true);
    assert.equal(isSameOrigin('https://evil.example'), false);

    // Exercise embedGuest message listener directly
    const listeners: Record<string, (e: any) => void> = {};
    const parentWin = { postMessage() {} };
    const calls: string[] = [];
    const fakeWindow = {
      location: { origin: 'http://127.0.0.1:7700', hash: '#/git' },
      parent: parentWin,
      addEventListener(ev: string, fn: (e: any) => void) { listeners[ev] = fn; },
      removeEventListener() {},
    };
    const mod = loadSource(
      new URL('../src/lib/embedGuest.ts', import.meta.url),
      {
        './desktop': { isEmbedded: true, isNativePane: false, nativePaneContext: null },
        './nativePane': { nativePane: {}, startNativePaneState: async () => {} },
        './router.svelte': { router: { setDelegate() {}, go(r: string) { calls.push(`go:${r}`); } } },
        './stores/embedChrome.svelte': { embedChrome: { padTraffic: false } },
      },
      { window: fakeWindow },
      { relative: true },
    );
    const stop = mod.startGuest({
      selectWorkspace: (id: string) => calls.push(`ws:${id}`),
      runCommand: (id: string) => calls.push(`cmd:${id}`),
      runMenu: (id: string) => calls.push(`menu:${id}`),
    });
    // Cross-origin message with matching source must be ignored
    listeners.message({ source: parentWin, origin: 'https://evil.example', data: { ns: SIDE_NS, type: 'run-command', id: 'evil', target: 'live' } });
    assert.deepEqual(calls, []);
    // Legacy messages have no pane identity and cannot run a command.
    listeners.message({ source: parentWin, origin: 'http://127.0.0.1:7700', data: { ns: SIDE_NS, type: 'run-command', id: 'unbound' } });
    assert.deepEqual(calls, []);
    // Same-origin message with matching source and a target is accepted
    listeners.message({ source: parentWin, origin: 'http://127.0.0.1:7700', data: { ns: SIDE_NS, type: 'run-command', id: 'ok', target: 'live' } });
    assert.deepEqual(calls, ['cmd:ok']);
    stop();
  } finally {
    (globalThis as any).window = origWindow;
  }
});

test('B2-UI-06: pollBlenderJob stops immediately on AbortSignal and respects maxPolls', async () => {
  const ac = new AbortController();
  let calls = 0;
  const seen: string[] = [];
  const p = pollBlenderJob(
    'job-1',
    async () => {
      calls += 1;
      return { id: 'job-1', status: 'running', outputs: [] } as any;
    },
    (j) => seen.push(j.status),
    ac.signal,
    { intervalMs: 50, maxPolls: 20 },
  );
  // Let first fetch settle, then abort during delay
  await new Promise((r) => setTimeout(r, 10));
  ac.abort();
  const res = await p;
  assert.equal(res, null);
  assert.equal(calls, 1);
  assert.deepEqual(seen, ['running']);

  // maxPolls cap
  let capCalls = 0;
  const capped = await pollBlenderJob(
    'job-2',
    async () => {
      capCalls += 1;
      return { id: 'job-2', status: 'queued', outputs: [] } as any;
    },
    () => {},
    new AbortController().signal,
    { intervalMs: 1, maxPolls: 2 },
  );
  assert.equal(capped?.status, 'queued');
  assert.equal(capCalls, 3); // initial + 2 polls
});

test('C2-BUG-04: IdeGoOptState.deleteProfile clears profileLoading when openProfile is in flight', async () => {
  const viewReq = deferred<any>();
  const { ideGoOpt } = loadSource(
    new URL('../src/modules/ide/goopt/ideGoOptState.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': {
        api: {
          post: async () => ({}),
          long: { post: () => viewReq.promise },
        },
      },
      '../../../lib/loadError': { loadErrorText: String },
    },
    { AbortController },
    { relative: true },
  );
  const target = { kind: 'local', root: '/tmp/app' };
  ideGoOpt.useProject('/tmp/app');
  ideGoOpt.profiles = [{ id: 'p1', kind: 'cpu' }];
  ideGoOpt.patch({ profileId: 'p1' });

  const openP = ideGoOpt.openProfile(target);
  assert.equal(ideGoOpt.profileLoading, true);

  await ideGoOpt.deleteProfile(target, 'p1');
  assert.equal(ideGoOpt.profileLoading, false, 'deleteProfile must clear profileLoading immediately');
  assert.equal(ideGoOpt.view.profileId, null);

  // Late response from cancelled openProfile must not resurrect profileView
  viewReq.resolve({ id: 'p1', samples: [] });
  await openP;
  assert.equal(ideGoOpt.profileView, null);
  assert.equal(ideGoOpt.profileLoading, false);
});

test('B2-UI-08: branchPrs.forget invalidates in-flight load and clears failedAt backoff', async () => {
  const slowPrePr = deferred<{ items: any[] }>();
  const fastPostPr = deferred<{ items: any[] }>();
  let call = 0;
  const { branchPrs } = loadSource(
    new URL('../src/lib/stores/branchPrs.svelte.ts', import.meta.url),
    {
      '../api/client': { api: { get: async () => [] } },
      '../api/git': {
        gitApi: {
          prs: {
            list: () => {
              call += 1;
              if (call === 1) return slowPrePr.promise;
              if (call === 2) return fastPostPr.promise;
              if (call === 3) return Promise.reject(new Error('transient'));
              return Promise.resolve({ items: [{ number: 99, source_branch: 'fix' }] });
            },
          },
        },
      },
      '../gitNextStep': { forgeLabel: () => 'GitHub' },
    },
    { queueMicrotask, setTimeout: () => 0 },
  );

  const repo = { id: 'r1', provider: 'github', git_account_id: 'acc1' } as any;
  assert.equal(branchPrs.prFor(repo, 'feat'), null);
  await Promise.resolve(); // flush queueMicrotask -> starts call 1

  // User creates PR while call 1 is still pending, then calls forget()
  branchPrs.forget(repo, 'feat');
  assert.equal(branchPrs.prFor(repo, 'feat'), null);
  await Promise.resolve(); // flush queueMicrotask -> starts call 2

  fastPostPr.resolve({ items: [{ number: 42, source_branch: 'feat' }] });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(branchPrs.prFor(repo, 'feat')?.number, 42);

  // Slow pre-PR lookup settles with empty list -> must NOT overwrite #42
  slowPrePr.resolve({ items: [] });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(branchPrs.prFor(repo, 'feat')?.number, 42);

  // Failed lookup backoff must be cleared by forget()
  assert.equal(branchPrs.prFor(repo, 'fix'), null);
  await new Promise((r) => setTimeout(r, 0)); // call 3 fails -> sets failedAt
  branchPrs.forget(repo, 'fix');
  assert.equal(branchPrs.prFor(repo, 'fix'), null);
  await new Promise((r) => setTimeout(r, 0)); // call 4 succeeds immediately
  assert.equal(branchPrs.prFor(repo, 'fix')?.number, 99);
});

test('B2-UI-09: git.loadAllRepos uses latestOnly guard and preserves loading while loadRepos is in flight', async () => {
  const all1 = deferred<any[]>();
  const all2 = deferred<any[]>();
  const wsReq = deferred<any[]>();
  let allCalls = 0;
  const client = {
    api: {
      get: (url: string) => {
        if (url === '/git/repos') return ++allCalls === 1 ? all1.promise : all2.promise;
        return wsReq.promise;
      },
      post: async () => ({}),
    },
  };
  const { git } = loadSource(
    new URL('../src/lib/stores/git.svelte.ts', import.meta.url),
    {
      '../api/client': client,
      'lib/api/client': client,
      '../loadError': { loadErrorText: String },
      '../gitLivePaths': livePaths,
      '../latest': latest,
    },
    { document: { hidden: false, hasFocus: () => true, addEventListener() {}, removeEventListener() {} }, setTimeout, clearTimeout },
    { relative: true },
  );

  const pWs = git.loadRepos('ws1', true, null, { fetchPrimaryStatus: false });
  const pAll1 = git.loadAllRepos(true);
  const pAll2 = git.loadAllRepos(true);
  assert.equal(git.loading, true);

  all2.resolve([{ id: 'r-new', workspace_id: 'ws1', path: '/tmp/new' }]);
  await pAll2;
  assert.deepEqual([...git.allRepos.map((r: any) => r.id)], ['r-new']);
  // loadRepos is STILL in flight so git.loading must remain true
  assert.equal(git.loading, true);

  // Stale all1 resolves later -> must not overwrite r-new
  all1.resolve([{ id: 'r-old', workspace_id: 'ws1', path: '/tmp/old' }]);
  await pAll1;
  assert.deepEqual([...git.allRepos.map((r: any) => r.id)], ['r-new']);
  assert.equal(git.loading, true);

  wsReq.resolve([{ id: 'r-ws', workspace_id: 'ws1', path: '/tmp/ws' }]);
  await pWs;
  assert.equal(git.loading, false);
});

test('B2-UI-10: personalAgents.loadDelegations ignores out-of-order and post-delete responses', async () => {
  const d1 = deferred<any[]>();
  const d2 = deferred<any[]>();
  const d3 = deferred<any[]>();
  let call = 0;
  const { personalAgents } = loadSource(
    new URL('../src/lib/stores/personalAgents.svelte.ts', import.meta.url),
    {
      '../api/personalAgents': {
        personalAgentsApi: {
          delegations: () => (++call === 1 ? d1.promise : call === 2 ? d2.promise : d3.promise),
          remove: async () => {},
        },
      },
      '../loadError': { loadErrorText: String },
      '../personalAgentBadges': { personalAgentOf: () => null },
      '../lazyModule': { announceModule() {} },
      '../latest': latest,
      '../poll': { mapLimit: async () => {} },
      './agentRunsWorking.svelte': { agentRunsWorking: { set() {} } },
    },
  );

  const p1 = personalAgents.loadDelegations('a1');
  const p2 = personalAgents.loadDelegations('a1');
  d2.resolve([{ id: 'new' }]);
  await p2;
  assert.deepEqual(personalAgents.delegationsByAgent.a1, [{ id: 'new' }]);

  d1.resolve([{ id: 'stale' }]);
  await p1;
  assert.deepEqual(personalAgents.delegationsByAgent.a1, [{ id: 'new' }]);

  const p3 = personalAgents.loadDelegations('a1');
  await personalAgents.remove('a1');
  d3.resolve([{ id: 'zombie' }]);
  await p3;
  assert.deepEqual(personalAgents.delegationsByAgent.a1, [{ id: 'new' }]);
});

test('B2-UI-19: workbenchOpenState and db connections survive SecurityError from localStorage', () => {
  const throwingStorage = {
    getItem() { throw new Error('SecurityError'); },
    setItem() { throw new Error('SecurityError'); },
    removeItem() { throw new Error('SecurityError'); },
  };
  const { WorkbenchOpenState } = loadSource(
    new URL('../src/lib/stores/workbenchOpenState.svelte.ts', import.meta.url),
    {
      'svelte/reactivity': { SvelteMap: Map },
      './auth.svelte': { auth: { isRoot: true, me: null } },
      './workspace.svelte': { ws: { currentId: 'ws1', statusMap: {} } },
    },
    { localStorage: throwingStorage },
  );
  const st = new WorkbenchOpenState();
  assert.doesNotThrow(() => st.hydratePersistedDbIds(['c1']));
  assert.equal(st.openConnIds.length, 0);

  // Verify closeConnection completes teardown even if localStorage.removeItem throws
  const { DbConnectionsStore } = loadSource(
    new URL('../src/lib/stores/database/connections.svelte.ts', import.meta.url),
    {
      '../../api/database': {
        dbCloseConnection: async () => {},
      },
      '../../loadError': { loadErrorText: String },
      '../auth.svelte': { auth: { isRoot: true } },
      '../workspace.svelte': { ws: { currentId: 'ws1' } },
      '../workbenchOpenState.svelte': { workbenchOpen: st },
    },
    { localStorage: throwingStorage, setInterval, clearInterval },
    { relative: true },
  );
  const db: any = {
    openConnIds: ['c1'],
    selectedConnId: 'c1',
    connStatus: new Map([['c1', { phase: 'connected' }]]),
    capabilities: { x: 1 },
    connView: { x: 1 },
    testResult: { ok: true },
    schemaRoot: [{ id: 'n1' }],
    childrenCache: new Map(),
    builderTablesCache: new Map(),
    expanded: new Set(),
    nodeFilters: new Map(),
    loadingNodes: new Set(),
    selectedNode: { id: 'n1' },
    activeInspectorTab: 'info',
    schemaError: null,
    tabs: [],
    runs: { abortRunForTab() {} },
    epochs: { bump() {} },
    tree: { clearObjectSearch() {} },
    objects: { invalidateCache() {} },
    persist: {
      restoring: false,
      restoreTombstones: new Set(),
      flushPersistTabs() {},
      viewKey: () => 'vk:c1',
      persistWorkbench() {},
    },
  };
  const conns = new DbConnectionsStore(db);
  assert.doesNotThrow(() => conns.closeConnection('c1'));
  assert.equal(db.selectedConnId, null);
  assert.equal(db.schemaRoot.length, 0);
});

test('B2-UI-11: IdeProblemsPanel.openQuickFixes handles rejection and ignores stale A after B', async () => {
  const reqA = deferred<any[]>();
  const reqB = deferred<any[]>();
  let call = 0;
  const shown: any[][] = [];
  const c = componentFunctions(
    new URL('../src/modules/ide/IdeProblemsPanel.svelte', import.meta.url),
    ['openQuickFixes'],
    {
      quickFixSeq: 0,
      fixingKey: null,
      ide: {
        fetchCodeActions: () => {
          call += 1;
          if (call === 1) return Promise.reject(new Error('lsp down'));
          if (call === 2) return reqA.promise;
          return reqB.promise;
        },
        applyCodeAction: async () => {},
      },
      quickFixActionsOnly: (xs: any[]) => xs,
      ideBasename: (p: string) => p.split('/').pop() ?? p,
      jumpToProblem() {},
      copyWithToast: async () => {},
      openExternal: async () => {},
      ideAgent: { attachDiagnostic() {} },
      ctxMenu: { showAt: (_a: any, items: any[]) => shown.push(items) },
    },
  );
  const anchor = { isConnected: true } as any;
  const diagA = { path: '/a.ts', line: 1, message: 'err A' } as any;
  const diagB = { path: '/b.ts', line: 2, message: 'err B' } as any;

  // Rejection falls back to standard menu (Jump to / Copy / Ask Agent)
  await c.openQuickFixes(anchor, diagA, 'kA');
  assert.equal(shown.length, 1);
  assert.ok(shown[0].some((i) => i.label === 'Jump to a.ts:1'));
  assert.equal(c.fixingKey, null);

  // Overlap A then B: B resolves first, A resolves second -> only B opens menu
  const pA = c.openQuickFixes(anchor, diagA, 'kA');
  const pB = c.openQuickFixes(anchor, diagB, 'kB');
  reqB.resolve([{ title: 'Fix B' }]);
  await pB;
  assert.equal(shown.length, 2);
  assert.equal(shown[1][0].label, 'Fix B');

  reqA.resolve([{ title: 'Fix A' }]);
  await pA;
  assert.equal(shown.length, 2, 'stale A must not overwrite B menu');
});

test('B2-UI-15: OttoServerHome.patch invalidates an in-flight load', async () => {
  const loadReq = deferred<any>();
  const c = componentFunctions(
    new URL('../src/modules/mcp/OttoServerHome.svelte', import.meta.url),
    ['load', 'patch'],
    {
      catalogRequest: 0,
      loading: false,
      saving: false,
      loadError: null,
      status: { enabled: false },
      lastSuccess: null,
      catalogRead: null,
      performance: { now: () => 0 },
      loadErrorText: String,
      toastError() {},
      mcpCpApi: {
        cpOttoServer: () => loadReq.promise,
        cpUpdateOttoServer: async (b: any) => ({ enabled: b.enabled, token: 'secret' }),
      },
    },
  );
  const pLoad = c.load();
  const ok = await c.patch({ enabled: true });
  assert.equal(ok, true);
  assert.equal(c.status.enabled, true);
  assert.equal(c.status.token, null);

  loadReq.resolve({ enabled: false });
  await pLoad;
  assert.equal(c.status.enabled, true, 'stale load must not overwrite patched status');
});

test('B2-UI-18: DocsAgentsView.viewSkill drops stale response when superseded or closed', async () => {
  const sA = deferred<{ body: string }>();
  const sB = deferred<{ body: string }>();
  const c = componentFunctions(
    new URL('../src/modules/vault/DocsAgentsView.svelte', import.meta.url),
    ['viewSkill'],
    {
      skillView: null,
      skillViewSeq: 0,
      contextApi: {
        getSkill: (name: string) => (name === 'a' ? sA.promise : sB.promise),
      },
      toastError() {},
    },
  );
  const pA = c.viewSkill('a');
  const pB = c.viewSkill('b');
  sB.resolve({ body: 'Body B' });
  await pB;
  assert.deepEqual({ ...c.skillView }, { name: 'b', body: 'Body B' });

  sA.resolve({ body: 'Body A' });
  await pA;
  assert.deepEqual({ ...c.skillView }, { name: 'b', body: 'Body B' });
});
