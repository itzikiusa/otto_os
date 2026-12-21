import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  MachineIdentityMismatchError,
  createPerComputerDiagnosticsStore,
  createRemoteActionGuard,
  createRemoteTransport,
  machineIdentityHeaders,
  verifyReconnectIdentity,
  type MachineIdentity,
} from '../src/lib/remoteComputer.ts';
import { buildRevokeImpactMessage } from '../src/lib/phonePair.ts';
import { questionAnswerError } from '../src/modules/threads/runtime/questions.ts';
import { desktopHandoff, dockHandoff, draftAnswers, mobileApprovalDecision, newlyAccepted, textAnswers } from '../src/modules/threads/runtime/runtimePhoneHandoff.ts';
import { componentFunctions } from './componentFunctions.ts';

function memoryStorage() {
  const map = new Map<string, string>();
  return {
    map,
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => void map.set(k, v),
    removeItem: (k: string) => void map.delete(k),
  };
}

// ── OT-36.04 & OT-36.21: PhoneAccess paired-phone load fetches /phone/identity & /phone/notification-policy ──

test('OT-36.04 & OT-36.21: PhoneAccess.load on a paired phone fetches /phone/identity and /phone/notification-policy', async () => {
  const fetched: string[] = [];
  let hiddenPref = false;
  const c = componentFunctions(
    new URL('../src/modules/settings/PhoneAccess.svelte', import.meta.url),
    ['load'],
    {
      loadSeq: 0,
      destroyed: false,
      loading: true,
      loadError: '',
      devicesLoading: true,
      status: null,
      verifiedIdentity: null,
      hidePromptPreview: false,
      lastServedOrigin: null,
      phoneDevice: {
        isPairedPhone: true,
        ensure: async () => {},
      },
      notificationPreviews: {
        set: (v: boolean) => { hiddenPref = v; },
      },
      api: {
        get: async (path: string) => {
          fetched.push(path);
          if (path === '/phone/identity') {
            return { machine_id: 'mac-studio-prod', origin: 'https://mac-studio.tailnet.ts.net', label: 'Studio Mac' };
          }
          if (path === '/phone/notification-policy') {
            return { policy: { hide_prompt_text: true, show_machine_name: true } };
          }
          throw new Error(`unexpected GET ${path}`);
        },
      },
      phoneApi: { status: async () => { throw new Error('must not call owner-only /phone/status on paired phone'); } },
      loadDevices: async () => { throw new Error('must not call owner-only /phone/devices on paired phone'); },
    },
  );

  await c.load();

  assert.deepEqual(fetched.sort(), ['/phone/identity', '/phone/notification-policy']);
  assert.equal(c.verifiedIdentity?.label, 'Studio Mac');
  assert.equal(c.hidePromptPreview, true);
  assert.equal(hiddenPref, true);
  assert.equal(c.loading, false);
  assert.equal(c.devicesLoading, false);
});

// ── OT-36.06: Hostname change baseline persists ONLY after pairing completes ──

test('OT-36.06: PhoneAccess.acknowledgeHostnameChange preserves old baseline until handlePaired runs', () => {
  const stored = new Map<string, string>([['otto_phone_last_served_origin', 'https://old-mac.tailnet.ts.net']]);
  let reloadedDevices = 0;

  const c = componentFunctions(
    new URL('../src/modules/settings/PhoneAccess.svelte', import.meta.url),
    ['acknowledgeHostnameChange', 'handlePaired'],
    {
      status: { serving: { url: 'https://new-mac.tailnet.ts.net', https: true } },
      hostnameGuide: { changed: true },
      lastServedOrigin: 'https://old-mac.tailnet.ts.net',
      pendingHostnameOrigin: null,
      pairOpen: false,
      lsSet: (k: string, v: string) => void stored.set(k, v),
      loadDevices: async () => { reloadedDevices++; },
    },
  );

  // Starting re-pair opens the modal WITHOUT clobbering the old origin baseline.
  c.acknowledgeHostnameChange();
  assert.equal(c.pairOpen, true);
  assert.equal(c.pendingHostnameOrigin, 'https://new-mac.tailnet.ts.net');
  assert.equal(stored.get('otto_phone_last_served_origin'), 'https://old-mac.tailnet.ts.net');
  assert.equal(c.lastServedOrigin, 'https://old-mac.tailnet.ts.net');

  // Cancelling/closing leaves baseline untouched; approving calls handlePaired() and persists it.
  c.handlePaired();
  assert.equal(stored.get('otto_phone_last_served_origin'), 'https://new-mac.tailnet.ts.net');
  assert.equal(c.lastServedOrigin, 'https://new-mac.tailnet.ts.net');
  assert.equal(c.pendingHostnameOrigin, null);
  assert.equal(reloadedDevices, 1);
});

