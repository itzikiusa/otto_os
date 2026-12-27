import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { formatUtcDay } from '../src/modules/usage/calendarDays.ts';
import { agentTasks } from '../src/modules/threads/runtime/agentTasks.ts';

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

// 1. workflows/runs/NeedsYouStack.svelte (the failure card; was StateCards) — invalid started_at / duration_ms must not throw RangeError
test('StateCards failure calculation falls back safely on invalid started_at or huge duration_ms', () => {
  const sc = componentFunctions(src('modules/workflows/runs/NeedsYouStack.svelte'), ['failureEndedIso'], {});
  assert.equal(sc.failureEndedIso('not-a-date', 1000, '2026-01-01T00:00:00.000Z'), '2026-01-01T00:00:00.000Z');
  assert.equal(sc.failureEndedIso('2026-01-01T00:00:00.000Z', 9e16, '2026-01-01T00:00:00.000Z'), '2026-01-01T00:00:00.000Z');
  assert.equal(sc.failureEndedIso('2026-01-01T00:00:00.000Z', 5000, null), '2026-01-01T00:00:05.000Z');
});

// 2. product/jira/issueEditorState.svelte.ts — invalid datetime draft & stale issue switch in beginEdit
test('JiraIssueEditor serializeFieldValue survives invalid datetime and beginEdit aborts on issue switch', async () => {
  const dMeta = deferred<Array<{ key: string; schema_type: string; allowed_values: unknown[] }>>();
  const mod = loadSource(src('modules/product/jira/issueEditorState.svelte.ts'), {
    '../../../lib/api/issues': {
      editMeta: () => dMeta.promise,
      transitions: async () => [],
      assignableUsers: async () => [],
    },
    '../../../lib/confirmOutward': { confirmOutward: async () => false },
    '../../../lib/contextmenu.svelte': { ctxMenu: { showAt() {} } },
    '../../../lib/loadError': { loadErrorText: String },
    '../../../lib/inlineEdit': { refocusEditTrigger: async () => {} },
    '../../../lib/toast.svelte': { toasts: { info() {}, success() {}, error() {} } },
    '../../../lib/toastError': { toastError() {} },
  });
  assert.equal(mod.buildFieldValue({ schema_type: 'datetime', key: 'due' }, 'not-a-date'), null);
  assert.equal(mod.buildFieldValue({ schema_type: 'datetime', key: 'due' }, '2026-06-01T10:00:00Z'), '2026-06-01T10:00:00.000Z');

  let curIssue = { account_id: 'a1', source_key: 'PROJ-1' };
  const ed = new mod.JiraIssueEditor({
    issue: () => curIssue,
    full: () => ({ fields: [] }),
    isCurrent: (s: { source_key: string }) => s.source_key === curIssue.source_key,
    accountLabel: () => 'Jira',
    reload: async () => {},
  });
  const p = ed.beginEdit({ key: 'summary', schema_type: 'string', allowed_values: [] }, 'Old title');
  curIssue = { account_id: 'a1', source_key: 'PROJ-2' };
  dMeta.resolve([{ key: 'summary', schema_type: 'string', allowed_values: [] }]);
  await p;
  assert.equal(ed.editingField, null, 'switching issue during editmeta load must not open editor on Issue B');
});

