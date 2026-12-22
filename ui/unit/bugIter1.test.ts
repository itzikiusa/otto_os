import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import {
  decodeRefSegment,
  derefOpenApiSchema,
  hasExpandableSchemaChildren,
  openApiParams,
  openApiTypeLabel,
  pruneOpenOps,
  type OpenApiSpec,
} from '../src/modules/vault/openApiHelpers.ts';
import { captureSubMenuTarget } from '../src/modules/product/productPageHelpers.ts';

test('StorageSettings: stale preview from previous category cannot overwrite open category or delete wrong target', async () => {
  const first = deferred<any>();
  const second = deferred<any>();
  const posts: Array<{ path: string; body: any }> = [];
  const catA = { id: 'logs', label: 'Logs', retention_days: 0 };
  const catB = { id: 'runs', label: 'Runs', retention_days: 0 };
  const c = componentFunctions(
    new URL('../src/modules/settings/StorageSettings.svelte', import.meta.url),
    ['toggle', 'setDays', 'runPreview', 'apply'],
    {
      view: { open: 'logs', days: { logs: 30, runs: 7 }, scroll: 0 },
      daysFor: (v: any, id: string) => v.days[id] ?? 30,
      preview: null,
      previewFor: null,
      previewSeq: 0,
      busy: false,
      api: {
        post: (path: string, body: any) => {
          posts.push({ path, body });
          if (posts.length === 1) return first.promise;
          if (posts.length === 2) return second.promise;
          return Promise.resolve({ items: [], total_bytes: 0, older_than_days: body.older_than_days });
        },
      },
      confirmer: { ask: async () => true },
      cleanSummary: () => '10 items',
      formatBytes: () => '1 MB',
      toasts: { success() {} },
      toastError: () => {
        throw new Error('stale preview must not toast');
      },
      load: async () => {},
    },
  );

  // Start preview for Logs (30d), then switch open category to Runs before it resolves.
  const pA = c.runPreview(catA);
  c.toggle('runs');
  assert.equal(c.view.open, 'runs');
  first.resolve({ items: [{ kind: 'file', count: 5 }], total_bytes: 500, older_than_days: 30 });
  await pA;
  assert.equal(c.preview, null, 'stale preview for Logs must not appear under Runs');
  assert.equal(c.previewFor, null);

  // Start preview for Runs (7d), then change days to 90 before it resolves.
  const pB = c.runPreview(catB);
  c.setDays(catB, { currentTarget: { value: '90' } });
  second.resolve({ items: [{ kind: 'file', count: 2 }], total_bytes: 200, older_than_days: 7 });
  await pB;
  assert.equal(c.preview, null, 'stale preview for 7d must not land after switching to 90d');

  // Guard apply() against mismatched previewFor category.
  c.preview = { items: [], total_bytes: 100, older_than_days: 30 };
  c.previewFor = { id: 'logs', days: 30 };
  const beforePosts = posts.length;
  await c.apply(catB);
  assert.equal(posts.length, beforePosts, 'apply must refuse to delete catB using catA preview');
});

test('MonitorOverview: aborting superseded load never clears loading while newer request is in flight', async () => {
  const r1 = deferred<any[]>();
  const r2 = deferred<any[]>();
  let calls = 0;
  const c = componentFunctions(
    new URL('../src/modules/kubernetes/monitor/MonitorOverview.svelte', import.meta.url),
    ['load'],
    {
      AbortController,
      DOMException,
      window: '24h',
      rows: [],
      loading: false,
      error: '',
      abort: null,
      loadErrorText: String,
      k8sApi: {
        monitorOverview: (_w: string, signal: AbortSignal) => {
          calls++;
          const d = calls === 1 ? r1 : r2;
          signal.addEventListener('abort', () => d.reject(new DOMException('aborted', 'AbortError')));
          return d.promise;
        },
      },
    },
  );

  const p1 = c.load();
  c.window = '1h';
  const p2 = c.load();
  await p1;
  assert.equal(c.loading, true, 'aborted request 1 finally must not flip loading=false while request 2 is pending');
  r2.resolve([{ cluster: { id: 'c1' } }]);
  await p2;
  assert.equal(c.loading, false);
  assert.equal(c.rows.length, 1);
});

test('MonitorCluster: aborting superseded loadWorkloads never clears loading while newer request is in flight', async () => {
  const r1 = deferred<any>();
  const r2 = deferred<any>();
  let calls = 0;
  const c = componentFunctions(
    new URL('../src/modules/kubernetes/monitor/MonitorCluster.svelte', import.meta.url),
    ['loadWorkloads'],
    {
      AbortController,
      DOMException,
      cluster: { id: 'c1' },
      window: '1h',
      ns: '',
      rows: [],
      status: null,
      enabled: true,
      allNamespaces: [],
      loading: false,
      error: '',
      abort: null,
      trendsPending: false,
      expanded: null,
      restoreScroll: () => {},
      loadTrends: async () => {},
      loadErrorText: String,
      k8sApi: {
        monitorWorkloads: (_id: string, _w: string, _ns: string, signal: AbortSignal) => {
          calls++;
          const d = calls === 1 ? r1 : r2;
          signal.addEventListener('abort', () => d.reject(new DOMException('aborted', 'AbortError')));
          return d.promise;
        },
      },
    },
  );

  const p1 = c.loadWorkloads();
  c.ns = 'prod';
  const p2 = c.loadWorkloads();
  await p1;
  assert.equal(c.loading, true, 'aborted workloads request must not clear loading during newer fetch');
  r2.resolve({ workloads: [{ workload: 'api', namespace: 'prod' }], status: null, enabled: true, namespaces: ['prod'] });
  await p2;
  assert.equal(c.loading, false);
  assert.equal(c.rows.length, 1);
});

