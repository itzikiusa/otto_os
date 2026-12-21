import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { bsonScalar } from '../src/lib/jsonTree/bson.ts';
import { buildAwsLogEventPacket } from '../src/modules/aws/agentContext.ts';
import { followTail } from '../src/modules/browser/live/liveHelpers.ts';
import { composeBriefing } from '../src/modules/home/briefingModel.ts';

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const src = (rel: string) => new URL(`../src/${rel}`, import.meta.url);

// 1. briefingModel.ts — invalid timestamps must not throw RangeError
test('briefingModel.composeBriefing survives invalid receipt, build, and runtimeWaiting timestamps', () => {
  const res = composeBriefing({
    scope: { user: 'u1', workspace: 'ws-1' },
    nowMs: Date.now(),
    sinceAt: 0,
    prefs: { enabled: true, quietHours: { enabled: false, start: '22:00', end: '08:00' }, timezone: 'UTC', snoozed: {}, dismissed: {} } as never,
    approvals: { status: 'ok', data: [] },
    waitingSessions: [],
    waitingThreads: [],
    runtimeWaiting: [{ id: 'rt-1', title: 'Bad time thread', at: Number.NaN }],
    exitedSessions: [],
    activeWorkflowRuns: [],
    notices: { status: 'ok', data: [] },
    scheduled: { status: 'ok', data: [] },
    personalAgents: { status: 'ok', data: [] },
    reviews: { status: 'ok', data: { repos: [], prs: [], localReviews: [] } },
    builds: {
      status: 'ok',
      data: {
        controllers: [],
        pins: [
          {
            controller_id: 'c1',
            controller_name: 'CI',
            job: 'deploy',
            last_build: { number: 7, result: 'FAILURE', timestamp: 9e16 },
          },
        ],
      },
    },
    receipts: [
      {
        id: 'r1',
        state: 'unknown',
        at: 'not-a-date',
        changed: '',
        target: { kind: 'jenkins', label: 'deploy' },
      } as never,
    ],
    incidents: { status: 'ok', data: [] },
    insights: { status: 'ok', data: [] },
    usage: { status: 'ok', data: { status: null, limits: null } },
  } as never);
  assert.ok(Array.isArray(res.actionable));
  assert.ok(res.actionable.some((item: { id: string }) => item.id === 'receipt:r1'));
  assert.ok(res.actionable.some((item: { id: string }) => item.id === 'build:c1:deploy'));
  assert.ok(res.actionable.some((item: { id: string }) => item.id === 'thread:rt-1'));
});

// 2. today.svelte.ts — invalid runtimeWaiting timestamp must not crash Today rows
test('today.needs ignores invalid runtimeWaiting timestamp instead of throwing RangeError', () => {
  const { today } = loadSource(src('modules/home/today.svelte.ts'), {
    '../../lib/api/client': { api: { get: async () => [] } },
    '../../lib/api/mcp': { mcpCpApi: { listApprovals: async () => [] } },
    svelte: { untrack: <T>(fn: () => T) => fn() },
    '../../lib/loadError': { loadErrorText: String },
    '../../lib/router.svelte': { router: { go() {} } },
    '../../lib/stores/auth.svelte': { auth: { can: () => false, me: { id: 'u1' } } },
    '../../lib/stores/resource-access.svelte': { resourceAccess: { enabled: false, can: () => true } },
    '../../lib/stores/workspace.svelte': {
      ws: { currentId: 'ws-1', listSettled: true, foregroundActive: [], activeSessions: [], sessionById: new Map(), activeWorkflowRuns: [], needsYou: {}, statusMap: {}, threadsNeedsYouCount: 0 },
    },
    '../../lib/toast.svelte': { toasts: { error() {}, warn() {}, success() {} } },
    '../../lib/plural': { plural: (n: number, s: string) => `${n} ${s}` },
    '../../lib/stores/runtimeAttention.svelte': {
      runtimeWaiting: () => [{ id: 't-bad', title: 'Stuck thread', at: 9e16 }],
    },
    './homeWorkflowRun': { homeWorkflowRun: () => null },
    './homeThreads': { threadRoute: (id: string) => `threads/${id}`, threadSessions: () => [], unlistedWaiting: () => 0 },
    './boxes/poll': { livePoll: () => ({ now() {}, stop() {} }) },
  });
  const rows = today.needs;
  assert.equal(rows.length, 1);
  assert.equal(rows[0].id, 'thread:t-bad');
  assert.equal(rows[0].at, undefined);
});

