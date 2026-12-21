import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  COMPACT_DIFF_MAX_BYTES,
  COMPACT_LOG_MAX_BYTES,
  TRIAGE_BUDGET_BYTES,
  acceptHandoffAnswer,
  continueHandoffUrl,
  createHandoffTask,
  createTransferBudgetTracker,
  detectWeakNetwork,
  formatHandoffDestination,
  loadPairState,
  loadTriagePref,
  packClientTriageBundle,
  parseHandoffFromFragment,
  parsePairHandoff,
  reconcileHandoffReturn,
  resetPairMemory,
  resolveTriageMode,
  saveHandoffDraft,
  savePairState,
  saveTriagePref,
  trimUtf8Bytes,
  utf8ByteLength,
  validateHandoffBinding,
  type HandoffBinding,
  type PairStorage,
  type TriageDecisionItem,
  type TriageHistoryItem,
} from '../src/lib/phonePair.ts';
import {
  MachineIdentityMismatchError,
  REMOTE_AUDIENCES,
  audienceRoutePreview,
  createRemoteActionGuard,
  findDuplicateComputerLabels,
  machineIdentityHeaders,
  machineIdentityKey,
  sameMachineIdentity,
  shortFingerprint,
  tagWsCommand,
  type MachineIdentity,
} from '../src/lib/remoteComputer.ts';
import { componentFunctions } from './componentFunctions.ts';

function fakeStorage(): PairStorage & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    getItem: (k) => data.get(k) ?? null,
    setItem: (k, v) => void data.set(k, v),
    removeItem: (k) => void data.delete(k),
  };
}

// ============================================================================
// OT-36.01 — Maintain a single trustworthy task across phone & desktop handoffs
// ============================================================================

test('OT-36.01: handoff deep-links bind exact (machine_id, workspace_id, entity_kind, entity_id, revision)', () => {
  const binding: HandoffBinding = {
    machineId: 'ts:studio-mac.tail42.ts.net:7700',
    workspaceId: 'ws-payments',
    entityKind: 'thread',
    entityId: 'T-01JXYZ',
    revision: 'turn-42',
    handoffId: 'hnd_01ABC',
  };

  const url = continueHandoffUrl('https://studio-mac.tail42.ts.net/', binding);
  assert.ok(url);
  assert.ok(url.startsWith('https://studio-mac.tail42.ts.net/#/threads/T-01JXYZ?'));

  const parsed = parseHandoffFromFragment(url);
  assert.deepEqual(parsed, { route: 'threads/T-01JXYZ', binding });

  // Pair route with embedded handoff query preserves all 5 coordinates.
  const code = 'a'.repeat(64);
  const pair = parsePairHandoff([
    'pair',
    code,
    'threads',
    'T-01JXYZ?m=ts:studio-mac.tail42.ts.net:7700&w=ws-payments&k=thread&e=T-01JXYZ&r=turn-42&h=hnd_01ABC',
  ]);
  assert.deepEqual(pair, { code, next: 'threads/T-01JXYZ', handoff: binding });

  // Tampered route / entity mismatch is rejected.
  assert.equal(
    parseHandoffFromFragment('#/threads/OTHER?m=mac1&w=ws1&k=thread&e=T-01JXYZ&r=turn-42'),
    null,
  );
  assert.equal(
    validateHandoffBinding({ ...binding, entityId: '../settings' }),
    null,
  );
  assert.equal(
    validateHandoffBinding({ ...binding, revision: '' }),
    null,
  );
});