// ── OT-36.09: Failed revoke-preview shows unavailable warning (null) and offers Retry ──

test('OT-36.09: PhoneAccess.revoke passes null on preview failure and retries before revoking', async () => {
  let previewCalls = 0;
  let chooseMessages: string[] = [];
  let askMessages: string[] = [];
  let revokedIds: string[] = [];

  const c = componentFunctions(
    new URL('../src/modules/settings/PhoneAccess.svelte', import.meta.url),
    ['mark', 'revoke'],
    {
      devices: [{ id: 'dev-1', name: 'Work iPhone' }],
      devicesSeq: 0,
      devicesLoading: false,
      busy: new Set<string>(),
      revokingAll: false,
      destroyed: false,
      buildRevokeImpactMessage,
      api: {
        bg: {
          get: async () => {
            previewCalls++;
            if (previewCalls === 1) throw new Error('network timeout');
            return {
              recently_active: true,
              active_sessions: [{ id: 's1', title: 'Deploy API' }],
              pending_handoffs: [],
            };
          },
        },
      },
      confirmer: {
        choose: async (msg: string) => {
          chooseMessages.push(msg);
          return { value: 'retry' };
        },
        ask: async (msg: string) => {
          askMessages.push(msg);
          return true;
        },
      },
      phoneApi: { revoke: async (id: string) => { revokedIds.push(id); } },
      toasts: { success() {}, error() {} },
      loadErrorText: String,
    },
  );

  await c.revoke({ id: 'dev-1', name: 'Work iPhone' });

  assert.equal(previewCalls, 2, 'must retry revoke-preview when user selects Retry');
  assert.equal(chooseMessages.length, 1);
  assert.match(chooseMessages[0], /Impact preview is unavailable/i, 'must NOT claim zero sessions on failure');
  assert.equal(askMessages.length, 1);
  assert.match(askMessages[0], /Deploy API/, 'retried preview surfaces active sessions');
  assert.deepEqual(revokedIds, ['dev-1']);
});

// ── OT-36.02: Shared RemoteTransport attaches headers, tags WS sends, and blocks across reconnect mismatch ──

test('OT-36.02: createRemoteTransport attaches machine headers, tags WS sends, and blocks on reconnect until reselect', async () => {
  const macA: MachineIdentity = {
    machineId: 'mac-a',
    origin: 'https://mac-a.tailnet.ts.net',
    fingerprint: 'aa'.repeat(32),
    label: 'Studio',
  };
  const macB: MachineIdentity = {
    machineId: 'mac-b',
    origin: 'https://mac-b.tailnet.ts.net',
    fingerprint: 'bb'.repeat(32),
    label: 'Studio',
  };

  const transport = createRemoteTransport(macA);

  // Headers for mutating HTTP call
  assert.deepEqual(transport.headersForMutation(), {
    'X-Otto-Expected-Machine': 'mac-a',
    'X-Otto-Expected-Origin': 'https://mac-a.tailnet.ts.net',
    'X-Otto-Expected-Fingerprint': 'aa'.repeat(32),
  });

  // Tagged WS command
  const wsFrame = transport.prepareWsSend({ type: 'input', data: 'ls\n' });
  assert.deepEqual(wsFrame._target_machine, {
    machine_id: 'mac-a',
    origin: 'https://mac-a.tailnet.ts.net',
    fingerprint: 'aa'.repeat(32),
  });

  // Reconnect onto different machine identity blocks BOTH HTTP and WS until explicit reselect
  const rec = transport.onReconnect(macB);
  assert.equal(rec.switched, true);
  assert.equal(transport.guard.requiresReselection, true);

  assert.throws(() => transport.headersForMutation(), MachineIdentityMismatchError);
  assert.throws(() => transport.prepareWsSend({ type: 'input', data: 'rm -rf' }), MachineIdentityMismatchError);
  await assert.rejects(
    () => transport.dispatchMutation({ id: 'm1', payload: {} }, async () => 'nope'),
    MachineIdentityMismatchError,
  );

  // Explicit user reselection unblocks and tags for macB
  transport.reselect(macB);
  assert.equal(transport.guard.requiresReselection, false);
  assert.equal(transport.headersForMutation()['X-Otto-Expected-Machine'], 'mac-b');
  assert.equal(transport.prepareWsSend({ type: 'input', data: 'pwd\n' })._target_machine.machine_id, 'mac-b');
});