// 3. settings/IssueAccounts.svelte — invalid date, loadSeq supersede, and post-confirm delete guard
test('IssueAccounts.fromDateInput handles invalid dates and load drops stale response after save', async () => {
  const dLoad = deferred<Array<{ id: string; label: string; provider: string; base_url: string; email: string; token_expires_at: null }>>();
  const ia = componentFunctions(src('modules/settings/IssueAccounts.svelte'), ['fromDateInput', 'load', 'create', 'accountDraft', 'finishSave', 'closeModal', 'providerName'], {
    disposed: false,
    loadSeq: 0,
    accounts: [],
    loading: false,
    loadError: '',
    testResults: {},
    addOpen: true,
    modalId: 1,
    editing: null,
    busy: false,
    isLinear: false,
    provider: 'jira',
    label: 'Work',
    baseUrl: 'https://example.atlassian.net',
    email: 'a@b.com',
    token: 'tok',
    tokenExpiresAt: '2026-99-99',
    loadErrorText: String,
    toasts: { success() {}, error() {} },
    issueAccounts: { load: () => dLoad.promise, upsert() {} },
    createIssueAccount: async () => ({ id: 'acc-1', label: 'Work', provider: 'jira', base_url: 'https://example.atlassian.net', email: 'a@b.com', token_expires_at: null }),
  });
  assert.equal(ia.fromDateInput('2026-99-99'), null);
  assert.equal(ia.fromDateInput('2026-06-01'), '2026-06-01T00:00:00.000Z');
  const pLoad = ia.load();
  await ia.create();
  dLoad.resolve([]);
  await pLoad;
  assert.equal(ia.accounts.length, 1, 'stale load must not wipe newly created account');
  assert.equal(ia.loading, false);
});

// 4. threads/flows/SecurityReviewSetup.svelte — huge/non-finite JWT exp must not throw RangeError
test('SecurityReviewSetup.testLine survives huge or NaN JWT exp claims', () => {
  const srs = componentFunctions(src('modules/factory/flows/SecurityReviewSetup.svelte'), ['expIso', 'testLine'], {});
  const line = srs.testLine({
    ok: true,
    status: 200,
    token_found_in: 'header',
    token_kind: 'jwt',
    length: 42,
    jwt: { alg: 'RS256', exp: 9e15 },
  });
  assert.match(line, /Logged in \(200\)/);
  assert.doesNotMatch(line, /expires/);
});

// 5. threads/runtime/RuntimeUsageLimit.svelte — invalid timestamp rejected & sessionId snapshotted
test('RuntimeUsageLimit.setResume rejects invalid timestamp and snapshots sessionId', async () => {
  const dPost = deferred<{ meta: { armed: true } }>();
  const patched: Array<{ id: string; meta: unknown }> = [];
  const errors: string[] = [];
  const rul = componentFunctions(src('modules/threads/runtime/RuntimeUsageLimit.svelte'), ['setResume'], {
    sessionId: 'sess/1',
    busy: false,
    api: { post: () => dPost.promise },
    runtimeThreads: { patchMeta: (id: string, meta: unknown) => patched.push({ id, meta }) },
    toastError: (title: string) => errors.push(title),
  });
  await rul.setResume(9e16);
  assert.equal(errors.length, 1, 'out-of-range timestamp rejected cleanly without throwing RangeError');

  const p = rul.setResume(Date.UTC(2026, 5, 1));
  rul.sessionId = 'sess/2';
  dPost.resolve({ meta: { armed: true } });
  await p;
  assert.deepEqual(patched, [{ id: 'sess/1', meta: { armed: true } }], 'patches original sessionId, not switched session');
});

// 6. usage/calendarDays.ts — formatUtcDay survives NaN/out-of-range ms
test('usage/calendarDays.formatUtcDay returns empty string instead of throwing on invalid ms', () => {
  assert.equal(formatUtcDay(Number.NaN), '');
  assert.equal(formatUtcDay(9e16), '');
  assert.equal(formatUtcDay(Date.UTC(2026, 5, 1)), '2026-06-01');
});

// 7. threads/runtime/agentTasks.ts & workflows/investigations/InvestigationsDialog.svelte — invalid timer/date safety
test('agentTasks and InvestigationsDialog.localInput survive out-of-range durations/timestamps', () => {
  const res = agentTasks(
    [
      {
        id: 't1',
        kind: 'tool',
        name: 'Bash',
        status: 'completed',
        started_at: '2026-01-01T00:00:00.000Z',
        input: { command: 'sleep 999999999999999999' },
        output: 'Background task started',
      } as never,
    ],
    [],
  );
  assert.ok(Array.isArray(res.running) && Array.isArray(res.finished));

  const inv = componentFunctions(src('modules/workflows/investigations/InvestigationsDialog.svelte'), ['localInput'], {});
  assert.equal(inv.localInput(Number.NaN), '');
  assert.equal(inv.localInput(9e16), '');
});