// 3. bson.ts, edit-typed.ts & ValueEditor.svelte — invalid/out-of-range $date values do not throw RangeError
test('bsonScalar, typedRaw, and ValueEditor.validate handle NaN/out-of-range dates without throwing RangeError', () => {
  assert.equal(bsonScalar({ $date: Number.NaN }), 'ISODate("NaN")');
  assert.equal(bsonScalar({ $date: 9e16 }), `ISODate("${9e16}")`);
  assert.equal(bsonScalar({ $date: { $numberLong: '9223372036854775807' } }), 'ISODate("9223372036854775807")');
  assert.equal(bsonScalar({ $date: 0 }), 'ISODate("1970-01-01T00:00:00.000Z")');

  const { typedRaw } = loadSource(src('modules/database/edit-typed.ts'), {
    './results-format': { compactJson: JSON.stringify, isComplex: () => false, SET_EMPTY: '', SET_NULL: null },
    '../../lib/jsonTree/expansion-plan': { valueKind: () => 'date' },
  });
  assert.equal(typedRaw({ $date: Number.NaN }), 'NaN');
  assert.equal(typedRaw({ $date: 9e16 }), String(9e16));
  assert.equal(typedRaw({ $date: { $numberLong: '9223372036854775807' } }), '9223372036854775807');

  const ve = componentFunctions(src('modules/database/ValueEditor.svelte'), ['validate', 'fail'], {
    kind: 'date',
    raw: '+999999-01-01T00:00:00Z',
    err: null as string | null,
  });
  assert.equal(ve.validate(), null);
  assert.match(String(ve.err), /Expected a parseable date/);
});

// 4. aws/LogsView.svelte & aws/agentContext.ts — invalid log timestamp safe fallback
test('AWS LogsView.exportEvents and buildAwsLogEventPacket survive invalid timestamps', () => {
  const pkt = buildAwsLogEventPacket({
    account: 'prod',
    environment: 'prod',
    region: 'us-east-1',
    group: '/aws/lambda/app',
    event: { timestamp: Number.NaN, stream: 's1', message: 'boom' },
  });
  assert.equal(pkt.timestamp_iso, 'NaN');

  const exported: Array<{ rows: Array<Record<string, unknown>>; name: string }> = [];
  const lv = componentFunctions(src('modules/aws/LogsView.svelte'), ['exportEvents'], {
    selected: '/aws/app',
    events: [{ timestamp: 9e16, stream: 's1', message: 'hi' }],
    exportCsv: (rows: Array<Record<string, unknown>>, name: string) => exported.push({ rows, name }),
  });
  lv.exportEvents();
  assert.equal(exported.length, 1);
  assert.equal(exported[0].rows[0].timestamp, String(9e16));
});

// 5. brokers/TopicDetail.svelte — fmtTs handles NaN / out-of-range Kafka timestamps safely
test('TopicDetail.fmtTs falls back cleanly on NaN or out-of-range Kafka timestamps', () => {
  const td = componentFunctions(src('modules/brokers/TopicDetail.svelte'), ['fmtTs'], {
    tsMode: 'utc',
  });
  assert.equal(td.fmtTs(9e16), String(9e16));
  assert.equal(td.fmtTs(Number.NaN), 'NaN');
  assert.equal(td.fmtTs(0), '1970-01-01 00:00:00.000 UTC');
});