// ── OT-36.25: Per-computer diagnostics merge-on-write across simultaneous windows ──

test('OT-36.25: createPerComputerDiagnosticsStore merges on write so two simultaneous settings windows never overwrite each other', () => {
  const sharedStorage = memoryStorage();
  const winA = createPerComputerDiagnosticsStore('otto.remote.diag', sharedStorage);
  const winB = createPerComputerDiagnosticsStore('otto.remote.diag', sharedStorage);

  winA.record('https://mac-a.example.com', { status: 'ok', note: 'Verified TLS pin' });
  winB.record('https://mac-b.example.com', { status: 'error', lastError: 'Connection refused', reconnectCount: 2 });

  // Both windows see BOTH computers without clobbering!
  const allFromA = winA.all(['https://mac-a.example.com', 'https://mac-b.example.com']);
  assert.equal(allFromA['https://mac-a.example.com']?.status, 'ok');
  assert.equal(allFromA['https://mac-b.example.com']?.status, 'error');
  assert.equal(allFromA['https://mac-b.example.com']?.lastError, 'Connection refused');

  // Clearing Mac A from Window A preserves Mac B written by Window B.
  winA.clear('https://mac-a.example.com');
  assert.equal(winB.get('https://mac-a.example.com').status, 'idle');
  assert.equal(winB.get('https://mac-b.example.com').status, 'error');
});

// ── OT-36 Section 2: RuntimeAttentionDock mobile handoff draft save & approval answer ──