test('OT-36.01: moving a pending question to mobile, editing desktop draft, and returning preserves both edits and exactly one accepted answer', () => {
  const binding: HandoffBinding = {
    machineId: 'mac-studio-01',
    workspaceId: 'ws-core',
    entityKind: 'approval',
    entityId: 'req-409',
    revision: 'turn-9',
  };

  // 1. Desktop starts handoff with an initial draft.
  let task = createHandoffTask(binding, 'Verify rollback script before approving', 1000);
  assert.equal(task.hasDivergentDrafts, false);
  assert.equal(task.desktopDraft?.text, 'Verify rollback script before approving');

  // 2. Phone edits its draft while desktop also edits its draft.
  task = saveHandoffDraft(task, 'phone', 'Approved from phone after smoke checks', 'turn-9', 2000);
  task = saveHandoffDraft(task, 'desktop', 'Also confirm staging replica lag is zero', 'turn-9', 2500);

  // Both edits are preserved without clobbering either surface.
  assert.equal(task.hasDivergentDrafts, true);
  assert.equal(task.desktopDraft?.text, 'Also confirm staging replica lag is zero');
  assert.equal(task.phoneDraft?.text, 'Approved from phone after smoke checks');
  assert.ok(task.mergedDraft.includes('Also confirm staging replica lag is zero'));
  assert.ok(task.mergedDraft.includes('Approved from phone after smoke checks'));

  // 3. Stale revision answer is refused.
  const stale = acceptHandoffAnswer(task, {
    surface: 'phone',
    text: 'Ship it',
    revision: 'turn-8',
    idempotencyKey: 'k-stale',
  });
  assert.equal(stale.ok, false);
  if (!stale.ok) assert.equal(stale.reason, 'stale_revision');

  // 4. First valid answer is accepted on mobile.
  const first = acceptHandoffAnswer(task, {
    surface: 'phone',
    text: 'Approve migration with zero replica lag check',
    revision: 'turn-9',
    idempotencyKey: 'k-accept-1',
    nowMs: 3000,
  });
  assert.equal(first.ok, true);
  if (!first.ok) throw new Error('expected ok');
  assert.equal(first.idempotentReplay, false);
  task = first.state;

  // 5. Idempotent retry returns the exact same accepted answer.
  const replay = acceptHandoffAnswer(task, {
    surface: 'phone',
    text: 'Approve migration with zero replica lag check',
    revision: 'turn-9',
    idempotencyKey: 'k-accept-1',
  });
  assert.equal(replay.ok, true);
  if (replay.ok) {
    assert.equal(replay.idempotentReplay, true);
    assert.equal(replay.answer.answerId, first.answer.answerId);
  }

  // 6. Competing desktop answer after returning is rejected — strictly ONE accepted answer.
  const second = acceptHandoffAnswer(task, {
    surface: 'desktop',
    text: 'Cancel migration',
    revision: 'turn-9',
    idempotencyKey: 'k-accept-2',
  });
  assert.equal(second.ok, false);
  if (!second.ok) {
    assert.equal(second.reason, 'already_accepted');
    assert.equal(second.existingAnswer?.answerId, first.answer.answerId);
  }

  // 7. Reconciling return to desktop confirms exact task identity and keeps both drafts + single answer.
  const check = reconcileHandoffReturn(task, binding);
  assert.deepEqual(check, {
    sameTask: true,
    machineMismatch: false,
    revisionChanged: false,
    hasDivergentDrafts: true,
  });
  assert.equal(task.desktopDraft?.text, 'Also confirm staging replica lag is zero');
  assert.equal(task.phoneDraft?.text, 'Approved from phone after smoke checks');
  assert.equal(task.acceptedAnswer?.answerId, first.answer.answerId);
});

test('OT-36.01: PairPage approval preserves handoff query parameters on the landing hash', async () => {
  const handoff: HandoffBinding = {
    machineId: 'mac-studio-01',
    workspaceId: 'ws-core',
    entityKind: 'thread',
    entityId: 'T-77',
    revision: 'turn-5',
  };
  let replacedHash = '';
  const st = fakeStorage();
  resetPairMemory();
  savePairState({ code: null, next: 'threads/T-77', pairingId: 'p1', pollSecret: 'sec1', handoff }, st);
  resetPairMemory();
  const loaded = loadPairState(st);
  assert.deepEqual(loaded?.handoff, handoff);

  const ctx = componentFunctions(new URL('../src/modules/phone/PairPage.svelte', import.meta.url), ['poll'], {
    stopped: false,
    pollInFlight: false,
    pollAgain: false,
    pollAbort: null,
    AbortController,
    pollFailures: 0,
    reconnecting: false,
    phase: 'waiting',
    pairState: loaded,
    ApiError: class extends Error {},
    phoneApi: { poll: async () => ({ status: 'approved', token: 'otto_dev_123', next: 'threads/T-77' }) },
    validNext: (r: string | null | undefined) => r ?? null,
    formatHandoffDestination,
    setToken: () => {},
    history: { replaceState: (_s: unknown, _t: string, url: string) => { replacedHash = url; } },
    location: { reload: () => {} },
    clearPollTimer: () => {},
    schedulePoll: () => {},
    persist: () => {},
  });

  await ctx.poll({ force: true });
  const landed = parseHandoffFromFragment(replacedHash);
  assert.deepEqual(landed, { route: 'threads/T-77', binding: handoff });
});

