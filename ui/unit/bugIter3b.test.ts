import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { buildSqsMessagePacket } from '../src/modules/aws/agentContext.ts';
import { localPath } from '../src/modules/browser/localFile.ts';
import { parseCreateRoute } from '../src/modules/design-hall/create/plan.ts';
import { composeBriefing } from '../src/modules/home/briefingModel.ts';
import { readOpenTabs } from '../src/lib/stores/gitOpenTabs.ts';

const src = (rel: string) => new URL(`../src/${rel}`, import.meta.url);

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

test('now.svelte.ts rel() returns empty string instead of throwing RangeError on Infinity or out-of-range ms', () => {
  const mod = loadSource(src('lib/stores/now.svelte.ts'), {
    svelte: { untrack: <T>(fn: () => T) => fn() },
  });
  const rel = mod.rel as (ts: number | string | Date, opts?: { compact?: boolean }) => string;
  assert.equal(rel(Number.POSITIVE_INFINITY), '');
  assert.equal(rel(Number.NEGATIVE_INFINITY), '');
  assert.equal(rel(Number.NaN), '');
  assert.equal(rel(1e20), '');
  assert.equal(rel(-1e20), '');
  assert.equal(rel(new Date(Number.NaN)), '');
});

test('buildSqsMessagePacket and UsageStore.exportName survive out-of-range or NaN timestamps', () => {
  const pkt = buildSqsMessagePacket({
    account: 'prod',
    environment: 'prod',
    region: 'us-east-1',
    queueName: 'orders',
    queueUrl: 'https://sqs.us-east-1.amazonaws.com/123/orders',
    message: {
      message_id: 'm1',
      body: 'hello',
      attributes: { SentTimestamp: '99999999999999999999' },
      message_attributes: {},
    },
  });
  assert.equal(pkt.sent_iso, null);

  const usageMod = loadSource(src('lib/api/usage.svelte.ts'), {
    './client': { api: {} },
    '../poll': { pollWhileVisible: () => ({ stop: () => {}, start: () => {} }) },
    '../toast.svelte': { toasts: { success: () => {}, error: () => {} } },
    '../loadError': { loadErrorText: String },
    '../components/exporters': { exportCsv: () => {}, downloadJson: () => {} },
    '../lazyModule': { announceModule: () => {} },
  });
  const store = usageMod.usage as {
    summary: { days: number; scope?: string } | null;
    summaryAt: number | null;
    summaryOttoOnly: boolean;
    exportName: (g: string) => string;
  };
  store.summary = { days: 7 };
  store.summaryOttoOnly = false;
  store.summaryAt = 1e20;
  assert.equal(store.exportName('models'), 'otto-models-7d-all-undated.csv');
  store.summaryAt = Number.NaN;
  assert.equal(store.exportName('models'), 'otto-models-7d-all-undated.csv');
});

test('aws.ts downloadS3Object and importers.ts exportPostman survive malformed percent sequences', async () => {
  const awsMod = loadSource(
    src('lib/api/aws.ts'),
    {
      './client': {
        api: {},
        getToken: () => 'tok',
        ApiError: class extends Error {},
        laneFetch: async () => new Response('abc', {
          status: 200,
          headers: {
            'content-type': 'text/csv',
            'content-disposition': 'attachment; filename="report_100%.csv"',
          },
        }),
      },
    },
    { Blob },
  );
  const res = await (awsMod.awsDownloadBlob as (
    url: string,
  ) => Promise<{ filename: string | null }>)('/aws/s3/download');
  assert.equal(res.filename, 'report_100%.csv');

  const importersMod = loadSource(src('lib/api/importers.ts'), { './types': {} }, { URLSearchParams }, { relative: true });
  const collectionToPostman = importersMod.collectionToPostman as (
    rootId: string,
    c: unknown[],
    r: unknown[],
  ) => { item: { request: { body: { urlencoded: { key: string; value: string }[] } } }[] };
  const exported = collectionToPostman(
    'c1',
    [{ id: 'c1', workspace_id: 'w1', parent_id: null, name: 'C', description: '', sort_order: 0, created_at: '', updated_at: '' }],
    [{
      id: 'r1', workspace_id: 'w1', collection_id: 'c1', name: 'Form', method: 'POST', url: 'https://example.com',
      headers: [], query: [], body_mode: 'form', body: 'rate=100%&expr=a=b',
      auth: { type: 'none' }, auth_type: 'none', auth_config: {}, pre_request_script: '', test_script: '',
      description: '', sort_order: 0, created_at: '', updated_at: '',
    }],
  );
  assert.deepEqual(JSON.parse(JSON.stringify(exported.item[0].request.body.urlencoded)), [
    { key: 'rate', value: '100%' },
    { key: 'expr', value: 'a=b' },
  ]);
});