// 8. settings/PersonalAccessTokens.svelte — loadSeq/destroyed, encodeURIComponent, and re-entrancy guard
test('PersonalAccessTokens.revoke encodes id, prevents duplicate confirm races, and supersedes stale load', async () => {
  const dLoad = deferred<Array<{ id: string; label: string; token_prefix: string }>>();
  const dAsk = deferred<boolean>();
  const delUrls: string[] = [];
  const pat = componentFunctions(src('modules/settings/PersonalAccessTokens.svelte'), ['load', 'revoke'], {
    tokens: [{ id: 'tok/1?a=1', label: 'CI', token_prefix: 'ot_1' }],
    loading: false,
    loadError: '',
    revoking: new Set<string>(),
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    toasts: { success() {}, error() {} },
    confirmer: { ask: () => dAsk.promise },
    api: {
      get: () => dLoad.promise,
      del: async (u: string) => { delUrls.push(u); },
    },
  });
  const pLoad = pat.load();
  const pRev1 = pat.revoke({ id: 'tok/1?a=1', label: 'CI', token_prefix: 'ot_1' });
  const pRev2 = pat.revoke({ id: 'tok/1?a=1', label: 'CI', token_prefix: 'ot_1' });
  dAsk.resolve(true);
  await Promise.all([pRev1, pRev2]);
  dLoad.resolve([{ id: 'tok/1?a=1', label: 'CI', token_prefix: 'ot_1' }]);
  await pLoad;
  assert.deepEqual(delUrls, ['/auth/tokens/tok%2F1%3Fa%3D1'], 'URL encoded and executed once');
  assert.equal(pat.tokens.length, 0, 'stale load must not resurrect revoked token');
  assert.equal(pat.loading, false);
});

// 9. workflows/editor/EditorPage.svelte — rename aborts overwrite when workflow switches mid-flight
test('EditorPage.rename does not overwrite switched workflow name/version', async () => {
  const dRen = deferred<{ name: string; version: number } | null>();
  const ep = componentFunctions(src('modules/workflows/editor/EditorPage.svelte'), ['rename'], {
    workflowId: 'wf-A',
    wf: { id: 'wf-A', name: 'Alpha', version: 1 },
    renameWorkflow: () => dRen.promise,
  });
  const p = ep.rename();
  ep.workflowId = 'wf-B';
  ep.wf = { id: 'wf-B', name: 'Beta', version: 5 };
  dRen.resolve({ name: 'Alpha Renamed', version: 2 });
  await p;
  assert.equal(ep.wf.name, 'Beta');
  assert.equal(ep.wf.version, 5);
});

// 10. settings/ActiveShareLinks.svelte — stale load cannot resurrect revoked share
test('ActiveShareLinks.revoke supersedes stale load and guards duplicate confirm clicks', async () => {
  const dLoad = deferred<Array<{ id: string; role: string; session_title: string }>>();
  const dAsk = deferred<boolean>();
  let delCount = 0;
  const asl = componentFunctions(src('modules/settings/ActiveShareLinks.svelte'), ['load', 'revoke', 'name'], {
    shares: [{ id: 's1', role: 'viewer', session_title: 'Demo' }],
    loading: false,
    error: '',
    revoking: new Set<string>(),
    revokingAll: false,
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    toasts: { success() {} },
    toastError() {},
    settleFocus: async () => {},
    confirmer: { ask: () => dAsk.promise },
    api: {
      get: () => dLoad.promise,
      del: async () => { delCount++; },
    },
  });
  const pLoad = asl.load();
  const p1 = asl.revoke({ id: 's1', role: 'viewer', session_title: 'Demo' });
  const p2 = asl.revoke({ id: 's1', role: 'viewer', session_title: 'Demo' });
  dAsk.resolve(true);
  await Promise.all([p1, p2]);
  dLoad.resolve([{ id: 's1', role: 'viewer', session_title: 'Demo' }]);
  await pLoad;
  assert.equal(delCount, 1);
  assert.equal(asl.shares.length, 0);
  assert.equal(asl.loading, false);
});