// ============================================================================
// OT-36.02 — Prevent remote actions from crossing machine identities
// ============================================================================

test('OT-36.02: reconnecting to another paired host with matching label keeps pending commands bound to original host and requires reselection', async () => {
  const hostA: MachineIdentity = {
    machineId: 'ts:studio-a.tail42.ts.net:7700',
    origin: 'https://studio-a.tail42.ts.net',
    fingerprint: 'aa'.repeat(32),
    label: 'Studio',
  };
  const hostB: MachineIdentity = {
    machineId: 'ts:studio-b.tail42.ts.net:7700',
    origin: 'https://studio-b.tail42.ts.net',
    fingerprint: 'bb'.repeat(32),
    label: 'Studio', // Identical human label!
  };

  assert.equal(sameMachineIdentity(hostA, hostB), false);
  assert.notEqual(machineIdentityKey(hostA), machineIdentityKey(hostB));
  assert.deepEqual(machineIdentityHeaders(hostA), {
    'X-Otto-Expected-Machine': hostA.machineId,
    'X-Otto-Expected-Origin': hostA.origin,
    'X-Otto-Expected-Fingerprint': hostA.fingerprint,
  });

  const wsFrame = tagWsCommand(hostA, { type: 'input', data: 'rm -rf build\n' });
  assert.equal(wsFrame._target_machine.machine_id, hostA.machineId);
  assert.equal(wsFrame._target_machine.origin, hostA.origin);
  assert.equal(wsFrame._target_machine.fingerprint, hostA.fingerprint);

  const guard = createRemoteActionGuard(hostA);

  // Queue a WS command and start an in-flight REST command on hostA.
  const queued = guard.enqueue({ id: 'cmd-ws-1', kind: 'ws', payload: wsFrame });
  assert.equal(queued.target.machineId, hostA.machineId);

  let inFlightSignal: AbortSignal | undefined;
  let releaseInFlight!: () => void;
  const inFlightPromise = guard.dispatch(
    { id: 'cmd-api-1', kind: 'api', payload: { approve: true } },
    ({ signal, headers }) => {
      inFlightSignal = signal;
      assert.equal(headers['X-Otto-Expected-Machine'], hostA.machineId);
      return new Promise<string>((resolve, reject) => {
        signal.addEventListener('abort', () => reject(signal.reason));
        releaseInFlight = () => resolve('ok');
      });
    },
  );

  // Reconnect lands on hostB which has the EXACT SAME human label "Studio"!
  const rec = guard.onReconnect(hostB);
  assert.equal(rec.switched, true);
  assert.equal(rec.abortedCount, 2);
  assert.ok(rec.warning?.includes('Studio'));
  assert.ok(rec.warning?.includes('reselect'));
  assert.equal(guard.requiresReselection, true);
  assert.equal(inFlightSignal?.aborted, true);

  await assert.rejects(inFlightPromise, (err: unknown) => err instanceof MachineIdentityMismatchError);
  releaseInFlight();

  // Both commands stay recorded as blocked and bound to hostA (never replayed onto hostB).
  assert.equal(guard.pendingCommands.length, 0);
  assert.equal(guard.blockedCommands.length, 2);
  for (const b of guard.blockedCommands) {
    assert.equal(b.status, 'aborted_mismatch');
    assert.equal(b.target.machineId, hostA.machineId);
    assert.equal(b.target.origin, hostA.origin);
  }

  // New actions remain blocked until the user explicitly reselects the target computer.
  assert.throws(
    () => guard.enqueue({ id: 'cmd-after', kind: 'ws', payload: { data: 'ls' } }),
    MachineIdentityMismatchError,
  );

  // Explicit reselection unlocks actions on the confirmed host.
  guard.reselectMachine(hostB);
  assert.equal(guard.requiresReselection, false);
  const after = guard.enqueue({ id: 'cmd-confirmed', kind: 'ws', payload: { data: 'pwd' } });
  assert.equal(after.target.machineId, hostB.machineId);
});