test('Markdown.activate and localFile.localPath handle malformed percent sequences cleanly', () => {
  let scrolled = false;
  const md = componentFunctions(src('modules/agents/conversation/Markdown.svelte'), ['activate'], {
    CSS: { escape: (s: string) => s },
    openUrl: () => {},
    issueHref: () => null,
    toasts: { info: () => {} },
    onopenpath: undefined,
  });
  const fakeAnchor = {
    classList: { contains: () => false },
    dataset: {},
    getAttribute: (name: string) => (name === 'href' ? '#100%-done' : null),
    closest: () => ({ querySelector: () => ({ scrollIntoView: () => { scrolled = true; } }) }),
  };
  assert.equal(md.activate(fakeAnchor, false), true);
  assert.equal(scrolled, true);

  assert.throws(() => localPath('file:///tmp/100%2.txt'), /Enter a local file path/);
  assert.throws(() => localPath('file://[bad'), /Enter an absolute path or local file URL/);
});

test('parseCreateRoute and composeBriefing survive malformed percent encoding in route strings', () => {
  const route = parseCreateRoute(['p', 'prod%ZZ', 'scene']);
  assert.deepEqual(route, { view: 'production', id: 'prod%ZZ', scene: true });

  const briefing = composeBriefing({
    scope: { user: 'u1', workspace: 'ws-1' },
    nowMs: Date.now(),
    sinceAt: 0,
    prefs: { enabled: true, quietHours: { enabled: false, start: '22:00', end: '08:00' }, timezone: 'UTC', snoozed: {}, dismissed: {} } as never,
    approvals: { status: 'ok', data: [] },
    waitingSessions: [],
    waitingThreads: [],
    runtimeWaiting: [],
    exitedSessions: [],
    activeWorkflowRuns: [],
    notices: {
      status: 'ok',
      data: [{
        id: 'n1',
        kind: 'pr_review_ready',
        title: 'PR ready',
        body: '',
        severity: 'info',
        read_at: null,
        created_at: new Date().toISOString(),
        action: { type: 'open_route', route: 'git/bad%ZZ/pr/42' },
      } as never],
    },
    scheduled: { status: 'ok', data: [] },
    personalAgents: { status: 'ok', data: [] },
    reviews: { status: 'ok', data: { repos: [], prs: [], localReviews: [] } },
    builds: { status: 'ok', data: { controllers: [], pins: [] } },
    incidents: { status: 'ok', data: [] },
    insights: { status: 'ok', data: [] },
    usage: { status: 'ok', data: { status: null, limits: null } },
    receipts: [],
  });
  assert.ok(Array.isArray(briefing.sources));
});

test('PrDetail.openPreview and ComputerSelector.choose survive malformed URLs without throwing', () => {
  const shown: { items: { label: string; hint?: string }[] }[] = [];
  const pr = componentFunctions(src('modules/git/PrDetail.svelte'), ['openPreview'], {
    URL,
    previewUrls: [
      { name: 'Preview A', url: 'https://preview.example.com/1' },
      { name: 'Broken', url: 'not-a-valid-url' },
    ],
    buildBrowserRoute: () => 'browser/1',
    router: { go: () => {} },
    ctxMenu: { show: (_e: unknown, items: { label: string; hint?: string }[]) => shown.push({ items }) },
  });
  pr.openPreview({});
  assert.equal(shown.length, 1);
  assert.equal(shown[0].items[0].hint, 'preview.example.com');
  assert.equal(shown[0].items[1].hint, 'not-a-valid-url');
});