test('OT-36 Section 2: RuntimeAttentionDock saves handoff draft and posts handoff answer with machine headers before approving', async () => {
  const machine: MachineIdentity = {
    machineId: 'mac-studio-1',
    origin: 'https://studio.tailnet.ts.net',
    fingerprint: 'cc'.repeat(32),
    label: 'Studio',
  };
  const guard = createRemoteActionGuard(machine);
  const posts: { path: string; body: Record<string, unknown>; headers: Record<string, string> }[] = [];
  const answered: { id: string; decision: string }[] = [];

  let replay = false;
  const dock = componentFunctions(
    new URL('../src/modules/threads/runtime/RuntimeAttentionDock.svelte', import.meta.url),
    ['saveMobileDraft', 'mobileDecision', 'handleMobileApprove', 'mobileQuestion', 'guardQuestion'],
    {
      actionGuard: guard,
      mobileApprovalDecision, questionAnswerError, textAnswers, decisionKey: 'hnd-99:rev-7',
      draftKey: 'req-42', readyKey: 'req-42', cur: { id: 'req-42' }, disposed: false,
      reconnectEpoch: 0, mobileBusy: false, useMobileCard: true, newlyAccepted,
      phoneHandoff: {
        machineId: 'mac-studio-1',
        workspaceId: 'ws-1',
        entityKind: 'thread',
        entityId: 'session-1',
        revision: 'rev-7',
        handoffId: 'hnd-99',
      },
      phoneDevice: { isPairedPhone: true },
      mobileDrafts: { 'req-42': 'Looks safe after staging check' },
      savedMobileDrafts: {},
      mobileDraftSaving: {},
      mobileDraftNotice: {},
      verifyMobileMachine: async () => machine,
      machineIdentityHeaders,
      authedResponse: async (path: string, init: { body: string; headers: Record<string, string> }) => {
        const body = JSON.parse(init.body);
        posts.push({ path, body, headers: init.headers });
        return { json: async () => ({
          idempotent_replay: replay,
          snapshot: {
            handoff_id: 'hnd-99', route: 'threads/session-1',
            binding: { machine_id: machine.machineId, workspace_id: 'ws-1', entity_kind: 'thread', entity_id: 'session-1', revision: 'rev-7' },
            accepted_answer: { text: body.text, idempotency_key: body.idempotency_key, revision: body.expected_revision },
          },
        }) };
      },
      keyDecision: () => 'accept',
      answer: async (id: string, decision: string) => { answered.push({ id, decision }); },
      loadErrorText: String,
    },
  );

  await dock.saveMobileDraft('req-42', 'Looks safe after staging check');
  assert.equal(posts.length, 1);
  assert.equal(posts[0].path, '/phone/handoffs/hnd-99/draft');
  assert.equal(posts[0].body.text, 'Looks safe after staging check');
  assert.equal(posts[0].body.base_revision, 'rev-7');
  assert.equal(posts[0].headers['X-Otto-Expected-Machine'], 'mac-studio-1');
  assert.equal(dock.mobileDraftSaving['req-42'], false);
  assert.equal(dock.mobileDraftNotice['req-42'], 'Draft saved.');

  await dock.handleMobileApprove(
    { requestId: 'req-42', canRespond: true, options: [{ decision: 'accept', label: 'Allow' }] },
    { idempotencyKey: 'hnd-99:rev-7', note: 'Looks safe after staging check' },
  );
  assert.equal(posts.length, 2);
  assert.equal(posts[1].path, '/phone/handoffs/hnd-99/answer');
  assert.equal(posts[1].body.idempotency_key, 'hnd-99:rev-7');
  assert.equal(posts[1].headers['X-Otto-Expected-Fingerprint'], 'cc'.repeat(32));
  assert.deepEqual(answered, [{ id: 'req-42', decision: 'accept' }]);

  replay = true;
  await dock.handleMobileApprove(
    { requestId: 'req-42', canRespond: true, options: [] },
    { idempotencyKey: 'hnd-99:rev-7', note: 'Looks safe after staging check' },
  );
  assert.equal(answered.length, 1, 'a replay cannot submit another runtime approval');

  replay = false;
  const responses: unknown[][] = [];
  const question = { id: 'req-42', questions: [{ id: 'field-1', kind: 'text' }] };
  Object.assign(dock, {
    question, questionSessionId: 'session-1', isTextOnlyHandoffQuestion: true, onanswered: () => {},
    runtimeThreads: { respondQuestion: async (...args: unknown[]) => { responses.push(args); } },
  });
  await dock.mobileQuestion(question, { idempotencyKey: 'hnd-99:rev-7', note: '  ' });
  assert.equal(responses.length, 0, 'empty notes never become an invented answer');
  await Promise.all([
    dock.mobileQuestion(question, { idempotencyKey: 'hnd-99:rev-7', note: 'My choice' }),
    dock.mobileQuestion(question, { idempotencyKey: 'hnd-99:rev-7', note: 'Competing choice' }),
  ]);
  assert.deepEqual(structuredClone(responses), [['session-1', 'req-42', [{ question_id: 'field-1', type: 'text', text: 'My choice' }]]]);

  const fields = [
    { id: 'name', kind: 'text', required: true },
    { id: 'branch', kind: 'text', required: true },
  ];
  const multi = { ...question, questions: fields };
  dock.question = multi;
  const payload = { idempotencyKey: 'hnd-99:rev-7', note: 'Never copy one note across fields' };
  const previous = posts.length;
  await dock.mobileQuestion(multi, { ...payload, answers: { name: 'otto', branch: '   ' } });
  await dock.mobileQuestion(multi, payload);
  await dock.mobileQuestion(multi, { ...payload, idempotencyKey: 'wrong', answers: { name: 'otto', branch: 'main' } });
  assert.equal(posts.length, previous, 'reject incomplete or stale answers before the handoff write');
  const answers = { name: 'otto', branch: 'main' };
  assert.deepEqual({ ...draftAnswers(JSON.stringify({ answers }), fields) }, answers);
  assert.deepEqual(Object.keys(draftAnswers('Legacy free text', fields)), []);
  await dock.mobileQuestion(multi, { ...payload, answers });
  const typed = [{ question_id: 'name', type: 'text', text: 'otto' }, { question_id: 'branch', type: 'text', text: 'main' }];
  assert.deepEqual(structuredClone(responses[1]), ['session-1', 'req-42', typed]);
  assert.deepEqual(JSON.parse(posts.at(-1)!.body.text as string), { answers: typed });
  replay = true;
  await dock.mobileQuestion(multi, { ...payload, answers });
  assert.equal(responses.length, 2);
  const choice = { ...multi, questions: [{ id: 'pick', required: true, kind: 'single', options: [{ value: 'one' }] }] };
  dock.question = choice;
  const selected = [{ question_id: 'pick', type: 'single', value: 'one' }];
  let submissions = 0;
  const submit = async () => { submissions++; };
  assert.equal(await dock.guardQuestion(choice, selected, submit), false);
  assert.equal(submissions, 0, 'replay cannot submit a choice or open an external URL');
  replay = false;
  assert.equal(await dock.guardQuestion(choice, selected, submit), true);
  assert.equal(submissions, 1);

  let resume!: () => void;
  dock.verifyMobileMachine = () => new Promise(resolve => { resume = () => resolve(machine); });
  const pending = dock.handleMobileApprove(
    { requestId: 'req-42', canRespond: true, options: [] },
    { idempotencyKey: 'hnd-99:rev-7', note: 'Recheck' },
  );
  const before = posts.length;
  dock.cur = { id: 'req-43' };
  dock.draftKey = 'req-43';
  resume();
  await pending;
  assert.equal(posts.length, before, 'no write for a request replaced during identity verification');
  assert.equal(answered.length, 1);
});