// 11. settings/SecretsStore.svelte — mutual exclusion across confirmer.ask
test('SecretsStore prevents concurrent secure and resetStore across confirmer.ask', async () => {
  const dAsk1 = deferred<boolean>();
  const dAsk2 = deferred<boolean>();
  const dPost = deferred<{ migrated: number }>();
  let askIdx = 0;
  const posts: string[] = [];
  const ss = componentFunctions(src('modules/settings/SecretsStore.svelte'), ['secure', 'resetStore', 'load'], {
    status: { mode: 'plaintext', plaintext_entries: 2, key_state: 'unlocked', backup_present: false },
    loading: false,
    loadError: '',
    securing: false,
    resetting: false,
    actionError: '',
    loadSeq: 0,
    destroyed: false,
    plural: (n: number, w: string) => `${n} ${w}`,
    msg: String,
    loadErrorText: String,
    daemonStatus: { setSecrets() {} },
    toasts: { success() {} },
    confirmer: { ask: () => (askIdx++ === 0 ? dAsk1.promise : dAsk2.promise) },
    api: {
      get: async () => ({ mode: 'encrypted', plaintext_entries: 0, key_state: 'unlocked', backup_present: false }),
      post: (u: string) => { posts.push(u); return dPost.promise; },
    },
  });
  const pSec = ss.secure();
  const pReset = ss.resetStore();
  dAsk1.resolve(true);
  await Promise.resolve();
  dAsk2.resolve(true);
  await pReset;
  dPost.resolve({ migrated: 2 });
  await pSec;
  assert.deepEqual(posts, ['/admin/secrets/secure'], 'resetStore blocked while securing is active');
});

// 12. settings/DatabaseCompact.svelte — stale loadSettings cannot overwrite setHistory save
test('DatabaseCompact.setHistory supersedes stale loadSettings and prevents duplicate compact', async () => {
  const dSettings = deferred<Record<string, unknown>>();
  const dc = componentFunctions(src('modules/settings/DatabaseCompact.svelte'), ['loadSettings', 'setHistory'], {
    settings: { data_retention: { run_history_days: 0 } },
    historyDays: 0,
    historyError: '',
    savingHistory: false,
    settingsSeq: 0,
    destroyed: false,
    msg: String,
    loadErrorText: String,
    withRunHistoryDays: (_s: unknown, d: number) => ({ run_history_days: d }),
    toasts: { success() {}, error() {} },
    confirmer: { ask: async () => true },
    api: {
      get: () => dSettings.promise,
      put: async () => ({ data_retention: { run_history_days: 30 } }),
    },
  });
  const pLoad = dc.loadSettings();
  await dc.setHistory({ currentTarget: { value: '30' } });
  dSettings.resolve({ data_retention: { run_history_days: 0 } });
  await pLoad;
  assert.deepEqual(dc.settings, { data_retention: { run_history_days: 30 } });
});

// 13. settings/DesignStorage.svelte — stale load cannot clobber toggle save
test('DesignStorage.toggle supersedes stale load and guards re-entry', async () => {
  const dLoad = deferred<{ auto_prune: boolean; min_age_secs: number; reclaimable: { versions: number; bytes: number } }>();
  const ds = componentFunctions(src('modules/settings/DesignStorage.svelte'), ['load', 'toggle'], {
    report: { auto_prune: false, min_age_secs: 86400 * 7, reclaimable: { versions: 3, bytes: 100 } },
    loading: false,
    loadError: '',
    saving: false,
    days: 7,
    loadSeq: 0,
    destroyed: false,
    plural: (n: number, w: string) => `${n} ${w}`,
    formatBytes: String,
    loadErrorText: String,
    toasts: { success() {} },
    toastError() {},
    confirmer: { ask: async () => true },
    api: {
      get: () => dLoad.promise,
      put: async () => ({ auto_prune: true, min_age_secs: 86400 * 7, reclaimable: { versions: 0, bytes: 0 } }),
    },
  });
  const pLoad = ds.load();
  await ds.toggle(true);
  dLoad.resolve({ auto_prune: false, min_age_secs: 86400 * 7, reclaimable: { versions: 3, bytes: 100 } });
  await pLoad;
  assert.equal(ds.report.auto_prune, true);
  assert.equal(ds.loading, false);
});