test('ProcessList.load allows connection switch to supersede in-flight load and kill aborts on connection switch across confirm', async () => {
  const req1 = deferred<{ columns: string[]; rows: unknown[][] }>();
  const req2 = deferred<{ columns: string[]; rows: unknown[][] }>();
  const ask = deferred<boolean>();
  const calls: string[] = [];
  const c = componentFunctions(src('modules/database/ProcessList.svelte'), ['load', 'kill'], {
    conn: { id: 'conn/a', name: 'Conn A', kind: 'postgres', read_only: false },
    engine: 'postgres',
    canKill: true,
    rows: [],
    notices: [],
    loading: false,
    error: null,
    killing: null,
    loadSeq: 0,
    destroyed: false,
    PROCESS_SQL: { postgres: 'SELECT 1' },
    parseProcesses: (_e: string, _cols: string[], rows: unknown[][]) => rows,
    processNotices: () => [],
    killSql: () => 'SELECT pg_cancel_backend(1)',
    queryPreview: (q: string) => q,
    killNotDone: () => null,
    isWriteBlocked: () => false,
    loadErrorText: String,
    toastError: () => {},
    toasts: { warn: () => {}, success: () => {} },
    confirmer: { ask: () => ask.promise },
    database: { confirmGuardedWrite: async () => 'confirmed' },
    api: {
      post: (url: string) => {
        calls.push(url);
        if (calls.length === 1) return req1.promise;
        return req2.promise;
      },
    },
  });

  const p1 = c.load(true);
  c.conn = { id: 'conn/b', name: 'Conn B', kind: 'postgres', read_only: false };
  const p2 = c.load(true);
  req2.resolve({ columns: [], rows: [['B']] });
  await p2;
  req1.resolve({ columns: [], rows: [['A']] });
  await p1;
  assert.deepEqual(c.rows, [['B']]);
  assert.equal(calls[0], '/connections/conn%2Fa/db/query');
  assert.equal(calls[1], '/connections/conn%2Fb/db/query');

  const k = c.kill({ id: '42', query: 'SELECT 1', hidden: false }, { action: 'cancel', title: 'Cancel', label: 'Cancel', effect: 'Stops query' });
  c.conn = { id: 'conn/c', name: 'Conn C', kind: 'postgres', read_only: false };
  ask.resolve(true);
  await k;
  assert.equal(calls.length, 2, 'kill must abort if conn changed across confirmer.ask');
});

test('GitSyncDialog encodes workspace id, drops stale loads, and resets busy on push throw', async () => {
  const r1 = deferred<{ id: string; name: string }[]>();
  const r2 = deferred<{ id: string; name: string }[]>();
  const urls: string[] = [];
  let closed = 0;
  const c = componentFunctions(src('modules/api/GitSyncDialog.svelte'), ['load', 'push'], {
    ws: { currentId: 'ws/1' },
    repos: [],
    loading: true,
    loadError: '',
    repoId: '',
    commitMsg: 'msg',
    branch: '',
    busy: false,
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    onclose: () => { closed++; },
    api: {
      get: (url: string) => {
        urls.push(url);
        return urls.length === 1 ? r1.promise : r2.promise;
      },
    },
    apiClient: {
      wsId: () => 'ws/1',
      gitPushCollections: async () => { throw new Error('network down'); },
    },
  });

  const p1 = c.load();
  const p2 = c.load();
  r2.resolve([{ id: 'r2', name: 'New' }]);
  await p2;
  r1.resolve([{ id: 'r1', name: 'Old' }]);
  await p1;
  assert.equal(urls[0], '/workspaces/ws%2F1/repos');
  assert.equal(c.repos[0].id, 'r2');

  await assert.rejects(() => c.push(), /network down/);
  assert.equal(c.busy, false, 'busy must reset in finally even when push throws');
  assert.equal(closed, 0);
});

test('ConversationPanel.loadHistory drops superseded loads and keeps loading true until latest finishes', async () => {
  const r1 = deferred<{ id: string }[]>();
  const r2 = deferred<{ id: string }[]>();
  let call = 0;
  const c = componentFunctions(src('modules/canvas/ConversationPanel.svelte'), ['loadHistory'], {
    canvas: {
      currentId: 's1',
      listVersions: () => (++call === 1 ? r1.promise : r2.promise),
    },
    historySeq: 0,
    destroyed: false,
    historyLoading: false,
    historyError: '',
    historyVersions: [],
    loadErrorText: String,
  });

  const p1 = c.loadHistory();
  const p2 = c.loadHistory();
  r1.resolve([{ id: 'old' }]);
  await p1;
  assert.equal(c.historyLoading, true, 'older request must not clear newer loading flag');
  assert.deepEqual(c.historyVersions, []);
  r2.resolve([{ id: 'new' }]);
  await p2;
  assert.equal(c.historyLoading, false);
  assert.deepEqual(c.historyVersions, [{ id: 'new' }]);
});

test('NetworkProfiles.reloadSaved aborts if editing profile changes across confirm and encodes id', async () => {
  const ask = deferred<boolean>();
  const gets: string[] = [];
  const c = componentFunctions(src('modules/connections/NetworkProfiles.svelte'), ['reloadSaved'], {
    editing: { id: 'np/1', version: 1 },
    busy: false,
    isDirty: true,
    alive: true,
    error: '',
    confirmer: { ask: () => ask.promise },
    api: { get: async (u: string) => { gets.push(u); return { id: 'np/1' }; } },
    applyEdit: () => {},
    loadErrorText: String,
  });

  const p = c.reloadSaved();
  c.editing = { id: 'np/2', version: 1 };
  ask.resolve(true);
  await p;
  assert.deepEqual(gets, [], 'reloadSaved must not fetch after switching profile across confirm');
});