test('MonitorFleet: stale loadFilters response or error is dropped when superseded', async () => {
  const r1 = deferred<any>();
  const r2 = deferred<any>();
  let calls = 0;
  const c = componentFunctions(
    new URL('../src/modules/kubernetes/monitor/MonitorFleet.svelte', import.meta.url),
    ['loadFilters'],
    {
      AbortController,
      DOMException,
      sel: { window: '1h' },
      filters: null,
      filtersError: '',
      fAbort: null,
      loadErrorText: (e: Error) => e.message,
      k8sApi: {
        fleetFilters: () => (++calls === 1 ? r1.promise : r2.promise),
      },
    },
  );

  const p1 = c.loadFilters();
  const p2 = c.loadFilters();
  r2.resolve({ clusters: [{ id: 'fresh' }], namespaces: [], workloads: [], pods: [] });
  await p2;
  r1.reject(new Error('stale failure'));
  await p1;
  assert.equal(c.filtersError, '', 'stale loadFilters failure must not clobber fresh filters');
  assert.equal(c.filters.clusters[0].id, 'fresh');
});

test('RuntimeTaskOutput: switching task drops stale in-flight poll response and errors', async () => {
  const r1 = deferred<any>();
  const r2 = deferred<any>();
  let calls = 0;
  const c = componentFunctions(
    new URL('../src/modules/threads/runtime/RuntimeTaskOutput.svelte', import.meta.url),
    ['load'],
    {
      AbortController,
      sessionId: 's1',
      taskId: 't1',
      out: null,
      missing: false,
      error: null,
      el: null,
      loadSeq: 0,
      loadAbort: null,
      tick: async () => {},
      ApiError: class ApiError extends Error { status = 500; },
      loadErrorText: (e: Error) => e.message,
      api: {
        get: () => (++calls === 1 ? r1.promise : r2.promise),
      },
    },
  );

  const p1 = c.load();
  c.taskId = 't2';
  const p2 = c.load();
  r2.resolve({ text: 'task 2 output', truncated: false });
  await p2;
  assert.equal(c.out.text, 'task 2 output');

  r1.resolve({ text: 'STALE task 1 output', truncated: false });
  await p1;
  assert.equal(c.out.text, 'task 2 output', 'stale task 1 response must not overwrite task 2 output');
});

test('IdeSshTargetModal: switching SSH host drops slow browseRemoteDirectory from previous host', async () => {
  const slowHostA = deferred<any>();
  const hostA = { id: 'ssh-a', name: 'Host A' };
  const hostB = { id: 'ssh-b', name: 'Host B' };
  const c = componentFunctions(
    new URL('../src/modules/ide/IdeSshTargetModal.svelte', import.meta.url),
    ['pickSshHost', 'browseRemoteDirectory'],
    {
      AbortController,
      URLSearchParams,
      validationError: '',
      mode: 'ssh',
      selectedConnId: 'ssh-a',
      selectedConn: hostA,
      remotePath: '/home/a',
      remoteDirs: [],
      remoteParent: null,
      remoteOs: '',
      remoteArch: '',
      remoteBrowsed: false,
      remoteLoading: false,
      remoteError: null,
      browseSeq: 0,
      browseAbort: null,
      ide: { target: { kind: 'local', root: '/local' } },
      defaultRemoteRoot: (conn: any) => `/home/${conn.id}`,
      loadErrorText: (e: Error) => e.message,
      api: {
        long: { get: () => slowHostA.promise },
      },
    },
  );

  const browseA = c.browseRemoteDirectory('/srv/host-a');
  c.pickSshHost(hostB);
  c.selectedConn = hostB;
  assert.equal(c.remotePath, '/home/ssh-b');
  assert.equal(c.remoteLoading, false);

  slowHostA.resolve({ path: '/srv/host-a', parent: '/srv', target_os: 'linux', target_arch: 'amd64', entries: [{ kind: 'dir', name: 'secret-a' }] });
  await browseA;
  assert.equal(c.remotePath, '/home/ssh-b', 'Host A browse result must never overwrite Host B path');
  assert.equal(c.remoteDirs.length, 0);
});