test('OT-36.02: duplicate saved labels are detected and disambiguated with short fingerprints', () => {
  const saved = [
    { origin: 'https://100.64.0.10:7701', fingerprint: 'aa'.repeat(32) },
    { origin: 'https://100.64.0.11:7701', fingerprint: 'bb'.repeat(32) },
    { origin: 'https://100.64.0.12:7701', fingerprint: 'cc'.repeat(32) },
  ];
  const labels = {
    'https://100.64.0.10:7701': 'Studio',
    'https://100.64.0.11:7701': 'studio',
    'https://100.64.0.12:7701': 'Build Mini',
  };
  const dupes = findDuplicateComputerLabels(saved, labels);
  assert.equal(dupes.has('https://100.64.0.10:7701'), true);
  assert.equal(dupes.has('https://100.64.0.11:7701'), true);
  assert.equal(dupes.has('https://100.64.0.12:7701'), false);
  assert.equal(shortFingerprint('ab'.repeat(32)), 'ababab…ababab');
});

// ============================================================================
// OT-36.03 — Weak-network triage usable within a 250 KB transfer budget
// ============================================================================

test('OT-36.03: throttled connection shows pending decision and required evidence within 250 KB before older history', () => {
  assert.equal(detectWeakNetwork({ effectiveType: '3g' }), true);
  assert.equal(detectWeakNetwork({ saveData: true }), true);
  assert.equal(detectWeakNetwork({ downlink: 0.8 }), true);
  assert.equal(detectWeakNetwork({ effectiveType: '4g', downlink: 12, saveData: false }), false);
  assert.equal(resolveTriageMode('auto', { effectiveType: '2g' }), 'compact');
  assert.equal(resolveTriageMode('auto', { effectiveType: '4g', downlink: 20 }), 'full');

  const st = fakeStorage();
  saveTriagePref('compact', st);
  assert.equal(loadTriagePref(st), 'compact');

  const hugeDiff = '+added migration line\n'.repeat(35_000); // ~770 KB
  const hugeLog = '2026-12-20 INFO dry run ok\n'.repeat(20_000); // ~540 KB
  const decision: TriageDecisionItem = {
    id: 'dec-1',
    title: 'Approve database migration',
    prompt: 'Apply 0210_indexes.sql to staging?',
    binding: {
      machineId: 'mac-studio-01',
      workspaceId: 'ws-payments',
      entityKind: 'approval',
      entityId: 'req-7',
      revision: 'rev-3',
    },
    requiredEvidence: [
      {
        kind: 'diff',
        title: '0210_indexes.sql',
        summary: '2 composite indexes',
        excerpt: hugeDiff,
        byteLen: utf8ByteLength(hugeDiff),
        fullBytes: utf8ByteLength(hugeDiff),
        truncated: false,
      },
      {
        kind: 'log',
        title: 'Dry-run output',
        summary: 'All checks passed',
        excerpt: hugeLog,
        byteLen: utf8ByteLength(hugeLog),
        fullBytes: utf8ByteLength(hugeLog),
        truncated: false,
      },
    ],
  };

  const history: TriageHistoryItem[] = Array.from({ length: 60 }, (_, i) => ({
    id: `hist-${i}`,
    summary: `Older turn ${i}`,
    body: 'h'.repeat(4096),
  }));

  const compact = packClientTriageBundle([decision], history, {
    budgetBytes: TRIAGE_BUDGET_BYTES,
    mode: 'compact',
    includeHistory: false,
  });

  const wireBytes = utf8ByteLength(JSON.stringify(compact));
  assert.ok(wireBytes <= TRIAGE_BUDGET_BYTES, `wireBytes=${wireBytes} exceeded 250 KB`);
  assert.equal(compact.transferredBytes, wireBytes);
  assert.equal(compact.decisions.length, 1);
  assert.equal(compact.decisions[0].requiredEvidence.length, 2);
  assert.equal(compact.decisions[0].requiredEvidence[0].truncated, true);
  assert.ok(compact.decisions[0].requiredEvidence[0].byteLen <= COMPACT_DIFF_MAX_BYTES);
  assert.ok(compact.decisions[0].requiredEvidence[1].byteLen <= COMPACT_LOG_MAX_BYTES);
  assert.equal(compact.history.length, 0);
  assert.equal(compact.deferredHistoryCount, 60);
  assert.ok(compact.deferredBytes > 1_000_000);
  assert.equal(compact.canLoadFullDetails, true);

  // TransferBudgetTracker blocks older history in compact mode and unlocks on explicit opt-in.
  const tracker = createTransferBudgetTracker({ budgetBytes: TRIAGE_BUDGET_BYTES, mode: 'compact' });
  assert.equal(tracker.canFetch(10_000, 'decision'), true);
  assert.equal(tracker.canFetch(10_000, 'history'), false);
  assert.equal(tracker.boundFetchParams('history').includeHistory, false);
  const progress = tracker.recordTransfer(wireBytes);
  assert.equal(progress.overBudget, false);

  tracker.optInFullDetails();
  assert.equal(tracker.canFetch(500_000, 'history'), true);
  assert.equal(tracker.boundFetchParams('history').includeHistory, true);

  const full = packClientTriageBundle([decision], history.slice(0, 5), { mode: 'full', includeHistory: true });
  assert.equal(full.decisions[0].requiredEvidence[0].truncated, false);
  assert.equal(full.history.length, 5);
  assert.equal(full.canLoadFullDetails, false);

  // Multibyte UTF-8 safety.
  const text = 'שלום 🚀 בדיקה';
  const trimmed = trimUtf8Bytes(text, 9);
  assert.ok(utf8ByteLength(trimmed.text) <= 9);
  assert.equal(trimmed.truncated, true);
});