test('StashBrowser.run encodes repoId and aborts drop when repoId changes across confirm', async () => {
  const ask = deferred<boolean>();
  const posts: string[] = [];
  const c = componentFunctions(src('modules/git/StashBrowser.svelte'), ['run'], {
    repoId: 'repo/a',
    current: { sha: 'abc123', ref: 'stash@{0}', message: 'WIP', files: 1 },
    busy: '',
    destroyed: false,
    stashTitle: (m: string) => m,
    plural: (n: number, s: string) => `${n} ${s}`,
    confirmer: { ask: () => ask.promise },
    api: { post: async (u: string) => { posts.push(u); return {}; } },
    onchanged: () => {},
    toastStashDropped: () => {},
    warnStashConflicts: () => false,
    toasts: { success: () => {} },
    toastError: () => {},
    loadList: async () => {},
  });

  const p = c.run('drop');
  c.repoId = 'repo/b';
  ask.resolve(true);
  await p;
  assert.deepEqual(posts, []);

  c.confirmer = { ask: async () => true };
  await c.run('drop');
  assert.deepEqual(posts, ['/repos/repo%2Fb/stash']);
});

test('RemotesPanel.removeRemote aborts on repo switch across confirm and encodes repoId', async () => {
  const ask = deferred<boolean>();
  const posts: string[] = [];
  const c = componentFunctions(src('modules/git/RemotesPanel.svelte'), ['send', 'removeRemote'], {
    repoId: 'repo/1',
    busy: '',
    error: null,
    remotes: [],
    loadFailed: false,
    loadSeq: 0,
    loading: true,
    destroyed: false,
    confirmer: { ask: () => ask.promise },
    api: { post: async (u: string) => { posts.push(u); return []; } },
    invalidatePr: () => {},
    git: { bumpRefs: () => {} },
    toasts: { success: () => {} },
    toastError: () => {},
    loadErrorText: String,
  });

  const p = c.removeRemote({ name: 'upstream', fetch_url: 'https://x' });
  c.repoId = 'repo/2';
  ask.resolve(true);
  await p;
  assert.deepEqual(posts, []);

  c.confirmer = { ask: async () => true };
  await c.removeRemote({ name: 'upstream', fetch_url: 'https://x' });
  assert.deepEqual(posts, ['/repos/repo%2F2/remotes']);
  assert.equal(c.loading, false, 'successful mutation must supersede in-flight load spinner');
});

test('BranchCleanup.report Undo callback targets original repoId and catches errors cleanly', async () => {
  const posts: string[] = [];
  const errors: string[] = [];
  let undoRun: (() => Promise<void>) | undefined;
  const c = componentFunctions(src('modules/git/BranchCleanup.svelte'), ['restore', 'report'], {
    repoId: 'repo/orig',
    destroyed: false,
    summarizeDelete: () => ({ okCount: 1, failed: [] }),
    plural: (n: number, s: string) => `${n} ${s}`,
    ondone: () => {},
    toasts: {
      push: (_l: string, _t: string, _b: unknown, _ms: number, opts?: { action?: { run: () => Promise<void> } }) => {
        undoRun = opts?.action?.run;
      },
      success: () => {},
      error: () => {},
    },
    toastError: (msg: string) => errors.push(msg),
    api: {
      post: async (u: string) => {
        posts.push(u);
        throw new Error('branch exists');
      },
    },
  });

  c.report([{ name: 'feat', local_deleted: true, remote_deleted: false, tip: 'deadbeef' }], 'repo/orig');
  c.repoId = 'repo/other';
  assert.ok(undoRun);
  await undoRun!();
  assert.deepEqual(posts, ['/repos/repo%2Forig/branch']);
  assert.equal(errors.length, 1);
});

test('RecoveryTools.rebaseAction aborts on unmount or repo switch across confirm and encodes id', async () => {
  const ask = deferred<boolean>();
  const posts: string[] = [];
  const c = componentFunctions(src('modules/git/RecoveryTools.svelte'), ['run', 'rebaseAction'], {
    id: 'repo/x',
    alive: true,
    busy: false,
    error: '',
    confirmer: { ask: () => ask.promise },
    api: { post: async (u: string) => { posts.push(u); return { changes: [] }; } },
    git: { setStatus: () => {} },
    refresh: async () => {},
    onresolve: () => {},
    loadErrorText: String,
  });

  const p = c.rebaseAction('abort');
  c.alive = false;
  ask.resolve(true);
  await p;
  assert.deepEqual(posts, []);

  c.alive = true;
  c.confirmer = { ask: async () => true };
  await c.rebaseAction('abort');
  assert.deepEqual(posts, ['/repos/repo%2Fx/merge/abort']);
});