test('a phone thread handoff requires its owner, revision and exactly one live pending request', () => {
  const target = {
    machineId: 'mac-1', workspaceId: 'ws-1', entityKind: 'thread' as const,
    entityId: 'session-1', revision: '7', handoffId: 'hnd-99',
  };
  const thread = { id: 'session-1', workspace_id: 'ws-1', created_by: 'owner', last_sequence: 7 };
  const pending = [{ id: 'req-42', status: 'pending' as const, response_capability: { type: 'live' as const } }];
  assert.equal(dockHandoff(target, 'owner', thread, pending, 'req-42'), target);
  assert.equal(dockHandoff(target, 'other', thread, pending, 'req-42'), null);
  assert.equal(dockHandoff(target, 'owner', { ...thread, id: 'session-2' }, pending, 'req-42'), null);
  assert.equal(dockHandoff(target, 'owner', { ...thread, workspace_id: 'ws-2' }, pending, 'req-42'), null);
  assert.equal(dockHandoff(target, 'owner', { ...thread, last_sequence: 8 }, pending, 'req-42'), null);
  assert.equal(dockHandoff(target, 'owner', thread, pending, 'child:other:req-42'), null);
  assert.equal(dockHandoff(target, 'owner', thread, [...pending, { ...pending[0], id: 'req-43' }], 'req-42'), null);
});

test('desktop by-entity lookup revalidates route, entity, revision and workspace before loading a draft', () => {
  const thread = { id: 'T1', workspace_id: 'W1', created_by: 'owner', last_sequence: 7 };
  const snapshot = {
    handoff_id: 'H1', route: 'threads/T1', merged_draft: '', has_divergent_drafts: false, expires_at_ms: Date.now() + 10_000,
    binding: { machine_id: 'mac-1', workspace_id: 'W1', entity_kind: 'thread' as const, entity_id: 'T1', revision: '7' },
  };
  assert.equal(desktopHandoff(snapshot, thread).handoffId, 'H1');
  for (const change of [{ revision: '6' }, { workspace_id: 'W2' }, { entity_id: 'T2' }, { machine_id: '' }]) {
    assert.throws(() => desktopHandoff({ ...snapshot, binding: { ...snapshot.binding, ...change } }, thread));
  }
  assert.throws(() => desktopHandoff({ ...snapshot, route: 'threads/T2' }, thread));
});