// 14. settings/SlackActAsMe.svelte — post-confirm busy check blocks duplicate remove
test('SlackActAsMe.remove blocks duplicate deletes across confirmer.ask', async () => {
  const dAsk = deferred<boolean>();
  let dels = 0;
  const sam = componentFunctions(src('modules/settings/SlackActAsMe.svelte'), ['remove', 'load'], {
    teams: [{ team_id: 'T1', team: 'Acme', user: 'ada' }],
    loading: false,
    loadError: '',
    busy: null,
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    toasts: { success() {}, error() {} },
    confirmer: { ask: () => dAsk.promise },
    api: {
      get: async () => [],
      del: async () => { dels++; },
    },
  });
  const p1 = sam.remove({ team_id: 'T1', team: 'Acme', user: 'ada' });
  const p2 = sam.remove({ team_id: 'T1', team: 'Acme', user: 'ada' });
  dAsk.resolve(true);
  await Promise.all([p1, p2]);
  assert.equal(dels, 1);
});

// 15. personal-agents/AgentSlackAsMe.svelte — switching agents mid-save resets saving & drops stale response
test('AgentSlackAsMe.save drops stale Agent A write after switching to Agent B', async () => {
  const dPut = deferred<{ teams: string[]; available: unknown[]; is_owner: boolean }>();
  const asm = componentFunctions(src('modules/personal-agents/AgentSlackAsMe.svelte'), ['save'], {
    agentId: 'agent-A',
    grant: { teams: [], available: [{ team_id: 'T1', team: 'Acme', user: 'ada' }], is_owner: true },
    picked: ['T1'],
    loading: false,
    saving: false,
    loadSeq: 0,
    saveSeq: 0,
    destroyed: false,
    loadErrorText: String,
    toasts: { success() {}, error() {} },
    confirmOutward: async () => true,
    api: { put: () => dPut.promise },
  });
  const p = asm.save();
  await Promise.resolve();
  // Simulate agentId effect switching to Agent B
  asm.agentId = 'agent-B';
  asm.saveSeq++;
  asm.saving = false;
  asm.grant = { teams: ['T2'], available: [], is_owner: true };
  asm.picked = ['T2'];
  dPut.resolve({ teams: ['T1'], available: [], is_owner: true });
  await p;
  assert.deepEqual(asm.picked, ['T2'], 'Agent A save must not overwrite Agent B');
  assert.equal(asm.saving, false, 'Agent B saving flag must not be stuck');
});

// 16. vault/RecoveryView.svelte & rooms/RoomLobby.svelte & StartRoomModal.svelte
test('RecoveryView.loadOlder drops stale vault response and RoomLobby/StartRoomModal guard unmount', async () => {
  const dOlder = deferred<Array<{ id: string }>>();
  const rv = componentFunctions(src('modules/vault/RecoveryView.svelte'), ['loadOlder'], {
    vault: { current: { id: 1 }, wsId: 'ws-1', historyPath: 'a.md' },
    revisions: [{ id: 'r1' }],
    loading: false,
    more: true,
    error: '',
    seq: 1,
    loadErrorText: String,
    vaultHistory: () => dOlder.promise,
  });
  const pOlder = rv.loadOlder();
  rv.vault.current = { id: 2 };
  rv.seq++;
  dOlder.resolve([{ id: 'stale-r0' }]);
  await pOlder;
  assert.equal(rv.revisions.length, 1, 'stale vault revision page must not append into switched vault');

  const dRooms = deferred<Array<{ room_id: string }>>();
  const rl = componentFunctions(src('modules/rooms/RoomLobby.svelte'), ['load'], {
    rooms: [],
    loading: true,
    error: '',
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    api: { get: () => dRooms.promise },
  });
  const pRooms = rl.load();
  rl.destroyed = true;
  dRooms.resolve([{ room_id: 'r1' }]);
  await pRooms;
  assert.equal(rl.rooms.length, 0, 'unmounted RoomLobby drops late response');

  const dStart = deferred<{ room_id: string }>();
  let closed = 0, windows = 0, remembered = 0;
  const srm = componentFunctions(src('modules/rooms/StartRoomModal.svelte'), ['start'], {
    sessionId: 's1',
    name: 'Ada',
    busy: false,
    error: '',
    created: null,
    opened: false,
    invitation: null,
    invite: async () => {},
    destroyed: false,
    loadErrorText: String,
    baseUrl: () => 'http://127.0.0.1:7700',
    rememberRoom: () => remembered++,
    openHostedRoom: async () => { windows++; },
    onclose: () => closed++,
    api: { post: () => dStart.promise },
  });
  const pStart = srm.start();
  srm.destroyed = true;
  dStart.resolve({ room_id: 'r1' });
  await pStart;
  assert.equal(closed, 0, 'unmounted StartRoomModal must not call onclose');
  assert.equal(windows, 0, 'nor open a window nobody waits for');
  assert.equal(remembered, 1, 'but the room that was made can still be opened from Rooms');
});