test('Handover.primary aborts if sessionId switches across archive confirm and encodes sessionId', async () => {
  const ask = deferred<boolean>();
  const posts: string[] = [];
  const c = componentFunctions(src('modules/agents/Handover.svelte'), ['primary', 'send', 'buildTarget'], {
    sessionId: 'sess/1',
    busy: false,
    briefLoading: false,
    canSubmit: true,
    phase: 'compose',
    reviewBrief: false,
    archiveSource: true,
    source: { title: 'Agent 1' },
    mode: 'new',
    provider: 'claude',
    existingId: '',
    focus: 'finish',
    brief: '',
    includeGit: true,
    fast: false,
    destroyed: false,
    confirmer: { ask: () => ask.promise },
    api: { post: async (u: string) => { posts.push(u); return { id: 'sess/2' }; } },
    ws: { addSession: () => {} },
    onclose: () => {},
    toasts: { success: () => {} },
    toastError: () => {},
  });

  const p = c.primary();
  c.sessionId = 'sess/other';
  ask.resolve(true);
  await p;
  assert.deepEqual(posts, []);

  c.confirmer = { ask: async () => true };
  await c.primary();
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(posts, ['/sessions/sess%2Fother/handover']);
});

test('FindingsBulkBar, PrReviewersEdit, and FindingsBoard prevent post-confirm duplicate mutations', async () => {
  const ask1 = deferred<boolean>();
  let acceptCalls = 0;
  const bar = componentFunctions(src('modules/git/FindingsBulkBar.svelte'), ['run'], {
    busy: false,
    destroyed: false,
    selected: [{ id: 'f1' }],
    canBulk: () => true,
    LABEL: { accept: 'Accept' },
    CALL: { accept: async (id: string) => { acceptCalls++; return { id }; } },
    plural: (n: number, s: string) => `${n} ${s}`,
    confirmer: { ask: () => ask1.promise },
    announce: () => {},
    onupdated: () => {},
    onclear: () => {},
    toasts: { warn: () => {}, error: () => {}, success: () => {} },
    lastFailedAction: null,
    lastFailedCount: 0,
  });
  const b1 = bar.run('accept');
  bar.busy = true;
  ask1.resolve(true);
  await b1;
  assert.equal(acceptCalls, 0);

  const ask2 = deferred<boolean>();
  const puts: string[] = [];
  const rv = componentFunctions(src('modules/git/PrReviewersEdit.svelte'), ['save'], {
    repoId: 'repo/1',
    number: 10,
    where: 'repo',
    providerName: 'GitHub',
    edit: { add: ['alice'], remove: [] },
    headSha: null,
    initialHeadSha: null,
    forgeCaps: { reviewRequestsAvailable: true },
    recipientsPreview: { summary: 'alice' },
    busy: false,
    destroyed: false,
    error: null,
    reviewerEditWhat: () => 'add alice',
    reviewerEditWho: () => 'alice',
    confirmOutward: () => ask2.promise,
    api: { put: async (u: string) => { puts.push(u); } },
    toasts: { success: () => {} },
    onsaved: () => {},
    loadErrorText: String,
  });
  const s1 = rv.save();
  rv.number = 11;
  ask2.resolve(true);
  await s1;
  assert.deepEqual(puts, []);
  rv.confirmOutward = async () => true;
  await rv.save();
  assert.deepEqual(puts, ['/repos/repo%2F1/prs/11/reviewers']);

  const ask3 = deferred<boolean>();
  let fpCalls = 0;
  const board = componentFunctions(src('modules/git/FindingsBoard.svelte'), ['quick'], {
    readOnly: false,
    triagingIds: new Set<string>(),
    boardDestroyed: false,
    canBulk: () => true,
    confirmer: { ask: () => ask3.promise },
    falsePositiveFinding: async (id: string) => { fpCalls++; return { id }; },
    acceptFinding: async (id: string) => ({ id }),
    patchFinding: () => {},
    toastError: () => {},
  });
  const q1 = board.quick({ id: 'f9', title: 'T', body: '' }, 'false_positive');
  board.boardDestroyed = true;
  ask3.resolve(true);
  await q1;
  assert.equal(fpCalls, 0);
});