test('ApprovalsTab: stale loadMore error after filter flip does not toast or clear newer loadingMore', async () => {
  const page1 = deferred<any>();
  const page2 = deferred<any>();
  let calls = 0;
  const toasts: unknown[] = [];
  const c = componentFunctions(
    new URL('../src/modules/mcp/ApprovalsTab.svelte', import.meta.url),
    ['loadMore', 'resetExtra'],
    {
      loadingMore: false,
      hasMore: true,
      useSharedPending: true,
      showAll: false,
      pageGen: 1,
      moreSeq: 0,
      pendingApprovals: [],
      extraPending: [],
      extraOffset: null,
      pendingNextOffset: 200,
      pendingNextCursor: null,
      extraCursor: null,
      extraHasMore: null,
      ownApprovals: [],
      ownNextOffset: 0,
      ownCursor: null,
      ownHasMore: false,
      toastError: (...args: unknown[]) => toasts.push(args),
      mcpCpExtraApi: {
        approvalsPaged: () => (++calls === 1 ? page1.promise : page2.promise),
      },
    },
  );

  const staleMore = c.loadMore();
  assert.equal(c.loadingMore, true);
  c.resetExtra();
  assert.equal(c.loadingMore, false);

  const freshMore = c.loadMore();
  assert.equal(c.loadingMore, true);

  page1.reject(new Error('abandoned page failed'));
  await staleMore;
  assert.equal(toasts.length, 0, 'stale loadMore error must not toast');
  assert.equal(c.loadingMore, true, 'stale loadMore finally must not clear newer loadingMore');

  page2.resolve({ rows: [{ id: 'a2' }], next_offset: 400, next_cursor: null, has_more: false });
  await freshMore;
  assert.equal(c.loadingMore, false);
  assert.equal(c.extraPending.length, 1);
});

test('AdminSessions: stale loadMore after refresh/archive toggle does not toast or clobber loadingMore', async () => {
  const moreReq = deferred<any>();
  const freshLoad = deferred<any>();
  const toasts: unknown[] = [];
  let getCalls = 0;
  const c = componentFunctions(
    new URL('../src/modules/settings/AdminSessions.svelte', import.meta.url),
    ['load', 'loadMore', 'setIncludeArchived'],
    {
      generation: 1,
      moreSeq: 0,
      PAGE: 200,
      MAX_PAGE: 1000,
      refreshing: false,
      missed: false,
      sessions: [{ id: 's1' }],
      nextCursor: 'cur-1',
      loading: false,
      loadingMore: false,
      loadError: '',
      selected: new Set(),
      includeArchived: false,
      overviewUrl: (cur?: string) => (cur ? `/admin/sessions?cursor=${cur}` : '/admin/sessions'),
      loadErrorText: (e: Error) => e.message,
      toastError: (...args: unknown[]) => toasts.push(args),
      api: {
        get: (url: string) => {
          getCalls++;
          return url.includes('cursor=') ? moreReq.promise : freshLoad.promise;
        },
      },
    },
  );

  const staleMore = c.loadMore();
  assert.equal(c.loadingMore, true);
  const reload = c.load();
  assert.equal(c.loadingMore, false);

  moreReq.reject(new Error('old cursor expired'));
  await staleMore;
  assert.equal(toasts.length, 0, 'stale loadMore must not toast after reload');

  freshLoad.resolve({ sessions: [{ id: 's2' }], next_cursor: 'cur-2' });
  await reload;
  assert.equal(getCalls, 2);
  assert.equal(c.sessions[0].id, 's2');
});

test('IdeNetworkBridgeCard: A->B->A cluster switch drops stale loadClusterNamespaces error', async () => {
  const firstA = deferred<any>();
  const secondA = deferred<any>();
  let calls = 0;
  const c = componentFunctions(
    new URL('../src/modules/ide/shell/IdeNetworkBridgeCard.svelte', import.meta.url),
    ['loadClusterNamespaces'],
    {
      AbortController,
      nsSeq: 0,
      nsAbort: null,
      nsLoadedForCluster: 'cluster-a',
      liveNamespaces: [],
      namespacesError: null,
      loadErrorText: (e: Error) => e.message,
      api: {
        get: () => (++calls === 1 ? firstA.promise : secondA.promise),
      },
    },
  );

  const p1 = c.loadClusterNamespaces('cluster-a');
  const p2 = c.loadClusterNamespaces('cluster-a');
  secondA.resolve({ namespaces: [{ name: 'payments' }] });
  await p2;
  assert.equal(c.liveNamespaces[0].name, 'payments');

  firstA.reject(new Error('stale timeout'));
  await p1;
  assert.equal(c.liveNamespaces[0].name, 'payments', 'stale A->B->A failure must not wipe fresh namespaces');
  assert.equal(c.namespacesError, null);
});

test('RecapImage: switching recap/image revokes old blob URL and drops stale in-flight blob', async () => {
  const r1 = deferred<Blob>();
  const r2 = deferred<Blob>();
  let calls = 0;
  let seq = 0;
  const revoked: string[] = [];
  const fakeUrl = {
    createObjectURL: () => `blob:recap-${++seq}`,
    revokeObjectURL: (u: string) => revoked.push(u),
  };
  const c = componentFunctions(
    new URL('../src/modules/rooms/RecapImage.svelte', import.meta.url),
    ['revokeUrl', 'load'],
    {
      AbortController,
      URL: fakeUrl,
      recapId: 'recap-1',
      imageId: 'img-1',
      url: 'blob:existing',
      busy: false,
      error: '',
      live: true,
      loadGen: 0,
      loadAbort: null,
      loadErrorText: String,
      recapBlob: () => (++calls === 1 ? r1.promise : r2.promise),
    },
  );

  const p1 = c.load();
  c.imageId = 'img-2';
  const p2 = c.load();
  r2.resolve(new Blob(['img2']));
  await p2;
  assert.equal(c.url, 'blob:recap-1');
  assert.ok(revoked.includes('blob:existing'), 'previous image URL must be revoked before replacement');

  r1.resolve(new Blob(['img1']));
  await p1;
  assert.equal(c.url, 'blob:recap-1', 'stale image must not overwrite newer image');
  assert.ok(revoked.includes('blob:recap-2'), 'stale blob URL must be revoked immediately');
});