// ============================================================================
// OT-36.26 — Route phone pairing, remote Macs & guest links through one audience choice
// ============================================================================

test('OT-36.26: choosing phone, another Mac, and guest previews scope, expiry, revocation, and guest never implies full workspace access', () => {
  assert.deepEqual([...REMOTE_AUDIENCES], ['phone', 'mac', 'guest']);

  const env = {
    status: {
      installed: true,
      logged_in: true,
      magic_dns: true,
      serving: { url: 'https://studio.tail42.ts.net', https: true, port: 443 },
      other_serves: false,
      error: null,
    },
    shareBaseUrl: null,
    hasVerifiedEmailSender: false,
    isPairedPhone: false,
  };

  const phone = audienceRoutePreview('phone', env);
  assert.equal(phone.destinationSection, 'phone-access');
  assert.equal(phone.fullWorkspaceAccess, true);
  assert.ok(phone.expiry.includes('2 minutes'));
  assert.ok(phone.expiry.includes('30 days'));
  assert.ok(phone.revocationPath.includes('Revoke'));
  assert.equal(phone.reachability.tone, 'ok');

  const mac = audienceRoutePreview('mac', env);
  assert.equal(mac.destinationSection, 'remote-computers');
  assert.equal(mac.fullWorkspaceAccess, true);
  assert.ok(mac.scope.includes('isolated'));
  assert.ok(mac.revocationPath.includes('Forget'));

  const guest = audienceRoutePreview('guest', env);
  assert.equal(guest.destinationSection, 'sharing');
  assert.equal(guest.fullWorkspaceAccess, false, 'guest path must NEVER imply full workspace access');
  assert.equal(guest.badgeLabel, 'Single session only');
  assert.ok(/one session/i.test(guest.scope));
  assert.ok(/no workspace/i.test(guest.scope));
  assert.ok(guest.expiry.includes('24 hours'));
  assert.ok(guest.revocationPath.includes('Revoke'));
  // Tailscale-only serving without a public link domain surfaces explicit reachability conflict.
  assert.equal(guest.reachability.tone, 'warn');
  assert.ok(guest.conflicts.some((c) => c.includes('Public link domain')));
  assert.ok(guest.conflicts.some((c) => c.includes('Gmail sender')));

  // Funnel conflict on phone route is surfaced immediately.
  const funnelPhone = audienceRoutePreview('phone', {
    status: {
      installed: true,
      logged_in: true,
      magic_dns: true,
      serving: { url: 'https://studio.tail42.ts.net', https: true, port: 443 },
      other_serves: true,
      error: 'Tailscale Funnel is ON for Otto',
    },
  });
  assert.ok(funnelPhone.conflicts.some((c) => /Funnel/i.test(c)));
  assert.ok(funnelPhone.conflicts.some((c) => /Other Tailscale serve/i.test(c)));
});