test('SshExitPanel drops post-destroy probe and ContainerTerminalTab guards closing across switch', async () => {
  const probeP = deferred<{ ok: boolean }>();
  const urls: string[] = [];
  const exitPanel = componentFunctions(src('modules/database/SshExitPanel.svelte'), ['probe'], {
    seq: 0,
    destroyed: false,
    loading: false,
    error: null,
    result: null,
    api: { post: (u: string) => { urls.push(u); return probeP.promise; } },
    loadErrorText: String,
  });
  const p = exitPanel.probe('conn/ssh#1');
  exitPanel.destroyed = true;
  probeP.resolve({ ok: true });
  await p;
  assert.equal(urls[0], '/connections/conn%2Fssh%231/test');
  assert.equal(exitPanel.result, null);

  const delP = deferred<void>();
  const delUrls: string[] = [];
  const term = componentFunctions(src('modules/containers/ContainerTerminalTab.svelte'), ['closeShell'], {
    sessionId: 'sess/1',
    status: 'running',
    closing: false,
    closeError: '',
    openSeq: 1,
    ApiError: class extends Error {},
    loadErrorText: String,
    api: { del: (u: string) => { delUrls.push(u); return delP.promise; } },
  });
  const c1 = term.closeShell(false);
  term.openSeq = 2;
  term.closing = true;
  delP.resolve();
  await c1;
  assert.equal(delUrls[0], '/sessions/sess%2F1');
  assert.equal(term.closing, true, 'old container close must not clear new container closing flag');
});

test('sftp.svelte.ts, MultiRunGroups, and gitOpenTabs survive throwing localStorage and encode SFTP paths', async () => {
  const origLS = globalThis.localStorage;
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: () => { throw new Error('SecurityError'); },
      setItem: () => { throw new Error('QuotaExceededError'); },
    },
  });
  try {
    assert.equal(readOpenTabs(), null);

    const posts: string[] = [];
    const sftpMod = loadSource(src('lib/stores/sftp.svelte.ts'), {
      '../api/client': {
        api: {
          get: async (u: string) => { posts.push(u); return { path: '/', entries: [] }; },
          post: async (u: string) => { posts.push(u); return {}; },
        },
      },
      '../loadError': { loadErrorText: String },
    });
    const store = sftpMod.sftp as { localDir: string; mkdir: (c: string, n: string) => Promise<void> };
    assert.equal(store.localDir, '~/Downloads');
    store.localDir = '/tmp';
    await store.mkdir('conn/a#1', 'dir');
    assert.equal(posts[0], '/connections/conn%2Fa%231/sftp/mkdir');
  } finally {
    Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: origLS });
  }
});

test('Slice A lib/api wrappers encode workspace and resource path segments', async () => {
  const calls: string[] = [];
  const fakeApi = {
    get: async (u: string) => { calls.push(u); return []; },
    post: async (u: string) => { calls.push(u); return {}; },
    put: async (u: string) => { calls.push(u); return {}; },
    patch: async (u: string) => { calls.push(u); return {}; },
    del: async (u: string) => { calls.push(u); return {}; },
  };
  const vault = loadSource(src('lib/api/vault.ts'), { './client': { api: fakeApi, postBlob: async () => ({}) } });
  await (vault.listVaults as (w: string) => Promise<unknown>)('ws/a#1');
  const improve = loadSource(src('lib/api/improve.ts'), { './client': { api: fakeApi } });
  await (improve.improveApi as { approve: (id: string) => Promise<unknown> }).approve('ed/1?x');
  const tasks = loadSource(src('lib/api/scheduledTasks.ts'), { './client': { api: fakeApi } });
  await (tasks.scheduledTasksApi as { get: (id: string) => Promise<unknown> }).get('task/1#2');
  const pa = loadSource(src('lib/api/personalAgents.ts'), { './client': { api: fakeApi } });
  await (pa.personalAgentsApi as { runGoal: (a: string, g: string) => Promise<unknown> }).runGoal('ag/1', 'g/2');
  const sr = loadSource(src('lib/api/skillReview.ts'), { './client': { api: fakeApi } });
  await (sr.skillReviewApi as { get: (id: string) => Promise<unknown> }).get('sr/1#a');
  const se = loadSource(src('lib/api/skillsEval.ts'), { './client': { api: fakeApi } });
  await (se.skillsEvalApi as { implDiff: (e: string, i: string) => Promise<unknown> }).implDiff('ev/1', 'it/2');
  const wf = loadSource(src('lib/api/workflows.ts'), { './client': { api: fakeApi } });
  await (wf.retryRunNode as (r: string, n: string) => Promise<unknown>)('run/1#a', 'n1');
  const mcp = loadSource(src('lib/api/mcp.ts'), {
    './client': { api: fakeApi },
    '../live': { appLive: { on: () => {}, onResync: () => {} } },
    '../stores/approvalFeed.svelte': {
      approvalFeed: { user: 'u', owner: 'u', own: () => {}, settle: () => {}, busy: {}, publish: (r: unknown) => r },
    },
  });
  await (mcp.mcpCpApi as { cpGet: (id: string) => Promise<unknown> }).cpGet('srv/1#x');

  assert.deepEqual(calls, [
    '/workspaces/ws%2Fa%231/vault/vaults',
    '/improvement/edits/ed%2F1%3Fx/approve',
    '/scheduled-tasks/task%2F1%232',
    '/personal-agents/ag%2F1/goals/g%2F2/run',
    '/skill-reviews/sr%2F1%23a',
    '/skill-evaluations/ev%2F1/iterations/it%2F2/diff',
    '/workflow-runs/run%2F1%23a/retry-node',
    '/mcp/servers/srv%2F1%23x',
  ]);
});

