import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import * as sessionBuckets from '../src/lib/stores/sessionBuckets.ts';
import * as sessionPatch from '../src/lib/stores/sessionPatch.ts';
import * as sessionScope from '../src/lib/stores/sessionScope.ts';
import { TranscriptLifecycle } from '../src/lib/stores/transcriptLifecycle.ts';
import * as transcriptTrim from '../src/lib/stores/transcriptTrim.ts';
import * as paneHeader from '../src/lib/paneHeader.ts';
import * as freshRestart from '../src/lib/freshRestart.ts';

const agent = (file: string) => new URL('../src/modules/agents/' + file, import.meta.url);

function sharing() {
  const removed: string[] = [];
  const s = componentFunctions(agent('ShareModal.svelte'), ['generate', 'loadShares', 'revoke', 'revokeAll', 'removeShare'], {
    removed, shares: [{ id: 'old' }], revokedIds: new Set(), sessionId: 's', sharesLoading: false, sharesError: null,
    revokingAll: false, revoking: {}, generating: false, role: 'viewer', label: '', ttlSecs: 3600,
    recipientEmail: '', TTL_OPTIONS: [], mintedUrl: null, mintedShareId: null, mintedLan: false, mintedRemote: false,
    mintedRole: 'viewer', confirmOutward: async () => true, confirmer: { ask: async () => true },
    toasts: { success() {}, error() {} }, toastError: assert.fail, loadErrorText: String,
    api: { post: async () => ({ url: 'url', info: { id: 'new' } }),
      del: async (path: string) => { removed.push(path.split('/').at(-1)!); } },
  });
  return s;
}

test('share listing and creation reconcile by id in either response order', async () => {
  for (const listFirst of [false, true]) {
    const s = sharing();
    s.shares = [];
    const list = deferred<unknown>(), creation = deferred<unknown>();
    s.api.get = () => list.promise;
    s.api.post = () => creation.promise;
    const load = s.loadShares(), generate = s.generate();
    await Promise.resolve();
    const newShare = { id: 'new' };
    if (listFirst) {
      list.resolve({ shares: [newShare, { id: 'old' }] });
      await load;
    }
    creation.resolve({ url: 'url', info: newShare });
    await generate;
    if (!listFirst) list.resolve({ shares: [{ id: 'old' }] });
    await load;
    assert.deepEqual(Array.from(s.shares, (row: any) => row.id), ['new', 'old']);
  }
});

test('bulk revoke excludes a link created while confirming and keeps its QR code', async () => {
  const s = sharing(), confirm = deferred<boolean>();
  s.confirmer.ask = () => confirm.promise;
  const generation = s.generate();
  const revoking = s.revokeAll();
  await generation;
  confirm.resolve(true);
  await revoking;
  assert.deepEqual(s.removed, ['old']);
  assert.equal(s.mintedUrl, 'url');
});

test('a partially successful revoke all removes the revoked URL even if another delete fails', async () => {
  const s = sharing();
  await s.generate();
  s.api.del = async (path: string) => { if (path.endsWith('/old')) throw Error('offline'); };
  await s.revokeAll();
  assert.equal(s.mintedUrl, null);
  assert.equal(s.mintedShareId, null);
  assert.deepEqual(Array.from(s.shares, (row: any) => row.id), ['old']);
});

test('a single revoke and a simultaneous bulk revoke never delete the same link twice', async () => {
  const s = sharing();
  const pending = deferred<void>();
  s.api.del = () => { s.removed.push('old'); return pending.promise; };
  const single = s.revoke('old');
  await new Promise(r => setTimeout(r, 0));
  const all = s.revokeAll();
  await new Promise(r => setTimeout(r, 0));
  pending.resolve();
  await Promise.all([single, all]);
  assert.deepEqual(s.removed, ['old']);
});