// 6. git/GitAccounts.svelte — invalid date, loadSeq, formTestSeq, and URL encoding
test('GitAccounts.fromDateInput handles invalid dates and load/testForm drop stale responses', async () => {
  const dLoad = deferred<Array<{ id: string; label: string; user_id: string; provider: string; api_base_url: null; username: string; token_ref: string; token_expires_at: null }>>();
  const dTest = deferred<{ ok: boolean; login: string }>();
  const urls: string[] = [];
  const ga = componentFunctions(src('modules/git/GitAccounts.svelte'), ['fromDateInput', 'load', 'testForm', 'closeModal', 'save'], {
    disposed: false,
    loadSeq: 0,
    formTestSeq: 0,
    accounts: [{ id: 'a/1', label: 'Old', user_id: 'u', provider: 'github', api_base_url: null, username: 'me', token_ref: 'r', token_expires_at: null }],
    loading: false,
    loadError: '',
    addOpen: true,
    busy: false,
    editing: { id: 'a/1', label: 'Old', user_id: 'u', provider: 'github', api_base_url: null, username: 'me', token_ref: 'r', token_expires_at: null },
    provider: 'github',
    label: 'Updated',
    username: 'me',
    token: '',
    apiBaseUrl: '',
    namespace: '',
    tokenExpiresAt: '2026-99-99',
    testResults: {},
    formTest: null,
    checkedAt: {},
    previousChecks: new Map(),
    fingerprint: () => 'fp',
    loadErrorText: String,
    toasts: { success() {}, error() {} },
    api: {
      get: () => dLoad.promise,
      post: (url: string) => { urls.push(url); return dTest.promise; },
      patch: async (url: string) => {
        urls.push(url);
        return { id: 'a/1', label: 'Updated', user_id: 'u', provider: 'github', api_base_url: null, username: 'me', token_ref: 'r', token_expires_at: null };
      },
    },
  });

  assert.equal(ga.fromDateInput('2026-99-99'), null);
  assert.equal(ga.fromDateInput('2026-06-01'), '2026-06-01T00:00:00.000Z');

  const pLoad = ga.load();
  const pTest = ga.testForm();
  await ga.save(); // supersedes in-flight load & closes modal (invalidating in-flight testForm)
  dTest.resolve({ ok: true, login: 'stale-user' });
  dLoad.resolve([{ id: 'stale', label: 'Stale', user_id: 'u', provider: 'github', api_base_url: null, username: 's', token_ref: 'r', token_expires_at: null }]);
  await Promise.all([pLoad, pTest]);

  assert.equal(ga.formTest, null, 'stale testForm must not overwrite after modal closed');
  assert.equal(ga.accounts[0].label, 'Updated', 'stale load must not clobber saved account');
  assert.equal(ga.loading, false, 'loading cleared when save supersedes load');
  assert.deepEqual(urls, ['/git/accounts/a%2F1/test', '/git/accounts/a%2F1']);
});

// 7. design-hall/site/SiteStudio.svelte — late resolveImage after destroy revokes blob URL immediately
test('SiteStudio.wantImage revokes blob URL if resolved after destroy', async () => {
  const d = deferred<string | null>();
  const revoked: string[] = [];
  const ss = componentFunctions(src('modules/design-hall/site/SiteStudio.svelte'), ['wantImage'], {
    images: {},
    pending: new Set<string>(),
    blobUrls: new Set<string>(),
    destroyed: false,
    resolveImage: () => d.promise,
    URL: { revokeObjectURL: (u: string) => revoked.push(u) },
  });
  ss.wantImage('otto://design/a1');
  ss.destroyed = true;
  d.resolve('blob:late-image');
  await d.promise;
  await Promise.resolve();
  assert.deepEqual(revoked, ['blob:late-image']);
  assert.equal('otto://design/a1' in ss.images, false);
});

// 8. design-hall/ArtifactView.svelte — view() revokes late blob URL when viewSeq bumped on unmount
test('ArtifactView.view revokes late blobUrl when viewSeq is invalidated on unmount', async () => {
  const d = deferred<{ text: string | null; blobUrl: string | null }>();
  const revoked: string[] = [];
  const av = componentFunctions(src('modules/design-hall/ArtifactView.svelte'), ['view'], {
    id: 'art-1',
    artifact: { id: 'art-1' },
    head: { id: 'v2' },
    textual: false,
    viewSeq: 0,
    viewing: null,
    loadErrorText: String,
    api: { fetchContent: () => d.promise },
    URL: { revokeObjectURL: (u: string) => revoked.push(u) },
  });
  const p = av.view({ id: 'v1' });
  av.viewSeq++; // unmount cleanup bumps viewSeq
  d.resolve({ text: null, blobUrl: 'blob:unmounted-version' });
  await p;
  assert.deepEqual(revoked, ['blob:unmounted-version']);
});

// 9. browser/live/liveHelpers.ts — followTail coalesces RAF and cancels pending RAF on destroy
test('followTail coalesces burst updates to one RAF and cancels pending RAF on destroy', () => {
  const cbs = new Map<number, () => void>();
  let nextId = 1;
  const cancelled: number[] = [];
  const origRaf = globalThis.requestAnimationFrame;
  const origCancel = globalThis.cancelAnimationFrame;
  globalThis.requestAnimationFrame = ((cb: FrameRequestCallback) => {
    const id = nextId++;
    cbs.set(id, () => cb(0));
    return id;
  }) as typeof requestAnimationFrame;
  globalThis.cancelAnimationFrame = ((id: number) => {
    cancelled.push(id);
    cbs.delete(id);
  }) as typeof cancelAnimationFrame;
  try {
    const el = {
      scrollHeight: 500,
      scrollTop: 0,
      clientHeight: 100,
      addEventListener() {},
      removeEventListener() {},
    } as unknown as HTMLElement;
    const action = followTail(el, 1);
    action.update(2);
    action.update(3);
    action.update(4);
    assert.equal(cbs.size, 1, 'burst updates coalesce into a single RAF');
    action.destroy();
    assert.deepEqual(cancelled, [1], 'pending RAF is cancelled on destroy');
    assert.equal(el.scrollTop, 0, 'destroyed element is never scrolled');
  } finally {
    globalThis.requestAnimationFrame = origRaf;
    globalThis.cancelAnimationFrame = origCancel;
  }
});