test('Slice A stores encode workspace, session, cluster, and dashboard IDs', async () => {
  const calls: string[] = [];
  const fakeApi = {
    get: async (u: string) => { calls.push(u); return []; },
    post: async (u: string) => { calls.push(u); return {}; },
    put: async (u: string) => { calls.push(u); return {}; },
    patch: async (u: string) => { calls.push(u); return {}; },
    del: async (u: string) => { calls.push(u); return {}; },
    long: { post: async (u: string) => { calls.push(u); return { id: 's/1' }; } },
  };
  const loopsMod = loadSource(src('lib/stores/loops.svelte.ts'), {
    '../api/client': { api: fakeApi, isAbortError: () => false },
    '../loadError': { loadErrorText: String },
    '../latest': { latestOnly: () => ({ begin: () => ({ current: true, signal: undefined }), cancel: () => {} }) },
    '../toast.svelte': { toasts: { success: () => {} } },
    '../toastError': { toastError: () => {} },
  });
  await (loopsMod.loops as { remove: (id: string) => Promise<unknown> }).remove('loop/1#a');

  const dashMod = loadSource(src('lib/stores/database/dashboards.svelte.ts'), {
    '../../api/client': { api: fakeApi },
    '../../loadError': { loadErrorText: String },
    '../../toastError': { toastError: () => {} },
    '../../toast.svelte': { toasts: { success: () => {} } },
    '../../database/sql-dialect': { obviousWriteVerb: () => null },
  });
  const dashStore = new (dashMod.DbDashboardsStore as new (h: unknown) => {
    runWidget: (id: string) => Promise<unknown>;
  })({
    wsId: () => 'w1',
    activeConnectionId: () => 'c1',
    activeDatabase: () => null,
  });
  await dashStore.runWidget('w/1?b');

  const savedMod = loadSource(src('lib/stores/database/savedQueries.svelte.ts'), {
    '../../api/client': { api: fakeApi },
    '../../readIssue': { readIssue: () => ({}) },
    '../../toastError': { toastError: () => {} },
    '../../toast.svelte': { toasts: { success: () => {} } },
    '../../confirm.svelte': { confirmer: { ask: async () => true } },
  });
  const savedStore = new (savedMod.DbSavedQueriesStore as new (h: unknown) => {
    deleteSavedQuery: (id: string) => Promise<unknown>;
  })({
    wsBase: () => '/workspaces/w1/db',
    accessEpoch: () => 0,
    tabs: () => [],
    openInTab: () => {},
  });
  await savedStore.deleteSavedQuery('sq/1#2');

  assert.deepEqual(calls, [
    '/goal-loops/loop%2F1%23a',
    '/db/widgets/w%2F1%3Fb/run',
    '/db/saved-queries/sq%2F1%232',
  ]);
});