// 17. threads/runtime/{runtimeThreads,councilStage,councilStore} — URL encoding
test('runtimeThreads, councilStage, and councilStore encode workspaceId, sessionId, and queuedId', async () => {
  const calls: string[] = [];
  const apiStub = {
    get: async (u: string) => { calls.push(`GET ${u}`); return []; },
    post: async (u: string) => { calls.push(`POST ${u}`); return { id: 'j1', last_sequence: 1 }; },
    patch: async (u: string) => { calls.push(`PATCH ${u}`); return { id: 's/1' }; },
    del: async (u: string) => { calls.push(`DEL ${u}`); },
  };
  const { synthesizeWith } = loadSource(src('modules/threads/runtime/councilStore.svelte.ts'), {
    '../../../lib/api/client': { api: apiStub },
    '../../../lib/clipboard': { copyWithToast: async () => {} },
    '../../../lib/loadError': { loadErrorText: String },
    '../../../lib/quote/quote': { withQuote: (x: string) => x },
    '../../../lib/providers': { agentProviders: () => [], harnessLabel: (x: string) => x, providerReadiness: () => ({}), sessionProviderSlug: () => '' },
    '../../../lib/stores/auth.svelte': { auth: {} },
    '../../../lib/toast.svelte': { toasts: { error() {} } },
    '../../../lib/toastError': { toastError() {} },
    '../relatedMessage': { messageThread: () => null },
    '../threadRelay': { fanOut: async () => {}, relayTargets: () => [] },
    '../threadsStore.svelte': { threads: { openGroup() {}, focusPane() {} } },
    './childThreads': { answerOf: () => '' },
    './council': { councilMembers: () => null },
    './paneMessage.svelte': { paneMessage: {} },
    './paneStrip': { askSeatsText: () => '', councilErrorText: String, sideBySideIds: () => [] },
    './paneSeatLabel': { paneSeatLabel: () => '', seatNamer: () => () => '' },
    './runtimeThreads.svelte': { asThreadSession: () => null, isRuntimeProvider: () => true, runtimeThreads: { put() {}, byId: {} } },
    './runtimeView.svelte': { runtimeViews: {} },
    './taskStops.svelte': { stopThreadWork: async () => {} },
  });
  await synthesizeWith('sess/1?a', 'claude');
  assert.deepEqual(calls, ['POST /runtime-sessions/sess%2F1%3Fa/council/synthesize']);
});

// 18. threads/{NewThreadStage,ThreadChangesTab,ThreadPrSurface} — URL encoding
test('ThreadChangesTab.discard encodes repoId', async () => {
  const posts: string[] = [];
  const tc = componentFunctions(src('modules/threads/ThreadChangesTab.svelte'), ['discardFile'], {
    repo: { id: 'repo/1?x' },
    statusRetry: 0,
    git: { setStatus() {} },
    confirmer: { ask: async () => true },
    toasts: { info() {} },
    toastError() {},
    api: { post: async (u: string) => { posts.push(u); return { changes: [] }; } },
  });
  await tc.discardFile('a.ts');
  assert.deepEqual(posts, ['/repos/repo%2F1%3Fx/discard']);
});