test('clearing a reviewed handover never requests a new automatic summary', async () => {
  const requests: any[] = [];
  const s = componentFunctions(agent('Handover.svelte'), ['primary', 'send', 'buildTarget'], {
    mode: 'new', provider: 'codex', brief: '  ', focus: '', reviewBrief: true, phase: 'review',
    canSubmit: true, busy: false, archiveSource: false, includeGit: true, fast: false, sessionId: 's',
    ws: { addSession() {} }, api: { post: async (_: string, req: any) => { requests.push(req); return {}; } },
    takeoverAccountability: { capture() {} },
    toastError: assert.fail, toasts: { success() {} }, onclose() {},
  });
  await s.primary();
  assert.equal(requests.length, 0);
  s.focus = 'Only this note';
  await s.primary();
  assert.equal(requests[0].brief, 'Only this note');
  assert.equal(requests[0].focus, null);
  s.brief = 'Edited';
  await s.primary();
  assert.equal(requests[1].brief, 'Edited');
  assert.equal(requests[1].focus, 'Only this note');
});

test('a late handover retry response cannot roll a sent delivery back to preparing', async () => {
  const pending = deferred<unknown>();
  const session = { id: 's', title: 'old', meta: { handover: { id: 'first', state: 'failed' } } };
  const s = componentFunctions(agent('HandoverDeliveryPanel.svelte'), ['act'], {
    session, delivery: session.meta.handover, busy: false, readonly: false, ws: { sessions: [session] },
    api: { post: () => pending.promise }, toasts: { success() {} }, toastError: assert.fail,
  });
  const retry = s.act('retry');
  s.ws.sessions = [{ id: 's', title: 'edited', meta: { handover: { id: 'second', state: 'sent' } } }];
  pending.resolve({ id: 's', title: 'old', meta: { handover: { id: 'second', state: 'preparing' } } });
  await retry;
  assert.equal(s.ws.sessions[0].meta.handover.state, 'sent');
  assert.equal(s.ws.sessions[0].title, 'edited');
});

test('a disappeared terminal provider cannot silently shrink the submitted batch', async () => {
  let launches = 0;
  const s = componentFunctions(agent('NewSession.svelte'), ['create', 'retryFailed'], {
    kind: 'terminal', total: 2, chosen: ['claude'], counts: { claude: 1, removed: 1 }, provider: 'claude',
    busy: false, checkingCwd: false, pendingSpawns: [], batchSuccesses: [], batchFailures: [], batchProgress: null,
    providerReadiness: () => ({ available: true }), extraDirs: [], dirDraft: '', cwd: '', title: '', prompt: '',
    scratchMode: false, supportsModel: false, accountIds: {}, networkProfileId: '', browser: false, mcpProfileIds: [],
    ws: { currentId: 'w', createSessionQuiet: async () => { launches++; return { id: 'new' }; }, navigateToSession() {} },
    toasts: { error() {} }, toastError: assert.fail, savePrefs() {}, onclose() {},
  });
  await s.create();
  assert.equal(launches, 0);
});

test.after(() => freshRestart.registerMetaSource(() => null));

function plan(choice: string) {
  const calls: string[] = [];
  const row = { id: 's', provider: 'codex', kind: 'agent', status: 'idle', archived: false, meta: {} };
  const api = { patch: async () => { calls.push('patch'); return row; }, post: async () => { calls.push('restart'); return row; } };
  freshRestart.registerMetaSource(() => ({ provider_resumable: { codex: false } }));
  const { ws } = loadSource(agent('../../lib/stores/workspace.svelte.ts'), {
    '../api/client': { api, getToken: () => 'local' }, '../freshRestart': freshRestart, '../confirm.svelte': { confirmer: { choose: async () => ({ value: choice }) } },
    '../toast.svelte': { toasts: { info() {} } }, '../toastError': {}, '../router.svelte': {}, '../api/workspaces': {},
    './workflowRuns.svelte': {}, '../plural': {}, './ui.svelte': {}, '../win': { winKey: String },
    './splitLayout.svelte': { layout: { panes: [], focusedIndex: 0 } }, './splitLayout': {}, '../desktop': {},
    '../storage': { lsGet: () => null }, './runtimeAttention.svelte': {runtimeFlagged: () => 0}, './sessionScope': sessionScope, './sessionPatch': sessionPatch,
    './sessionBuckets': sessionBuckets, '../lazy-component.svelte': {},
  });
  ws.getSession = () => row;
  const { transcript } = loadSource(agent('../../lib/stores/transcript.svelte.ts'), {
    './transcriptLifecycle': { TranscriptLifecycle }, './transcriptTrim': transcriptTrim, '../paneHeader': paneHeader,
    '../win': { winKey: String }, '../api/client': { api: {} },
  });
  const imports = {
    '../../../lib/stores/workspace.svelte': { ws }, '../../../lib/stores/transcript.svelte': { transcript },
    '../../../lib/providerModels': { formatInteractionModeLabel: String }, '../../../lib/stores/auth.svelte': {},
    '../../../lib/toast.svelte': {}, '../../../lib/toastError': { toastError: assert.fail },
    './api': { submitPrompt: async () => { calls.push('implement'); } },
  };
  const { runApprovedPlanImplementation: implement } = loadSource(agent('conversation/conversationMenu.ts'), imports);
  const { runComposerSlashIntent, patchComposerMode } = loadSource(agent('conversation/composerSlash.ts'), imports);
  const slash = () => runComposerSlashIntent({ kind: 'set-mode', mode: 'plan', prompt: 'check' }, {
    applyModeChange: (mode: string) => patchComposerMode('s', mode),
    sendPrompt: async () => { calls.push('prompt'); return true; },
  });
  return { calls, ws, implement, slash, sending: () => transcript.sending('s') };
}