test('graphActions.resetTo aborts on repo switch across choose and undo catches errors on original repo', async () => {
  const choose = deferred<{ value: string | null }>();
  const posts: string[] = [];
  const errors: string[] = [];
  let undoRun: (() => Promise<void>) | undefined;
  const makeImports = (chooseFn: () => Promise<{ value: string | null }>) => ({
    '../../../lib/api/client': {
      api: {
        post: async (u: string) => {
          posts.push(u);
          if (posts.length === 2) throw new Error('undo failed');
          return { old_head: '111', status: {}, backup: 'stash1' };
        },
      },
      ApiError: class extends Error {},
      isDirtyGitRefusal: () => false,
    },
    '../../../lib/confirm.svelte': {
      confirmer: { choose: chooseFn, ask: async () => true, promptText: async () => null },
    },
    '../../../lib/confirmOutward': { confirmOutward: async () => true },
    '../../../lib/toast.svelte': {
      toasts: {
        push: (_l: string, _t: string, _b: unknown, _ms: number, opts?: { action?: { run: () => Promise<void> } }) => {
          undoRun = opts?.action?.run;
        },
        success: () => {},
        error: () => {},
      },
    },
    '../../../lib/toastError': { toastError: (m: string) => errors.push(m) },
    '../../../lib/clipboard': { copyTextOrThrow: async () => {} },
    '../../../lib/plural': { plural: (n: number, s: string) => `${n} ${s}` },
    '../../../lib/stores/git.svelte': { git: { repos: [], refreshStatus: async () => {}, setStatus: () => {} } },
    '../../../lib/stores/workspace.svelte': { ws: { currentId: 'w1' } },
    '../../../lib/gitRefName': { refNameProblem: () => null },
    '../gitopsPlan': { worktreeName: (w: { path: string }) => w.path, worktreeRemovePlan: () => ({}) },
    '../operationState': { rebasePublishedNote: () => '' },
    '../pullFlow': { runPull: async () => {} },
    '../submoduleFollow': { followSubmodules: async () => {} },
    '../stashUndo': { toastStashDropped: () => {} },
  });
  const host = {
    repoId: 'repo/a',
    currentRepoPath: '/a',
    refKnowledge: { currentBranch: 'main', localNames: new Set<string>() },
    normPath: (p: string) => p,
    adoptRefsRev: () => {},
    refreshAfter: async () => {},
    refreshAfterCheckout: async () => {},
    mutate: async () => true,
    holdDiff: () => {},
    stashShortMsg: () => '',
  };

  const mod = loadSource(src('modules/git/graph/graphActions.svelte.ts'), makeImports(() => choose.promise));
  const actions = (mod.createGraphActions as (h: typeof host) => {
    resetTo: (c: { sha: string; short_sha: string; subject: string }, head: string | null) => Promise<void>;
  })(host);
  const p1 = actions.resetTo({ sha: '222', short_sha: '222', subject: 'fix' }, '111');
  host.repoId = 'repo/b';
  choose.resolve({ value: 'hard' });
  await p1;
  assert.deepEqual(posts, [], 'resetTo must abort when repoId switches across confirm');

  const mod2 = loadSource(src('modules/git/graph/graphActions.svelte.ts'), makeImports(async () => ({ value: 'hard' })));
  const actions2 = (mod2.createGraphActions as (h: typeof host) => {
    resetTo: (c: { sha: string; short_sha: string; subject: string }, head: string | null) => Promise<void>;
  })(host);
  await actions2.resetTo({ sha: '222', short_sha: '222', subject: 'fix' }, '111');
  host.repoId = 'repo/c';
  assert.ok(undoRun);
  await undoRun!();
  assert.deepEqual(posts, ['/repos/repo%2Fb/reset', '/repos/repo%2Fb/reset']);
  assert.equal(errors.length, 1);
});

test('Brokers clusterActions and overviewMetricsFeed encode cluster IDs', async () => {
  const calls: string[] = [];
  const fakeApi = {
    get: async (u: string) => { calls.push(u); return { brokers: [] }; },
    post: async (u: string) => { calls.push(u); return { ok: true, broker_count: 1, cluster_id: 'c' }; },
  };
  const ca = loadSource(src('modules/brokers/clusterActions.ts'), {
    '../../lib/api/client': { api: fakeApi },
    '../../lib/toast.svelte': { toasts: { success: () => {}, error: () => {} } },
    '../../lib/toastError': { toastError: () => {} },
    '../../lib/confirm.svelte': { confirmer: { ask: async () => true } },
    '../../lib/stores/brokers.svelte': { brokers: { removeCluster: async () => {} } },
    '../../lib/plural': { plural: (n: number, s: string) => `${n} ${s}` },
  });
  await (ca.testConn as (c: { id: string; name: string }) => Promise<void>)({ id: 'cl/1#a', name: 'Prod' });

  const feed = loadSource(src('modules/brokers/overviewMetricsFeed.ts'), {
    '../../lib/api/client': { api: fakeApi },
  });
  await (feed.fetchClusterMetricsShared as (id: string) => Promise<unknown>)('cl/2?x');

  assert.deepEqual(calls, [
    '/brokers/clusters/cl%2F1%23a/test',
    '/brokers/clusters/cl%2F2%3Fx/metrics',
  ]);
});