test('FlowFindingsView: switching run drops stale getSecurityRequest and deduplicates in-flight fetches', async () => {
  const reqA = deferred<any>();
  let calls = 0;
  const c = componentFunctions(
    new URL('../src/modules/factory/flows/FlowFindingsView.svelte', import.meta.url),
    ['loadRequest'],
    {
      snap: { run: { id: 'run-a' } },
      requests: {},
      requestsGen: 1,
      requestsInFlight: new Set<string>(),
      loadErrorText: String,
      getSecurityRequest: () => {
        calls++;
        return reqA.promise;
      },
    },
  );

  // Deduplicate concurrent clicks for same request id
  const p1 = c.loadRequest('req-1');
  const p2 = c.loadRequest('req-1');
  assert.equal(calls, 1, 'duplicate in-flight getSecurityRequest must be deduplicated');

  // Switch to run-b before run-a resolves
  c.snap = { run: { id: 'run-b' } };
  c.requestsGen++;
  c.requests = {};

  reqA.resolve({ id: 'req-1', status: 200 });
  await Promise.all([p1, p2]);
  assert.deepEqual(c.requests, {}, 'stale run-a request must not bleed into run-b');
});

test('FiresNextRadar: A->B->A workspace switch drops stale loadWsAgents and isolates workspace error state', async () => {
  const loadA1 = deferred<void>();
  const loadA2 = deferred<void>();
  let calls = 0;
  const personalAgents = {
    agentsError: null as string | null,
    loadAgents: () => (++calls === 1 ? loadA1.promise : loadA2.promise),
  };
  const c = componentFunctions(
    new URL('../src/modules/scheduled-tasks/FiresNextRadar.svelte', import.meta.url),
    ['loadWsAgents'],
    {
      wsId: 'ws-a',
      agentState: 'uninitialized',
      agentStateWs: null,
      agentLoadError: null,
      agentLoadSeq: 0,
      personalAgents,
    },
  );

  const p1 = c.loadWsAgents('ws-a');
  const p2 = c.loadWsAgents('ws-a');
  personalAgents.agentsError = null;
  loadA2.resolve();
  await p2;
  assert.equal(c.agentState, 'ready');
  assert.equal(c.agentLoadError, null);

  // Simulate another workspace setting the global singleton error right as stale loadA1 resolves.
  personalAgents.agentsError = 'ws-b offline';
  loadA1.resolve();
  await p1;
  assert.equal(c.agentState, 'ready', 'stale loadA1 must not overwrite ready state');
  assert.equal(c.agentLoadError, null, 'global singleton error must not pollute local ws-a error state');
});

test('ProductPage: captureSubMenuTarget preserves keyboard and small-button anchor before setTimeout clears currentTarget', () => {
  const fakeEl = Object.assign(Object.create(null), {
    getBoundingClientRect: () => ({ height: 28 }),
  });
  // Patch global Element check for node environment
  const prevElement = (globalThis as Record<string, unknown>).Element;
  class FakeElement {
    getBoundingClientRect() {
      return { height: 28 };
    }
  }
  (globalThis as Record<string, unknown>).Element = FakeElement;
  try {
    const anchorEl = new FakeElement();
    const kbEvent = { type: 'keydown', key: 'ContextMenu', currentTarget: anchorEl } as unknown as KeyboardEvent;
    assert.equal(captureSubMenuTarget(kbEvent), anchorEl, 'keyboard event must capture anchor element');

    const kbNoAnchor = { type: 'keydown', key: 'ContextMenu', currentTarget: null } as unknown as KeyboardEvent;
    assert.equal(captureSubMenuTarget(kbNoAnchor), null, 'keyboard event without anchor must pass null (not MouseEvent 0,0)');

    const btnClick = { type: 'click', detail: 1, clientX: 120, clientY: 80, currentTarget: anchorEl } as unknown as MouseEvent;
    assert.equal(captureSubMenuTarget(btnClick), anchorEl, 'small button click must capture anchor element');

    const rightClick = { type: 'contextmenu', detail: 1, clientX: 250, clientY: 140, currentTarget: fakeEl } as unknown as MouseEvent;
    assert.equal(captureSubMenuTarget(rightClick), rightClick, 'right-click keeps MouseEvent cursor coordinates');
  } finally {
    if (prevElement === undefined) delete (globalThis as Record<string, unknown>).Element;
    else (globalThis as Record<string, unknown>).Element = prevElement;
  }
});