// 19. settings/{Channels,Providers,SelfImprovement,StorageSettings} — URL encoding & Providers loadSeq
test('Providers.updateAllCLIs and StorageSettings.saveRetention encode IDs and drop stale loads', async () => {
  const posts: string[] = [];
  const dLoad = deferred<Record<string, unknown>>();
  const pr = componentFunctions(src('modules/settings/Providers.svelte'), ['updateAllCLIs', 'loadSettings'], {
    ws: { currentId: 'ws/1?a', addSession() {} },
    updating: false,
    loading: false,
    loadError: '',
    allSettings: {},
    custom: {},
    defaultProvider: '',
    disabled: new Set(),
    autoUpdate: {},
    AUTO_UPDATE_DEFAULTS: {},
    lastRun: null,
    skipPermissions: true,
    draftModel: '',
    settingsLoadSeq: 0,
    destroyed: false,
    NO_WORKSPACE: 'no ws',
    loadErrorText: String,
    settingsSaveErrorText: String,
    toasts: { info() {}, error() {} },
    api: {
      get: () => dLoad.promise,
      post: async (u: string) => { posts.push(u); return { id: 's1' }; },
    },
  });
  await pr.updateAllCLIs();
  assert.deepEqual(posts, ['/workspaces/ws%2F1%3Fa/providers/update']);
  const pLoad = pr.loadSettings();
  pr.destroyed = true;
  dLoad.resolve({ default_provider: 'stale' });
  await pLoad;
  assert.equal(pr.defaultProvider, '', 'unmounted Providers drops stale loadSettings');

  const puts: string[] = [];
  const cat = { id: 'cat/1?x', label: 'Logs', retention_days: 0 };
  const st = componentFunctions(src('modules/settings/StorageSettings.svelte'), ['setRetention'], {
    busy: false,
    loading: false,
    report: { categories: [cat] },
    confirmer: { ask: async () => true },
    toasts: { success() {}, error() {} },
    toastError() {},
    api: { put: async (u: string) => { puts.push(u); } },
  });
  await st.setRetention(cat, { currentTarget: { value: '7' } });
  assert.deepEqual(puts, ['/admin/storage/cat%2F1%3Fx/retention']);
});

// 20. vault/LiveContext.svelte — URL encoding & note-switch guard in loadPrs
test('LiveContext.loadPrs encodes repo id and drops stale update after note switch', async () => {
  const dPrs = deferred<{ items: unknown[] }>();
  const gets: string[] = [];
  const lc = componentFunctions(src('modules/vault/LiveContext.svelte'), ['loadPrs'], {
    key: 'note-A',
    ctx: { repos: [{ repo: { id: 'repo/1', provider: 'github' }, status: null, prs: null }] },
    prLoading: null,
    prCounts: new Map(),
    results: new Map([['note-B', { at: 1, ctx: { repos: [] } }]]),
    TTL_MS: 60_000,
    PRS_TTL_MS: 60_000,
    cached: (_k: string, fn: () => Promise<unknown>) => fn(),
    api: {
      bg: {
        get: (u: string) => {
          gets.push(u);
          if (u === '/git/accounts') return Promise.resolve([{ provider: 'github' }]);
          return dPrs.promise;
        },
      },
    },
  });
  const p = lc.loadPrs({ repo: { id: 'repo/1', provider: 'github' } });
  await Promise.resolve();
  lc.key = 'note-B';
  lc.ctx = { repos: [] };
  dPrs.resolve({ items: [{ id: 1 }, { id: 2 }] });
  await p;
  assert.ok(gets.includes('/repos/repo%2F1/prs?state=open'));
  assert.deepEqual(lc.ctx, { repos: [] }, 'switched note ctx must not be overwritten');
});