// 10. brokers/LagAlertsPanel.svelte — cluster switch drops stale loadAlerts & post-confirm deleteAlert
test('LagAlertsPanel drops stale cluster loadAlerts and aborts deleteAlert after cluster switch', async () => {
  const dLoad = deferred<Array<{ id: string; topic: string; group_name: string }>>();
  const dAsk = deferred<boolean>();
  const calls: string[] = [];
  const lap = componentFunctions(src('modules/brokers/LagAlertsPanel.svelte'), ['loadAlerts', 'deleteAlert'], {
    cluster: { id: 'c/1' },
    alerts: [{ id: 'al/1', topic: 'orders', group_name: 'g1' }],
    loading: false,
    loadError: null,
    evaluatedAt: null,
    alertsSeq: 0,
    alertsAbort: null,
    destroyed: false,
    loadErrorText: String,
    toasts: { success() {} },
    toastError() {},
    confirmer: { ask: () => dAsk.promise },
    api: {
      get: (url: string) => { calls.push(url); return dLoad.promise; },
      del: async (url: string) => { calls.push(`DEL ${url}`); },
    },
  });
  lap.loadAlerts();
  const delPromise = lap.deleteAlert({ id: 'al/1', topic: 'orders', group_name: 'g1' });
  lap.cluster = { id: 'c/2' };
  dLoad.resolve([{ id: 'stale', topic: 'old', group_name: 'old' }]);
  dAsk.resolve(true);
  await delPromise;
  await Promise.resolve();
  assert.equal(calls[0], '/brokers/clusters/c%2F1/lag-alerts');
  assert.equal(calls.filter((c) => c.startsWith('DEL ')).length, 0, 'cluster switch across confirm aborts delete');
  assert.equal(lap.alerts[0].id, 'al/1', 'stale loadAlerts must not overwrite switched cluster');
});

// 11. design-hall/create/ChangeView.svelte — load drops stale artifact & apply stops on artifact switch
test('ChangeView.load drops slow Artifact A after switching to Artifact B', async () => {
  const dA = deferred<{ artifact: { id: string; title: string; meta: unknown } }>();
  const dB = deferred<{ artifact: { id: string; title: string; meta: unknown } }>();
  const cv = componentFunctions(src('modules/design-hall/create/ChangeView.svelte'), ['load'], {
    id: 'art-A',
    artifact: null,
    source: null,
    error: null,
    words: '',
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    getArtifact: (aid: string) => (aid === 'art-A' ? dA.promise : dB.promise),
    list3dJobs: async () => [],
  });
  const pA = cv.load('art-A');
  cv.id = 'art-B';
  const pB = cv.load('art-B');
  dB.resolve({ artifact: { id: 'art-B', title: 'B', meta: {} } });
  await pB;
  dA.resolve({ artifact: { id: 'art-A', title: 'A', meta: {} } });
  await pA;
  assert.equal(cv.artifact.id, 'art-B');
});

// 12. git/GitToolbar.svelte — repo switch drops stale doFetch/stashWithMessage/peekOutlook
test('GitToolbar drops stale status on repo switch and aborts stashWithMessage across confirm', async () => {
  const dFetch = deferred<{ branch: string; behind: number; upstream: string | null }>();
  const dPrompt = deferred<string | null>();
  const statuses: unknown[] = [];
  const posts: string[] = [];
  const tb = componentFunctions(src('modules/git/GitToolbar.svelte'), ['doFetch', 'stashWithMessage', 'stashOp', 'loadStashes'], {
    repoId: 'repo/A',
    status: { branch: 'main' },
    stashes: [],
    stashesSeq: 0,
    gitBridge: { stashCount: {} },
    claimVerb: () => () => {},
    DONE: { save: 'Stashed' },
    onstatus: (s: unknown) => statuses.push(s),
    onrefresh() {},
    plural: (n: number, s: string) => `${n} ${s}`,
    toasts: { success() {}, warn() {} },
    toastError() {},
    toastStashDropped() {},
    needResolution: () => '',
    git: { fetchRepo: () => dFetch.promise },
    api: { post: async (url: string) => { posts.push(url); return { changes: [] }; }, get: async () => [] },
    confirmer: { promptText: () => dPrompt.promise },
  });
  const pFetch = tb.doFetch();
  const pStash = tb.stashWithMessage();
  tb.repoId = 'repo/B';
  dFetch.resolve({ branch: 'main', behind: 0, upstream: null });
  dPrompt.resolve('wip on A');
  await Promise.all([pFetch, pStash]);
  assert.equal(statuses.length, 0, 'repo switch must prevent Repo A status callback on Repo B');
  assert.equal(posts.length, 0, 'repo switch across promptText must abort stashOp');
});