test('NoteView: openLightbox, closeLightbox, and revokeLightbox revoke diagram blob URLs on replace, close, note-switch, and unmount', () => {
  const revoked: string[] = [];
  const c = componentFunctions(
    new URL('../src/modules/vault/NoteView.svelte', import.meta.url),
    ['revokeLightbox', 'openLightbox', 'closeLightbox'],
    {
      URL: { revokeObjectURL: (u: string) => revoked.push(u) },
      lightbox: { src: 'blob:diag-1', alt: 'MERMAID diagram', path: null, revoke: true },
      lastZoomTrigger: null,
      requestAnimationFrame: () => 1,
    },
  );

  c.openLightbox({ src: 'blob:diag-2', alt: 'D2 diagram', path: null, revoke: true });
  assert.deepEqual(revoked, ['blob:diag-1']);
  assert.equal(c.lightbox.src, 'blob:diag-2');

  c.closeLightbox();
  assert.deepEqual(revoked, ['blob:diag-1', 'blob:diag-2']);
  assert.equal(c.lightbox, null);

  // Unmount / note-switch cleanup path via revokeLightbox()
  c.openLightbox({ src: 'blob:diag-3', alt: 'MERMAID diagram', path: null, revoke: true });
  c.revokeLightbox();
  assert.deepEqual(revoked, ['blob:diag-1', 'blob:diag-2', 'blob:diag-3']);
  assert.equal(c.lightbox, null);
});

test('OpenApiView helpers: ref-d array schemas expand, prototype keys are ignored, chained and RFC 6901 refs resolve safely', () => {
  const spec: OpenApiSpec = {
    openapi: '3.0.3',
    components: {
      schemas: {
        'org/Tag': { type: 'object', properties: { id: { type: 'string' } } },
        TagAlias: { $ref: '#/components/schemas/org~1Tag' },
        TagList: { type: 'array', items: { $ref: '#/components/schemas/TagAlias' } },
        CycleA: { $ref: '#/components/schemas/CycleB' },
        CycleB: { $ref: '#/components/schemas/CycleA' },
      },
      parameters: {
        Limit: { name: 'limit', in: 'query', schema: { type: 'integer' } },
      },
    },
  };

  assert.equal(decodeRefSegment('#/components/schemas/org~1Tag~0v1'), 'org/Tag~v1');

  // Chained $ref + RFC 6901 escape resolution
  const resolved = derefOpenApiSchema(spec, { $ref: '#/components/schemas/TagAlias' }, new Set());
  assert.equal(resolved.name, 'org/Tag');
  assert.ok(resolved.schema?.properties?.id);

  // Ref'd array schema expands (previously returned false when raw had only $ref and resolved had items)
  const refArray = { $ref: '#/components/schemas/TagList' };
  const resolvedArray = derefOpenApiSchema(spec, refArray, new Set());
  assert.equal(hasExpandableSchemaChildren(resolvedArray.schema, refArray), true);

  // Prototype keys like toString / constructor must NOT resolve to Object.prototype functions
  const protoLookup = derefOpenApiSchema(spec, { $ref: '#/components/schemas/toString' }, new Set());
  assert.equal(protoLookup.schema, null);
  assert.equal(protoLookup.name, 'toString');

  // Cycle protection terminates cleanly
  const cycle = derefOpenApiSchema(spec, { $ref: '#/components/schemas/CycleA' }, new Set());
  assert.equal(cycle.schema, null);

  // OpenAPI 3.1 union type arrays & param $ref resolution
  assert.equal(openApiTypeLabel({ type: ['string', 'null'] }), 'string | null');
  const merged = openApiParams(spec, { parameters: [{ $ref: '#/components/parameters/Limit' }] }, undefined);
  assert.equal(merged.length, 1);
  assert.equal(merged[0].name, 'limit');

  // pruneOpenOps keeps matching operations open during Split-mode edits and drops removed keys
  const groups = new Map([
    ['users', [{ method: 'get', path: '/users', summary: '', deprecated: false, op: {}, item: {} }]],
  ]);
  const openSet = new Set(['users\u0001get /users', 'legacy\u0001post /removed']);
  const pruned = pruneOpenOps(openSet, groups);
  assert.ok(pruned);
  assert.deepEqual([...pruned], ['users\u0001get /users']);
  assert.equal(pruneOpenOps(pruned, groups), null, 'unchanged open set returns null without churning state');
});

test('IdeCoverageState: overlapping retry for same runId drops stale earlier failure', async () => {
  const first = deferred<any>();
  const second = deferred<any>();
  let calls = 0;
  const { ideCoverage } = loadSource(
    new URL('../src/modules/ide/store/ideCoverage.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': {
        api: { get: () => (++calls === 1 ? first.promise : second.promise) },
      },
      '../../../lib/loadError': { loadErrorText: (e: Error) => e.message },
    },
  ) as {
    ideCoverage: {
      load: (id: string, resolve: (p: string) => string, force?: boolean) => Promise<void>;
      report: any;
      loadError: string | null;
      visible: boolean;
    };
  };

  const p1 = ideCoverage.load('run-1', (p) => p);
  const p2 = ideCoverage.load('run-1', (p) => p, true);
  second.resolve({ report: { files: [{ path: 'a.ts', lines: {} }] } });
  await p2;
  assert.ok(ideCoverage.report);
  assert.equal(ideCoverage.loadError, null);

  first.reject(new Error('stale 504'));
  await p1;
  assert.ok(ideCoverage.report, 'stale earlier failure for same runId must not wipe loaded report');
  assert.equal(ideCoverage.loadError, null);
});