test('plan prompts and implementation respect cancel, save-only, busy and actual restart', async () => {
  for (const choice of ['cancel', 'save', 'busy', 'restart']) {
    const s = plan(choice);
    if (choice === 'busy') s.ws.statusMap.s = 'working';
    await s.slash();
    await s.implement('s');
    assert.deepEqual(s.calls, choice === 'cancel' ? [] : choice === 'restart'
      ? ['patch', 'restart', 'prompt', 'patch', 'restart', 'implement'] : ['patch', 'patch'], choice);
    assert.equal(s.sending(), false);
    assert.equal(s.ws.pendingModeRestart.has('s'), choice === 'save' || choice === 'busy');
    if (choice === 'save') {
      await s.ws.restartSession('s');
      assert.equal(s.ws.pendingModeRestart.has('s'), false);
    }
  }
});

test('two mounts implementing one plan share a single session write', async () => {
  const s = plan('restart');
  await Promise.all([s.implement('s'), s.implement('s')]);
  assert.deepEqual(s.calls, ['patch', 'restart', 'implement']);
  assert.equal(s.sending(), false);
});

test('an already revoked link cannot return in the delayed create response', async () => {
  const s = sharing();
  const creation = deferred<unknown>();
  s.api.post = () => creation.promise;
  const pending = s.generate();
  await new Promise(r => setTimeout(r, 0));
  s.api.get = async () => ({ shares: [{ id: 'new' }, {id: 'old'}] });
  await s.loadShares();
  await s.revoke('new');
  creation.resolve({ url: 'stale', info: { id: 'new' } });
  await pending;
  assert.equal(s.mintedUrl, null);
  assert.deepEqual(Array.from(s.shares, (row: any) => row.id), ['old']);
});

test('a handover brief generated with stale focus or git settings cannot become the current review', async () => {
  const generation = deferred<unknown>();
  const s = componentFunctions(agent('Handover.svelte'), ['generateBrief'], {
    canSubmit: true, briefLoading: false, includeGit: true, focus: 'old', fast: false, sessionId: 's',
    phase: 'compose', brief: '', briefNote: '', api: { post: () => generation.promise },
    toastError: assert.fail, toasts: { info() {} },
  });
  const pending = s.generateBrief();
  s.includeGit = false;
  s.focus = 'new';
  generation.resolve({ had_context: true, brief: 'old with git' });
  await pending;
  assert.equal(s.phase, 'compose');
  assert.equal(s.brief, '');
  s.api.post = async () => ({ had_context: true, brief: 'new' });
  await s.generateBrief();
  assert.equal(s.phase, 'review');
  assert.equal(s.brief, 'new');
});

test('a failed second generation keeps the previous one-time URL until revoked', async () => {
  const s = sharing();
  await s.generate();
  s.api.post = async () => { throw Error('offline'); };
  s.toastError = () => {};
  await s.generate();
  assert.equal(s.mintedUrl, 'url');
  assert.equal(s.mintedShareId, 'new');
  const reading = deferred<unknown>();
  s.api.get = () => reading.promise;
  const refresh = s.loadShares();
  reading.resolve({ shares: [{ id: 'old' }] });
  await refresh;
  assert.equal(s.mintedUrl, null);
  assert.equal(s.mintedShareId, null);
});