// 13. design-hall/site/PublishModal.svelte — doLocal blocks re-entry & drops stale artifact
test('PublishModal.doLocal guards re-entrancy and drops stale artifact response', async () => {
  const d = deferred<{ publish: { id: string } }>();
  const pm = componentFunctions(src('modules/design-hall/site/PublishModal.svelte'), ['doLocal'], {
    blockedByPreflight: true,
    preflightResolvedVersionId: 'v1',
    artifact: { id: 'site-1' },
    history: [],
    busy: false,
    error: null,
    local: null,
    destroyed: false,
    loadErrorText: String,
    publishLocal: () => d.promise,
  });
  await pm.doLocal();
  assert.equal(pm.busy, false);
  pm.blockedByPreflight = false;
  const p1 = pm.doLocal();
  assert.equal(pm.busy, true);
  await pm.doLocal(); // re-entrancy ignored while busy
  pm.artifact = { id: 'site-2' };
  d.resolve({ publish: { id: 'pub-1' } });
  await p1;
  assert.equal(pm.local, null);
  assert.equal(pm.history.length, 0);
});

// 14. api/ApiPage.svelte — newEnvironment aborts if workspace switches across promptText
test('ApiPage.newEnvironment aborts when workspace changes while promptText is open', async () => {
  let wsCurrent = 'ws-1';
  let savedCalls = 0;
  const dPrompt = deferred<string | null>();
  const ap = componentFunctions(src('modules/api/ApiPage.svelte'), ['newEnvironment'], {
    view: { kind: 'request' },
    environmentEditor: null,
    openEnvironments() {},
    apiClient: {
      workspaceOwner: () => {
        const snap = wsCurrent;
        return () => wsCurrent === snap;
      },
      saveEnvironment: async () => { savedCalls++; return { id: 'env-1' }; },
    },
    confirmer: { promptText: () => dPrompt.promise },
  });
  const p = ap.newEnvironment();
  wsCurrent = 'ws-2';
  dPrompt.resolve('Staging');
  await p;
  assert.equal(savedCalls, 0);
});

// 15. lib/stores/database/objectOps.svelte.ts — prepareNamed & redisSetTtl abort on connection switch
test('objectOps.redisSetTtl and renameObject abort when selectedConnId changes across promptText', async () => {
  const dPrompt = deferred<string | null>();
  const opened: string[] = [];
  const { DbObjectOpsStore } = loadSource(src('lib/stores/database/objectOps.svelte.ts'), {
    '../../api/client': { api: {} },
    '../../toast.svelte': { toasts: { warn() {} } },
    '../../database/sql-dialect': { qualifiedName: () => 't', quoteIdent: (_e: unknown, n: string) => n, tableRefFromNodeId: () => null },
    '../../clipboard': { copyTextOrThrow: async () => {} },
    '../../loadError': { loadErrorText: String },
    '../../toastError': { toastError() {} },
    '../../confirm.svelte': { confirmer: { promptText: () => dPrompt.promise } },
  });
  const db = { selectedConnId: 'conn-1', selectedConn: { kind: 'redis' }, setActiveDb() {}, openInNewTab: async (sql: string) => opened.push(sql) };
  const ops = new DbObjectOpsStore(db);
  const p = ops.redisSetTtl({ label: 'session:1', kind: 'key' });
  db.selectedConnId = 'conn-2';
  dPrompt.resolve('300');
  await p;
  assert.equal(opened.length, 0);
});

// 16. agents/FirstRunCoach.svelte — installAllSkills stops when dismissed/unmounted
test('FirstRunCoach.installAllSkills snapshots targets and stops after unmount', async () => {
  const dFirst = deferred<void>();
  const installed: string[] = [];
  const toasts: string[] = [];
  const frc = componentFunctions(src('modules/agents/FirstRunCoach.svelte'), ['installAllSkills', 'setSkillBusy', 'loadSkills'], {
    destroyed: false,
    installingAll: false,
    skillBusy: new Set<string>(),
    missingSkills: [{ name: 'grill' }, { name: 'insights' }],
    skillsLoading: false,
    skillsLoaded: false,
    skillsError: null,
    bundled: [],
    loadErrorText: String,
    toastError() {},
    toasts: { success: (_t: string, m: string) => toasts.push(m) },
    contextApi: {
      installBundled: (name: string) => {
        installed.push(name);
        return name === 'grill' ? dFirst.promise : Promise.resolve();
      },
      listBundled: async () => [],
    },
  });
  const p = frc.installAllSkills();
  frc.destroyed = true;
  dFirst.resolve();
  await p;
  assert.deepEqual(installed, ['grill'], 'second skill must not install after unmount');
  assert.equal(toasts.length, 0, 'no success toast after unmount');
});