test('ThreadMeta: migrate handles throwing localStorage cleanly without unhandled rejection', async () => {
  const throwingStorage = {
    getItem() {
      throw new Error('SecurityError');
    },
    setItem() {
      throw new Error('QuotaExceededError');
    },
  };
  const { threadMeta } = loadSource(
    new URL('../src/modules/threads/threadMeta.svelte.ts', import.meta.url),
    {
      '../../lib/api/client': { api: { patch: async () => ({}) } },
      '../../lib/stores/auth.svelte': { auth: { me: { id: 'u1' } } },
      '../../lib/stores/workspace.svelte': { ws: { getSession: () => null, otherWsSessions: [], archivedSessions: [], updateSessionMeta: async () => {}, sessionsLoading: false, listSettled: true, refreshOtherSessions: async () => {} } },
      '../../lib/live': { onLive: () => () => {} },
      '../../lib/toastError': { toastError: () => {} },
      './runtime/runtimeThreads.svelte': { runtimeThreads: { get: () => null, loadAll: async () => {}, removed: () => false } },
      './threadInbox': {
        threadPinned: () => false,
        threadHistory: () => false,
        threadUnread: () => false,
        migrationPatches: () => [],
      },
    },
    { localStorage: throwingStorage },
  ) as { threadMeta: { migrate: (p: string[], h: string[]) => Promise<{ pins: string[]; history: string[] } | null> } };

  const res = await threadMeta.migrate(['a'], ['b']);
  assert.equal(JSON.stringify(res), JSON.stringify({ pins: [], history: [] }));
});

test('AgentPersonality: switching agent mid-save drops stale saveState and noteDraft overwrite', async () => {
  const slowA = deferred<any>();
  const personalAgents = {
    autonomyById: { a: { personality: { preset: 'calm', note: '' } } } as Record<string, any>,
    loadAutonomy: async () => {},
  };
  const c = componentFunctions(
    new URL('../src/modules/personal-agents/AgentPersonality.svelte', import.meta.url),
    ['save'],
    {
      agentId: 'a',
      saveSeq: 0,
      saveState: '',
      noteDraft: 'draft for A',
      savedTimer: undefined,
      persona: { id: 'calm' },
      personalAgents,
      personalAgentsApi: { setPersonality: () => slowA.promise },
      toasts: { error() {} },
      loadErrorText: String,
    },
  );

  const pA = c.save({ note: 'draft for A' });
  // Switch to agent B while A's save is in flight
  c.agentId = 'b';
  c.saveSeq++;
  c.noteDraft = 'draft for B';
  c.saveState = '';

  slowA.resolve({ personality: { preset: 'calm', note: 'draft for A' } });
  await pA;
  assert.equal(c.saveState, '', 'stale save for agent A must not mark agent B as saved');
  assert.equal(c.noteDraft, 'draft for B', 'stale save for agent A must not clear agent B draft');
});

test('IdeNotebookView: stale refreshKernels response is ignored after path switch or dispose', async () => {
  const first = deferred<any>();
  const second = deferred<any>();
  let calls = 0;
  const c = componentFunctions(
    new URL('../src/modules/ide/editor/IdeNotebookView.svelte', import.meta.url),
    ['refreshKernels'],
    {
      ide: { hasTarget: true, target: { kind: 'local', root: '/repo' } },
      path: 'nb.ipynb',
      disposed: false,
      kernelReqSeq: 0,
      kernelsLoading: false,
      kernels: [],
      accelerators: [],
      activeSessionId: null,
      kernelStatus: null,
      selectedKernelId: '',
      doc: { metadata: {} },
      pickNotebookKernel: (ks: any[]) => ks[0]?.id ?? '',
      api: { post: () => (++calls === 1 ? first.promise : second.promise) },
    },
  );

  const p1 = c.refreshKernels('nb.ipynb');
  const p2 = c.refreshKernels('nb.ipynb');
  second.resolve({ kernels: [{ id: 'py312' }], accelerators: [], active_session_id: 's2', kernel_status: null });
  await p2;
  assert.equal(c.kernels[0].id, 'py312');

  first.resolve({ kernels: [{ id: 'stale-py' }], accelerators: [], active_session_id: 's1', kernel_status: null });
  await p1;
  assert.equal(c.kernels[0].id, 'py312', 'stale refreshKernels must not overwrite newer kernels');
});

test('ClaudeCheckControls: unmounted control suppresses stale error toast after sign-out', async () => {
  const pending = deferred<any>();
  const errors: unknown[][] = [];
  const c = componentFunctions(
    new URL('../src/modules/usage/ClaudeCheckControls.svelte', import.meta.url),
    ['run'],
    {
      row: { key: 'claude:main', label: 'Main' },
      busy: false,
      closed: false,
      onresp: () => {},
      api: { post: () => pending.promise },
      toasts: { error: (...args: unknown[]) => errors.push(args) },
      loadErrorText: (e: Error) => e.message,
    },
  );

  const p = c.run();
  c.closed = true;
  pending.reject(new Error('401 signed out'));
  await p;
  assert.equal(errors.length, 0, 'unmounted row after sign-out must not toast stale check errors');
});