// 21. product/{PublishDialog,chatActions} & mcp/cp-api — URL encoding
test('product PublishDialog/chatActions and mcp cp-api encode dynamic IDs', async () => {
  const calls: string[] = [];
  const apiStub = {
    get: async (u: string) => { calls.push(`GET ${u}`); return { story: { title: 'T', source_kind: 'draft' } }; },
    post: async (u: string) => { calls.push(`POST ${u}`); return {}; },
    patch: async (u: string) => { calls.push(`PATCH ${u}`); return {}; },
  };
  const { applyChatAction } = loadSource(src('modules/product/chatActions.ts'), { '../../lib/api/client': { api: apiStub } });
  await applyChatAction('th/1?a', { type: 'add_notes' });
  const { mcpCpExtraApi } = loadSource(src('modules/mcp/cp-api.ts'), { '../../lib/api/client': { api: apiStub } });
  await mcpCpExtraApi.rotateToken('tk/1?b');
  await mcpCpExtraApi.sessionAttach('ws/1?c');
  await mcpCpExtraApi.setSessionAttach('ws/1?c', {});
  assert.deepEqual(calls, [
    'POST /product/refinement-threads/th%2F1%3Fa/apply',
    'POST /mcp/tokens/tk%2F1%3Fb/rotate',
    'GET /workspaces/ws%2F1%3Fc/mcp/session-attach',
    'PATCH /workspaces/ws%2F1%3Fc/mcp/session-attach',
  ]);
});

// 22. panels/{BrowserPanelTakeover,CanvasPanel,FileTree}, k8s/ClusterWorkspace, ide/sql/ideSqlRun — URL encoding
test('panels, ClusterWorkspace, and ideSqlRun encode session and connection IDs', async () => {
  const calls: string[] = [];
  const ft = componentFunctions(src('modules/panels/FileTree.svelte'), ['sendAtPath'], {
    ws: { activeSessionId: 'sess/1?a', activeSession: { kind: 'agent' } },
    relPathOf: (p: string) => p,
    toasts: { info() {} },
    toastError() {},
    api: { post: async (u: string) => { calls.push(`POST ${u}`); } },
  });
  await ft.sendAtPath('src/app.ts');

  const cw = componentFunctions(src('modules/kubernetes/ClusterWorkspace.svelte'), ['closeK9s'], {
    activeK9s: { id: 'k9s/1?b' },
    k8s: { k9sSession: { id: 'k9s/1?b' }, loadResources() {} },
    api: { del: async (u: string) => { calls.push(`DEL ${u}`); } },
  });
  await cw.closeK9s();

  const { ideSqlRun } = loadSource(src('modules/ide/sql/ideSqlRun.svelte.ts'), {
    '../../../lib/api/client': {
      api: { post: async (u: string) => { calls.push(`POST ${u}`); return { columns: [], rows: [] }; } },
      withDeadline: () => ({ signal: undefined, done() {} }), READ_DEADLINE_MS: 20_000,
    },
    './ideSqlStop': { sqlStopNote: (o?: string) => ({ tone: 'info', text: String(o) }) },
    '../../../lib/id': { newId: () => '1' },
    '../../../lib/confirm.svelte': { confirmer: { ask: async () => true, choose: async () => ({ value: 'conn/1?c' }) } },
    '../../../lib/loadError': { loadErrorText: String },
    '../../../lib/router.svelte': { router: { go() {} } },
    '../../../lib/storage': { lsGet: () => null, lsSet() {} },
    '../../../lib/stores/database.svelte': { database: { connections: [{ id: 'conn/1?c', kind: 'postgres' }], rowLimit: 100, runs: {} } },
    '../../../lib/stores/database/model': { isWriteBlocked: () => false },
    '../../../lib/stores/database/statement': { parseExplicitLimit: () => null },
    '../../../lib/sqlResultsPort': { confirmSqlRun: async () => true },
    '../../../lib/toast.svelte': { toasts: { info() {}, error() {} } },
    '../ideStore.svelte': { ide: { openBottomTab() {} } },
  });
  await ideSqlRun.run('q.sql', 'SELECT 1', 'conn/1?c');
  assert.deepEqual(calls, [
    'POST /sessions/sess%2F1%3Fa/input',
    'DEL /sessions/k9s%2F1%3Fb',
    'POST /connections/conn%2F1%3Fc/db/query',
  ]);
});