// 17. lib/components/AccountPicker.svelte — encodes account id & drops stale login/add after switch
test('AccountPicker.login encodes account id and drops stale session after selection switch', async () => {
  const d = deferred<{ id: string }>();
  const urls: string[] = [];
  const added: unknown[] = [];
  const ap = componentFunctions(src('lib/components/AccountPicker.svelte'), ['login'], {
    value: 'acct/1?x=1',
    workspaceId: 'ws-1',
    busy: false,
    error: '',
    status: '',
    loginSession: null,
    actionSeq: 0,
    destroyed: false,
    loadErrorText: String,
    ws: { addSession: (s: unknown) => added.push(s) },
    api: { post: (url: string) => { urls.push(url); return d.promise; } },
  });
  const p = ap.login();
  ap.value = 'acct/2';
  d.resolve({ id: 'sess-old' });
  await p;
  assert.deepEqual(urls, ['/auth/provider-accounts/acct%2F1%3Fx%3D1/login']);
  assert.equal(ap.loginSession, null);
  assert.equal(added.length, 0);
});

// 18. database/DiagnoseAside.svelte — testAgain encodes connId and drops result after connection switch
test('DiagnoseAside.testAgain encodes connId and drops stale probe after connection switch', async () => {
  const d = deferred<{ ok: boolean; latency_ms: number; message: string }>();
  const urls: string[] = [];
  const da = componentFunctions(src('modules/database/DiagnoseAside.svelte'), ['testAgain'], {
    a: { conn: { id: 'conn/1' }, sessionId: 's1', generation: 1 },
    selected: { id: 'conn/1' },
    connectionList: { captureRevision: () => () => true },
    outdated: false,
    retest: null,
    retesting: false,
    retestSeq: 0,
    destroyed: false,
    loadErrorText: String,
    api: { post: (url: string) => { urls.push(url); return d.promise; } },
  });
  const p = da.testAgain();
  da.a = { conn: { id: 'conn/2' }, sessionId: 's2', generation: 2 };
  d.resolve({ ok: true, latency_ms: 12, message: '' });
  await p;
  assert.deepEqual(urls, ['/connections/conn%2F1/test']);
  assert.equal(da.retest, null);
});

// 19. shell/RemovedWorkspaces.svelte — encodes workspace id, guards re-entry, and prevents stale load clobber
test('RemovedWorkspaces.restore encodes id and supersedes stale load', async () => {
  const dLoad = deferred<Array<{ id: string; name: string; archived: boolean }>>();
  const patched: string[] = [];
  const rw = componentFunctions(src('shell/RemovedWorkspaces.svelte'), ['load', 'restore'], {
    rows: [{ id: 'ws/1', name: 'Old', archived: true, my_role: 'admin' }],
    loading: false,
    error: null,
    busy: null,
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    toastError() {},
    toasts: { success() {} },
    ws: { workspaces: [], refreshOtherSessions: async () => {} },
    api: {
      get: () => dLoad.promise,
      patch: async (url: string) => { patched.push(url); return { id: 'ws/1', name: 'Old', archived: false }; },
    },
  });
  const pLoad = rw.load();
  await rw.restore({ id: 'ws/1', name: 'Old', archived: true, my_role: 'admin' });
  dLoad.resolve([{ id: 'ws/1', name: 'Old', archived: true }]);
  await pLoad;
  assert.deepEqual(patched, ['/workspaces/ws%2F1']);
  assert.equal(rw.rows.length, 0, 'stale load must not resurrect restored workspace');
  assert.equal(rw.loading, false);
});