test('RuntimeMcpServers: overlapping loadGoverned retry drops stale response', async () => {
  const firstSrv = deferred<any[]>();
  const secondSrv = deferred<any[]>();
  let calls = 0;
  const c = componentFunctions(
    new URL('../src/modules/threads/runtime/RuntimeMcpServers.svelte', import.meta.url),
    ['loadGoverned'],
    {
      governedSeq: 0,
      loadingGoverned: false,
      serversError: null,
      toolsError: null,
      lastServers: null,
      lastTools: null,
      governed: [],
      mcpServersSheet: { id: 'rt-1' },
      loadErrorText: (e: Error) => e.message,
      api: {
        get: (url: string) => {
          if (url.includes('/mcp/servers')) return ++calls === 1 ? firstSrv.promise : secondSrv.promise;
          return Promise.resolve({ tools: [{ server_name: 'srv-fresh' }] });
        },
      },
    },
  );

  const p1 = c.loadGoverned('rt-1', 'ws-1');
  const p2 = c.loadGoverned('rt-1', 'ws-1');
  secondSrv.resolve([{ name: 'srv-fresh', managed: true, enabled: true, health_status: 'ok' }]);
  await p2;
  assert.equal(c.governed[0].name, 'srv-fresh');

  firstSrv.reject(new Error('stale server error'));
  await p1;
  assert.equal(c.serversError, null, 'stale loadGoverned error must not clobber retry');
  assert.equal(c.governed[0].name, 'srv-fresh');
});

test('IdeAttachModal and RoomSettingsModal: overlapping load drops stale earlier response and error', async () => {
  const p1d = deferred<any>();
  const p2d = deferred<any>();
  let calls = 0;
  const attach = componentFunctions(
    new URL('../src/modules/ide/debug/IdeAttachModal.svelte', import.meta.url),
    ['load'],
    {
      AbortController,
      loadSeq: 0,
      loadAbort: null,
      loading: false,
      loadError: null,
      processes: [],
      loadErrorText: (e: Error) => e.message,
      api: { get: () => (++calls === 1 ? p1d.promise : p2d.promise) },
    },
  );
  const a1 = attach.load();
  const a2 = attach.load();
  p2d.resolve({ processes: [{ pid: 42, name: 'node', command: 'node app.js' }] });
  await a2;
  p1d.reject(new Error('stale'));
  await a1;
  assert.equal(attach.loadError, null);
  assert.equal(attach.processes[0].pid, 42);

  const r1d = deferred<any>();
  const r2d = deferred<any>();
  let rCalls = 0;
  const room = componentFunctions(
    new URL('../src/modules/rooms/RoomSettingsModal.svelte', import.meta.url),
    ['load'],
    {
      AbortController,
      loadSeq: 0,
      loadAbort: null,
      loading: false,
      error: '',
      loadError: '',
      origin: '',
      stun: '',
      turn: '',
      configured: false,
      relayOnly: false,
      loaded: false,
      saved: null,
      newer: null,
      loadErrorText: (e: Error) => e.message,
      api: { get: () => (++rCalls === 1 ? r1d.promise : r2d.promise) },
    },
  );
  const rm1 = room.load();
  const rm2 = room.load();
  r2d.resolve({ public_origin: 'https://fresh.example', stun_urls: [], turn_urls: [], turn_secret_configured: false, relay_only: false });
  await rm2;
  r1d.reject(new Error('stale'));
  await rm1;
  assert.equal(room.loadError, '');
  assert.equal(room.origin, 'https://fresh.example');
});

test('Vault noteDomHelpers: repeated diagram Zoom revokes prior blob URL before creating next', () => {
  const listeners = new Map<string, Array<(e: { stopPropagation: () => void }) => void>>();
  const makeEl = (tag: string) => {
    const el: Record<string, any> = {
      tag,
      className: '',
      innerHTML: '',
      textContent: '',
      title: '',
      classList: { add() {}, toggle() {} },
      attrs: {} as Record<string, string>,
      children: [] as unknown[],
      setAttribute(k: string, v: string) { this.attrs[k] = v; },
      getAttribute(k: string) { return this.attrs[k] ?? null; },
      append(...nodes: unknown[]) { this.children.push(...nodes); },
      addEventListener(type: string, fn: (e: { stopPropagation: () => void }) => void) {
        const key = `${el.textContent || tag}:${type}`;
        listeners.set(key, [...(listeners.get(key) ?? []), fn]);
      },
    };
    return el;
  };
  const created: string[] = [];
  const revoked: string[] = [];
  const zoomed: string[] = [];
  let seq = 0;
  const fakeUrl = {
    createObjectURL: () => {
      const u = `blob:svg-${++seq}`;
      created.push(u);
      return u;
    },
    revokeObjectURL: (u: string) => {
      revoked.push(u);
    },
  };
  const h = componentFunctions(
    new URL('../src/modules/vault/noteDomHelpers.ts', import.meta.url),
    ['attachDiagramToolbar'],
    {
      document: { createElement: makeEl },
      Blob,
      URL: fakeUrl,
      copyWithToast: async () => {},
    },
  );
  const host = makeEl('div');
  host.attrs['data-diagram'] = 'mermaid';
  h.attachDiagramToolbar(host, '<svg></svg>', 'graph TD; A-->B', (url: string) => zoomed.push(url));
  const zoomClick = listeners.get('Zoom:click')?.[0];
  assert.ok(zoomClick, 'Zoom button click listener registered');
  zoomClick({ stopPropagation() {} });
  zoomClick({ stopPropagation() {} });
  assert.deepEqual(created, ['blob:svg-1', 'blob:svg-2']);
  assert.deepEqual(revoked, ['blob:svg-1'], 'prior Zoom blob URL must be revoked before creating a second one');
  assert.deepEqual(zoomed, ['blob:svg-1', 'blob:svg-2']);
});