test('every provider choice on mobile uses a held, offered decision and rejects fabricated grants', async () => {
  const options = ['accept', 'accept_always', 'accept_for_session', 'decline_always', 'cancel'].map(decision => ({ decision, label: decision }));
  const sent: string[] = [];
  const row = componentFunctions(new URL('../src/modules/threads/runtime/RuntimeApprovalRow.svelte', import.meta.url),
    ['handleMobileApprove', 'respond'], {
      options, mobileApprovalDecision, mobileCard: true, responding: false, draftSaving: false,
      approval: { requestId: 'mcp:1', canRespond: true },
      onMobileApprove: async (payload: { decision: string }) => { sent.push(payload.decision); },
      onrespond: async () => { throw new Error('bypassed hold'); },
    });
  await row.respond('accept_always');
  for (const o of options) await row.handleMobileApprove({ decision: o.decision });
  row.options = options.slice(0, 1);
  await row.handleMobileApprove({ decision: 'accept_always' });
  await row.handleMobileApprove({ decision: 'decline' });
  assert.deepEqual(sent, options.map(o => o.decision));
});

test('unbound mobile Approve and Deny both pause when identity verification fails', async () => {
  for (const action of ['handleMobileApprove', 'handleMobileDeny']) {
    const guard = createRemoteActionGuard();
    const dock = componentFunctions(new URL('../src/modules/threads/runtime/RuntimeAttentionDock.svelte', import.meta.url),
      ['verifyMobileMachine', 'mobileDecision', 'handleMobileApprove', 'handleMobileDeny'], {
        actionGuard: guard, verifyReconnectIdentity, mobileApprovalDecision, keyDecision: () => 'decline',
        decisionKey: 'T1:r', draftKey: 'r', readyKey: 'r', cur: { id: 'r' }, disposed: false, phoneHandoff: null,
        mobileMachineError: '', reconnectEpoch: 0, mobileBusy: false, useMobileCard: true, mobileDraftSaving: {},
        mobileDraftNotice: {}, loadErrorText: String, location: new URL('https://example.invalid'), daemonOrigin: () => '',
        phoneApi: { identity: async () => { throw new Error('Identity unavailable'); } },
        answer: async () => { assert.fail('unverified action'); },
      });
    await dock[action]({ requestId: 'r', options: [], canRespond: true }, { idempotencyKey: 'T1:r', note: '' });
    assert.equal(guard.requiresReselection, true);
    assert.equal(dock.readyKey, '');
    assert.match(dock.mobileMachineError, /Identity unavailable/);
  }
});

test('OT-36.02: verifyReconnectIdentity fails closed on verification error and pauses commands until reselected', async () => {
  const macA: MachineIdentity = {
    machineId: 'mac-a',
    origin: 'https://mac-a.tailnet.ts.net',
    fingerprint: 'aa'.repeat(32),
    label: 'Studio',
  };
  const guard = createRemoteActionGuard(macA);

  await assert.rejects(
    () => verifyReconnectIdentity(guard, async () => { throw new Error('TLS handshake timeout'); }),
    MachineIdentityMismatchError,
  );
  assert.equal(guard.requiresReselection, true, 'verification failure must pause commands');
  assert.match(guard.mismatchWarning ?? '', /verification failed/i);

  await assert.rejects(
    () => guard.dispatch({ id: 'cmd-1', kind: 'api', target: macA, payload: {} }, async () => 'ran'),
    MachineIdentityMismatchError,
  );

  guard.reselectMachine(macA);
  assert.equal(guard.requiresReselection, false);
  const res = await guard.dispatch({ id: 'cmd-2', kind: 'api', target: macA, payload: {} }, async () => 'ok');
  assert.equal(res, 'ok');
});