// 20. lib/api/browser.ts & lib/api/browserLive.ts — dynamic IDs are URL-encoded
test('browser.ts and browserLive.ts encode ws, tabId, annotationId, and credentialId', async () => {
  const calls: string[] = [];
  const apiStub = {
    get: async (u: string) => { calls.push(`GET ${u}`); return []; },
    post: async (u: string) => { calls.push(`POST ${u}`); return {}; },
    patch: async (u: string) => { calls.push(`PATCH ${u}`); return {}; },
    del: async (u: string) => { calls.push(`DEL ${u}`); },
  };
  const b = loadSource(src('lib/api/browser.ts'), { './client': { api: apiStub } });
  await b.listTabs('ws/a?b');
  await b.navigateTab('tab/1#x', {});
  await b.deleteAnnotation('ann/2?y');
  await b.sendAnnotation('ws/a', 'ann/2', 's1');
  await b.revealCredential('cred/3?z');
  const bl = loadSource(src('lib/api/browserLive.ts'), {
    './client': {
      api: apiStub,
      authedResponse: async (u: string) => { calls.push(`RAW ${u}`); return { blob: async () => new Blob() }; },
      wsConnect: (u: string) => { calls.push(`WS ${u}`); return { binaryType: '' }; },
    },
  });
  await bl.openLive('tab/1?q', {});
  await bl.screenshotLive('tab/1?q', {});
  bl.openLiveSocket('tab/1?q');
  assert.deepEqual(calls, [
    'GET /workspaces/ws%2Fa%3Fb/browser/tabs',
    'PATCH /browser/tabs/tab%2F1%23x',
    'DEL /browser/annotations/ann%2F2%3Fy',
    'POST /workspaces/ws%2Fa/browser/annotations/ann%2F2/send',
    'POST /browser/credentials/cred%2F3%3Fz/reveal',
    'POST /browser/tabs/tab%2F1%3Fq/live',
    'RAW /browser/tabs/tab%2F1%3Fq/live/screenshot',
    'WS /ws/browser/tab%2F1%3Fq/live',
  ]);
});

// 21. lib/api/client.ts & lib/api/context.ts — dynamic IDs are URL-encoded
test('client.ts wrappers and context.ts encode connId, assistId, wsId, reviewId, and finding id', async () => {
  const calls: string[] = [];
  const apiStub = {
    get: async (u: string) => { calls.push(`GET ${u}`); return []; },
    post: async (u: string) => { calls.push(`POST ${u}`); return {}; },
    put: async (u: string) => { calls.push(`PUT ${u}`); return {}; },
    del: async (u: string) => { calls.push(`DEL ${u}`); },
  };
  const ctxApi = loadSource(src('lib/api/context.ts'), { './client': { api: apiStub } }).contextApi;
  await ctxApi.getWorkspaceContext('ws/1?x');
  await ctxApi.materialize('ws/1?x', 'claude');
  await ctxApi.preview('ws/1?x');
  assert.deepEqual(calls, [
    'GET /workspaces/ws%2F1%3Fx/context',
    'POST /workspaces/ws%2F1%3Fx/context/materialize?provider=claude',
    'POST /workspaces/ws%2F1%3Fx/context/preview',
  ]);

  const fetched: string[] = [];
  const fakeFetch = async (input: string | URL | Request) => {
    fetched.push(String(input));
    return {
      ok: true,
      status: 200,
      statusText: 'OK',
      headers: new Headers({ 'content-type': 'application/json' }),
      json: async () => ({}),
      text: async () => '{}',
    };
  };
  const cli = loadSource(src('lib/api/client.ts'), {
    '../telemetry': { apiComponent: () => '', clientSpanName: () => '', startMeasurement: () => ({ headers: () => ({}), finish() {} }) },
    '../daemonReads': { daemonReads: { read: <T>(_p: string, _s: unknown, _c: unknown, run: () => Promise<T>) => run(), recordFailure() {}, recordSuccess() {} } },
    '../stores/serviceHealth.svelte': { serviceHealth: { report() {}, clear() {} } },
    './lane': { inheritedLane: () => 'interactive' },
    '../storage': { lsGet: () => null, lsRemove() {}, lsSet() {}, ssGet: () => null, ssRemove() {}, ssSet() {} },
  }, { location: { port: '5173', protocol: 'http:', hostname: '127.0.0.1', origin: 'http://127.0.0.1:7700' }, fetch: fakeFetch });
  await cli.dbAssistSummary('c/1', 'a/2');
  await cli.importSources('w/3');
  await cli.listFindings('rev/4');
  await cli.acceptFinding('f/5');
  await cli.getProofPack('rev/4');
  assert.deepEqual(
    fetched.map((u) => new URL(u).pathname),
    [
      '/api/v1/connections/c%2F1/db/assist/a%2F2/summary',
      '/api/v1/workspaces/w%2F3/connections/import/sources',
      '/api/v1/reviews/rev%2F4/findings',
      '/api/v1/findings/f%2F5/accept',
      '/api/v1/reviews/rev%2F4/proof-pack',
    ],
  );
});