test('InsightsSettings: flashSaved becomes a no-op after component destroy so no timer leaks', () => {
  let scheduled = 0;
  const c = componentFunctions(
    new URL('../src/modules/settings/InsightsSettings.svelte', import.meta.url),
    ['flashSaved'],
    {
      destroyed: true,
      savedIn: null,
      savedTimer: null,
      announce: () => {},
      setTimeout: () => {
        scheduled++;
        return 1;
      },
      clearTimeout: () => {},
    },
  );
  c.flashSaved('agent');
  assert.equal(scheduled, 0, 'destroyed InsightsSettings must not schedule savedTimer');
  assert.equal(c.savedIn, null);
});

test('Debounced timers: DesignArena, SourceSearch, ResourceTable, Users, GoOpt, and ServicesPanel clear and null timer handles', () => {
  const fired: string[] = [];
  const cleared: number[] = [];
  let nextId = 0;
  const callbacks = new Map<number, () => void>();
  const timerEnv = {
    setTimeout: (fn: () => void) => {
      const id = ++nextId;
      callbacks.set(id, fn);
      return id;
    },
    clearTimeout: (id: number) => {
      if (id !== undefined && id !== null) cleared.push(id);
      callbacks.delete(id);
    },
  };

  // DesignArena: scheduleListReload clears handle when fired
  const arena = componentFunctions(
    new URL('../src/modules/product/design/DesignArena.svelte', import.meta.url),
    ['scheduleListReload'],
    { ...timerEnv, listReloadTimer: null, loadAll: () => { fired.push('arena'); } },
  );
  arena.scheduleListReload();
  const arenaId = arena.listReloadTimer;
  callbacks.get(arenaId)?.();
  assert.equal(arena.listReloadTimer, null);
  assert.deepEqual(fired, ['arena']);

  // SourceSearch: resetSearch clears pending debounceTimer
  const ss = componentFunctions(
    new URL('../src/modules/product/SourceSearch.svelte', import.meta.url),
    ['onQueryInput', 'resetSearch'],
    {
      ...timerEnv,
      debounceTimer: null,
      rawMode: false,
      query: 'abc',
      accountId: 'acc-1',
      searchSeq: 0,
      searchCtl: { abort() {} },
      searching: false,
      loadingMore: false,
      searchError: '',
      searched: false,
      retrySearch: null,
      mode: 'text',
      jiraResults: [],
      confluenceResults: [],
      jiraOffset: 0,
      jiraHasMore: false,
      selectedProjectKey: '',
      selectedSpaceKey: '',
      search: () => { fired.push('search'); },
    },
  );
  ss.onQueryInput();
  const ssId = ss.debounceTimer;
  assert.ok(ssId !== null);
  ss.resetSearch();
  assert.equal(ss.debounceTimer, null);
  assert.ok(cleared.includes(ssId));

  // ResourceTable, Users, IdeGoOptPanel, IdeGoProfileView, IdeServicesPanel clear timer handles on fire
  const rt = componentFunctions(
    new URL('../src/modules/kubernetes/ResourceTable.svelte', import.meta.url),
    ['onBodyScroll'],
    { ...timerEnv, scrollTimer: null, scrollKey: 'pods', onscrolled: () => { fired.push('rt'); } },
  );
  rt.onBodyScroll({ target: { classList: { contains: () => true }, scrollTop: 120 } });
  callbacks.get(rt.scrollTimer)?.();
  assert.equal(rt.scrollTimer, null);

  const users = componentFunctions(
    new URL('../src/modules/settings/Users.svelte', import.meta.url),
    ['flashSaved'],
    { ...timerEnv, savedIn: null, savedTimer: undefined, announce: () => {} },
  );
  users.flashSaved('roles');
  callbacks.get(users.savedTimer)?.();
  assert.equal(users.savedTimer, undefined);
  assert.equal(users.savedIn, null);

  const goOpt = componentFunctions(
    new URL('../src/modules/ide/goopt/IdeGoOptPanel.svelte', import.meta.url),
    ['onListScroll'],
    { ...timerEnv, scrollTimer: undefined, ideGoOpt: { patch: () => { fired.push('goopt'); } } },
  );
  goOpt.onListScroll({ target: { scrollTop: 50 } });
  callbacks.get(goOpt.scrollTimer)?.();
  assert.equal(goOpt.scrollTimer, undefined);

  const goProf = componentFunctions(
    new URL('../src/modules/ide/goopt/IdeGoProfileView.svelte', import.meta.url),
    ['onScroll'],
    { ...timerEnv, timer: undefined, ideGoOpt: { patch: () => { fired.push('goprof'); } } },
  );
  goProf.onScroll({ target: { scrollTop: 75 } });
  callbacks.get(goProf.timer)?.();
  assert.equal(goProf.timer, undefined);

  const svc = componentFunctions(
    new URL('../src/modules/ide/services/IdeServicesPanel.svelte', import.meta.url),
    ['onScroll'],
    { ...timerEnv, scrollTimer: undefined, listEl: { scrollTop: 33 }, view: { scrollTop: 0 } },
  );
  svc.onScroll();
  callbacks.get(svc.scrollTimer)?.();
  assert.equal(svc.scrollTimer, undefined);
  assert.equal(svc.view.scrollTop, 33);
});