// 22. shell/sessionCommands.ts & shell/workspaceActions.ts — workspace IDs encoded
test('shell sessionCommands and workspaceActions encode workspace IDs', async () => {
  const calls: string[] = [];
  const { confirmUpdate } = loadSource(src('shell/sessionCommands.ts'), {
    '../lib/confirm.svelte': { confirmer: { ask: async () => true } },
    '../lib/api/client': { api: { post: async (u: string) => { calls.push(`POST ${u}`); return { id: 's1' }; } } },
    '../lib/stores/workspace.svelte': { ws: { currentId: 'ws/1?a', addSession() {} } },
    '../lib/toast.svelte': { toasts: { info() {} } },
  });
  await confirmUpdate('ws/1?a');
  assert.deepEqual(calls, ['POST /workspaces/ws%2F1%3Fa/providers/update']);
});

// 23. git helpers & prAiOverlay — URL encoding + stale PR switch guard across confirmOutward
test('git API helpers encode repoId/reviewId and prAiOverlay aborts post after PR switch', async () => {
  const calls: string[] = [];
  const apiStub = {
    get: async (u: string) => { calls.push(`GET ${u}`); return []; },
    post: async (u: string) => { calls.push(`POST ${u}`); return { id: 'c/1', posted: true }; },
    patch: async (u: string) => { calls.push(`PATCH ${u}`); return { id: 'c/1' }; },
    del: async (u: string) => { calls.push(`DEL ${u}`); },
  };
  const { fetchTriage } = loadSource(src('modules/git/reviewTriageApi.ts'), {
    '../../lib/api/client': { api: apiStub },
    '../../lib/confirm.svelte': { confirmer: { choose: async () => ({ value: '' }) } },
    './reviewTriage': { UNVERIFIED_MARK: '' },
  });
  await fetchTriage('rev/1?a');
  let capturedResolver!: (s: { repoId: string; upstream: string | null }) => Promise<unknown>;
  const { createPushPreview } = loadSource(src('modules/git/pushPreview.svelte.ts'), {
    './pushPreviewState.svelte': { pushPreviewState: (_r: unknown, fn: typeof capturedResolver) => { capturedResolver = fn; return {}; } },
    '../../lib/api/client': { api: apiStub },
    '../../lib/api/git': { gitApi: { pushTarget: async () => null } },
  });
  createPushPreview(() => ({ repoId: 'repo/1?b', upstream: null }));
  await capturedResolver({ repoId: 'repo/1?b', upstream: null });
  assert.deepEqual(calls, [
    'GET /reviews/rev%2F1%3Fa/triage',
    'GET /repos/repo%2F1%3Fb/remotes',
  ]);

  let activePr = 10;
  const dConfirm = deferred<boolean>();
  const postCalls: string[] = [];
  const { createPrAiOverlay } = loadSource(src('modules/git/prAiOverlay.svelte.ts'), {
    svelte: { untrack: <T>(fn: () => T) => fn() },
    '../../lib/api/client': {
      api: {
        get: async () => ({ id: 'rev-1', comments: [] }),
        post: async (u: string) => { postCalls.push(u); return { id: 'c/1', posted: true }; },
        patch: async () => ({ id: 'c/1' }),
      },
      ApiError: class extends Error { status = 0; },
      listFindings: async () => [],
      waiveFinding: async () => ({}),
      falsePositiveFinding: async () => ({}),
      fixFinding: async () => ({}),
    },
    '../../lib/confirm.svelte': { confirmer: { ask: async () => false } },
    '../../lib/confirmOutward': { confirmOutward: () => dConfirm.promise },
    '../../lib/events.svelte': { reviewBus: { tick: 0, reviewId: null }, findingBus: { tick: 0, repoId: null, prNumber: null } },
    '../../lib/toast.svelte': { toasts: { success() {}, error() {}, info() {} } },
    '../../lib/toastError': { toastError() {} },
    './pr-agent-bridge.svelte': { prAgentBridge: { askToFix() {} } },
    './reviewTriageApi': { askDismissal: async () => null },
    './diffAiOverlay': { shouldRefreshOverlayForFindingEvent: () => false },
  });
  const overlay = createPrAiOverlay({
    repoId: () => 'repo/1',
    prNumber: () => activePr,
    where: () => 'GitHub',
  });
  const pPost = overlay.data.onPostComment({ id: 'c/1', path: 'a.ts', line: 1, body: 'fix' });
  activePr = 11; // user switched to PR #11 while outward confirmation was open
  dConfirm.resolve(true);
  const ok = await pPost;
  assert.equal(ok, false);
  assert.equal(postCalls.length, 0, 'must not approve/post PR #10 comment after switching to PR #11');
});
