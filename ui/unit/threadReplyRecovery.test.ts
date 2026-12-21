import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { acknowledgeComposer, canRetryDraft, snapshotDraft } from '../src/lib/stores/runtimeDraftPersistence.ts';
import {
  classifySendFailure,
  evaluatePendingUnknownSubmit,
  reconcileUnknownSend,
  sendFailureMessage,
  type SubmissionReceiptCheck,
} from '../src/lib/threadDelivery.ts';

class FakeApiError extends Error {
  status: number;
  code: string;
  constructor(status: number, message: string, code = 'invalid') {
    super(message);
    this.status = status;
    this.code = code;
  }
}

const runtime = new URL('../src/modules/threads/runtime/', import.meta.url);
const { restoreOptimisticDraft } = loadSource(new URL('runtimeComposer.ts', runtime), {
  '../../../lib/toastError': {}, '../../../lib/telemetry': {}, './hostCommands': {}, './timeline': {},
  '../../../lib/stores/runtimeDrafts.svelte': {},
});
const flush = () => new Promise(resolve => setImmediate(resolve));

function composer(opts?: {
  error?: Error;
  projection?: { lastSequence: number; items: { id: string; type: string; text?: string; submission_id?: string }[]; queued: { id: string; text: string; submission_id?: string }[] };
  checkSubmissionStatus?: (sessionId: string, submissionId: string) => Promise<SubmissionReceiptCheck | null>;
}) {
  let subSeq = 0;
  const draft = {
    text: 'hello', images: [{ id: 'img-a', name: 'sample', mime: 'image/png', data_base64: 'AA==' }],
    context: [], freshContext: false, pickedMode: null, model: null, effort: null, plan: false, startError: null as string | null, flushSave() {},
  };
  const calls: unknown[] = [];
  const toastsInfo: { title: string; body?: string }[] = [];
  const runtimeThreads = {
    prompt: async (_: string, body: unknown) => { calls.push(body); throw (opts?.error ?? new FakeApiError(409, 'refused', 'conflict')); },
    askChildren: async () => {},
  };
  const runtimeViews = {
    refreshNow: async () => state.p,
  };
  const { askTargets, askFromComposer } = loadSource(new URL('askTargets.svelte.ts', runtime), {
    '../../../lib/api/client': { ApiError: FakeApiError }, '../../../lib/toastError': { toastError() {} },
    './askAgents': {}, './runtimeThreads.svelte': { runtimeThreads },
  });
  let consumed = 0;
  const state = componentFunctions(
    new URL('RuntimeThread.svelte', runtime),
    ['submit', 'send', 'canResend', 'canReconcile', 'reconcileSend', 'clearRestoredCopy', 'applyReconciledDelivery', 'resend', 'reopen', 'resendHistory'],
    {
      draft, ownerId: 'a', p: opts?.projection ?? { lastSequence: 1, items: [], queued: [] },
      runtimeThreads, runtimeViews, runtimeDrafts: { owns: () => true }, failedSend: null, canRetryDraft,
      running: false, closed: false, blocked: null, agentChat: null, canPickAccess: true, askTargets, askFromComposer, snapshotDraft, acknowledgeComposer,
      onExternalContextConsumed: () => consumed++, parseInteractiveSlashInput: () => null, transformOutgoingText: undefined, turn: null,
      assembleComposerMessage: (text: string) => text, restoreOptimisticDraft, toastError() {},
      toasts: { info: (title: string, body?: string) => toastsInfo.push({ title, body }) },
      ApiError: FakeApiError, classifySendFailure, evaluatePendingUnknownSubmit, reconcileUnknownSend, sendFailureMessage,
      newId: () => `sub-${++subSeq}`,
      checkSubmissionStatus: opts?.checkSubmissionStatus ?? (async () => null),
    },
  );
  return { state, draft, calls, askTargets, toastsInfo, consumed: () => consumed };
}

test('retrying a refused prompt twice never multiplies restored attachments or prepends the original twice', async () => {
  const { state, draft, calls } = composer();
  state.submit();
  await flush();
  assert.equal(draft.images.length, 1);
  state.resend();
  await flush();
  assert.equal(calls.length, 2);
  assert.equal(draft.images.length, 1);
  assert.equal(draft.text, 'hello');
});

test('Resend cannot send removed content or override a more recent permission, account or model choice', async () => {
  for (const change of [
    { text: 'edited' }, { images: [] }, { images: [{ name: 'sample', mime: 'image/png', data_base64: 'AQ==' }] },
    { context: [] }, { context: [{ id: 'thread:b', kind: 'diff', label: 'Thread', text: 'edited' }] },
    { pickedMode: 'approval-required' }, { provider: 'claude' }, { accountId: 'personal' }, { model: 'alternate' },
    { effort: 'high' }, { restoringTurn: true }, { pendingAttachments: 1 }, { freshContext: true }, { plan: true },
  ]) {
    const { state, draft, calls } = composer();
    Object.assign(draft, { context: [{ id: 'thread:b', kind: 'diff', label: 'Thread', text: 'original' }], pickedMode: 'full-access' });
    state.submit();
    await flush();
    Object.assign(draft, change);
    state.resend();
    await flush();
    assert.equal(calls.length, 1, JSON.stringify(change));
  }
});

test('successful Resend clears restored content once and keeps identical images pasted during retry', async () => {
  const { state, draft } = composer();
  state.submit();
  await flush();
  state.runtimeThreads.prompt = async () => ({ sequence: 5 });
  state.resend();
  draft.images.push({ id: 'img-b', name: 'sample', mime: 'image/png', data_base64: 'AA==' });
  await flush();
  assert.equal(draft.text, '');
  assert.equal(draft.images.length, 1);
});

test('delegating from an embedded composer keeps external context through refusal until success', async () => {
  const { state, draft, askTargets, consumed } = composer();
  state.hasExternalContext = true;
  askTargets.byThread.a = [{ provider: 'codex' }];
  draft.images[0].mime = 'application/pdf';
  state.submit();
  await flush();
  assert.equal(consumed(), 0);
  draft.images = [];
  state.submit();
  await flush();
  assert.equal(consumed(), 1);
});

test('typing while the original send fails does not duplicate the prompt on the next refusal', async () => {
  const { state, draft } = composer();
  state.submit();
  draft.text = 'next';
  await flush();
  assert.equal(draft.text, 'hello\nnext');
  state.resend();
  await flush();
  assert.equal(draft.text, 'hello\nnext');
});

test('Send again from history leaves an independent draft with matching text and files alone', async () => {
  const { state, draft } = composer();
  state.runtimeThreads.prompt = async () => ({ sequence: 5 });
  await state.send('hello', undefined, snapshotDraft(draft), false, 'history');
  assert.equal(draft.text, 'hello');
  assert.equal(draft.images.length, 1);
});

test('a delegation acknowledgement cannot remove newer host context', async () => {
  const { state, askTargets, consumed } = composer();
  state.hasExternalContext = true;
  let context = 'before';
  state.transformOutgoingText = (text: string) => context + text;
  askTargets.byThread.a = [{ provider: 'codex' }];
  state.submit();
  context = 'after';
  await flush();
  assert.equal(consumed(), 0);
});

test('a direct reply acknowledgement cannot remove newer host context', async () => {
  const { state, consumed } = composer();
  state.hasExternalContext = true;
  let context = 'before';
  state.transformOutgoingText = (text: string) => context + text;
  state.runtimeThreads.prompt = async () => ({ sequence: 9 });
  state.submit();
  context = 'after';
  await flush();
  assert.equal(consumed(), 0);
});

test('Send again uses the original IDE envelope without appending or consuming unrelated chips', async () => {
  const { state, draft, calls, consumed } = composer();
  state.transformOutgoingText = (text: string) => 'new chip + ' + text;
  state.runtimeThreads.prompt = async (_: string, body: unknown) => { calls.push(body); return { sequence: 9 }; };
  await state.send('original envelope', undefined, snapshotDraft(draft), false, 'history');
  assert.equal((calls[0] as { text: string }).text, 'original envelope');
  assert.equal(consumed(), 0);
});

test('Resend stays available only while an IDE prompt still includes exactly the submitted context', async () => {
  const { state, calls, consumed } = composer();
  state.hasExternalContext = true;
  let context = 'original ';
  state.transformOutgoingText = (text: string) => context + text;
  state.submit();
  await flush();
  assert.equal(state.canResend(state.failedSend), true);
  state.runtimeThreads.prompt = async (_: string, body: unknown) => { calls.push(body); return { sequence: 9 }; };
  for (const changed of ['new ', '']) {
    context = changed;
    state.hasExternalContext = !!changed;
    assert.equal(state.canResend(state.failedSend), false);
    state.resend();
    await flush();
    assert.equal(calls.length, 1);
  }
  state.submit();
  await flush();
  assert.equal((calls[1] as { text: string }).text, 'hello');
  assert.equal(consumed(), 0);
});

test('a new IDE chip cannot be silently omitted by retrying a failed plain send', async () => {
  const { state, calls } = composer();
  state.submit();
  await flush();
  state.hasExternalContext = true;
  state.transformOutgoingText = (text: string) => 'selection ' + text;
  state.resend();
  await flush();
  assert.equal(calls.length, 1);
  state.submit();
  await flush();
  assert.equal((calls[1] as { text: string }).text, 'selection hello');
});

test('an unchanged IDE envelope can be resent and is consumed only on acceptance', async () => {
  const { state, calls, consumed } = composer();
  state.hasExternalContext = true;
  state.transformOutgoingText = (text: string) => 'selection ' + text;
  state.submit();
  await flush();
  state.runtimeThreads.prompt = async (_: string, body: unknown) => { calls.push(body); return { sequence: 9 }; };
  state.resend();
  await flush();
  assert.equal((calls[1] as { text: string }).text, 'selection hello');
  assert.equal(consumed(), 1);
});

test('Send again keeps a failed Plan turn restricted, including a refusal, independently of other composer content', async () => {
  for (const [turnPlan, draftPlan] of [[true, false], [false, true], [false, false]]) {
    const { state, draft, calls } = composer();
    draft.plan = draftPlan;
    const { buildFailedTurnResendDraft } = loadSource(new URL('runtimeRetryRestore.ts', runtime), {
      '../../../lib/api/client': {}, '../../../lib/stores/runtimeDraftPersistence': { snapshotDraft },
      '../../../lib/stores/runtimeDrafts.svelte': {}, '../../../lib/toastError': {},
      './runtimeComposer': { hydrateRetryAttachments: async () => [] },
    });
    Object.assign(state, { sessionId: 'a', needsRevive: false, turn: { input: { plan: turnPlan } }, buildFailedTurnResendDraft });
    await state.resendHistory('earlier');
    assert.equal(state.canResend(state.failedSend), true);
    state.resend();
    await flush();
    assert.deepEqual(calls.map(call => !!(call as { plan?: boolean }).plan), [turnPlan || draftPlan, turnPlan || draftPlan]);
    assert.equal(draft.text, 'hello');
    assert.equal(draft.images.length, 1);
    assert.equal(draft.plan, draftPlan);
  }
});

test('switching IDE context during Revive cannot redirect the queued submission to the new context', async () => {
  const { state, calls, consumed } = composer();
  state.hasExternalContext = state.closed = state.needsRevive = true;
  state.runtimeThreads.reopen = async () => {};
  let context = 'original ';
  state.transformOutgoingText = (text: string) => context + text;
  state.runtimeThreads.prompt = async (_: string, body: unknown) => { calls.push(body); return { sequence: 9 }; };
  state.submit();
  context = 'new ';
  await flush();
  assert.equal((calls[0] as { text: string }).text, 'original hello');
  assert.equal(consumed(), 0);
});

test('Send again reserves the composer during attachment hydration, including rapid repeat clicks', async () => {
  const { state, calls, draft } = composer();
  state.sessionId = 'a';
  state.needsRevive = false;
  state.buildFailedTurnResendDraft = async () => ({ ...snapshotDraft(draft), text: 'history' });
  state.runtimeThreads.prompt = async (_: string, body: unknown) => { calls.push(body); return { sequence: 9 }; };
  await Promise.all([state.resendHistory('history'), state.resendHistory('history')]);
  assert.equal(calls.length, 1);
  assert.equal(state.draft.sending, false);
  state.buildFailedTurnResendDraft = async () => { throw new Error('unavailable'); };
  await state.resendHistory('history');
  assert.equal(state.draft.sending, false);
});

test('a refused delegation supersedes an old direct-send retry', async () => {
  const { state, calls, draft, askTargets } = composer();
  state.submit();
  await flush();
  assert.ok(state.failedSend);
  draft.text = 'ask someone else';
  draft.images[0].mime = 'application/pdf';
  askTargets.byThread.a = [{ provider: 'codex' }];
  state.submit();
  await flush();
  assert.match(state.draft.startError, /PDF/);
  state.resend();
  await flush();
  assert.equal(calls.length, 1);
  assert.equal(state.failedSend, null);
});

test('Continue with another provider only restores into a still-empty composer', async () => {
  const { draft } = composer();
  draft.text = '';
  const state = componentFunctions(new URL('RuntimeUsageLimit.svelte', runtime), ['continueElsewhere'], {
    sessionId: 'a', draft, provider: 'claude', retryText: 'earlier request', retryPlan: true, retryAttachments: [],
    armSwitch() {}, onfocus() {}, busy: false,
    restoreFailedTurnToDraft: async () => { draft.text = 'earlier request'; },
  });
  await state.continueElsewhere('codex');
  assert.equal(draft.text, '', 'an image-only draft already exists');
  draft.images = [];
  state.draft.context = [{ id: 'diff:1' }];
  await state.continueElsewhere('codex');
  assert.equal(draft.text, '', 'a context-only draft already exists');
  state.draft.context = [];
  state.draft.pendingAttachments = 1;
  await state.continueElsewhere('codex');
  assert.equal(draft.text, '', 'a file is still being read');
  state.draft.pendingAttachments = 0;
  await state.continueElsewhere('codex');
  assert.equal(draft.text, 'earlier request');
});

test('an attachment arriving after Continue with cannot merge an old turn into a newer message', async () => {
  const { draft } = composer();
  draft.text = '';
  draft.images = [];
  const { restoreFailedTurnToDraft } = loadSource(new URL('runtimeRetryRestore.ts', runtime), {
    '../../../lib/api/client': {}, '../../../lib/stores/runtimeDraftPersistence': {},
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { owns: () => true } },
    '../../../lib/toastError': { toastError: () => assert.fail('unexpected restore error') },
    './runtimeComposer': {
      hydrateRetryAttachments: async () => [{ mime: 'image/png', data_base64: 'AA==' }],
      mergeQueuedEdit: (a: string, b: string) => a + b, mergeQueuedAttachments: (_: unknown, b: unknown) => b,
    },
  });
  const state = componentFunctions(new URL('RuntimeUsageLimit.svelte', runtime), ['continueElsewhere'], {
    sessionId: 'a', draft, provider: 'claude', retryText: 'old', retryPlan: true, retryAttachments: [],
    armSwitch(d: {provider: string}, _: string, to: string) { d.provider = to; },
    onfocus() {}, busy: false, restoreFailedTurnToDraft,
  });
  const pending = state.continueElsewhere('codex');
  draft.text = 'new';
  await pending;
  assert.equal(draft.text, 'new');
  assert.equal(draft.images.length, 0);
});

test('a second copy typed while sending survives a successful Resend of the first copy', async () => {
  const { state, draft } = composer();
  state.submit();
  draft.text = 'hello';
  await flush();
  state.runtimeThreads.prompt = async () => ({ sequence: 9 });
  state.resend();
  await flush();
  assert.equal(draft.text, 'hello');
  assert.equal(draft.images.length, 0);
});

test('a refused provider switch cannot replace a newer choice and pair it with the wrong model', async () => {
  const { state } = composer();
  Object.assign(state.draft, { provider: 'codex', model: 'first-model' });
  state.submit();
  Object.assign(state.draft, { provider: 'gemini', model: 'second-model' });
  await flush();
  assert.equal(state.draft.provider, 'gemini');
  assert.equal(state.draft.model, 'second-model');
  assert.equal(state.draft.text, 'hello');
});

test('a refused handoff never joins a newer provider to the previous login or vice versa', async () => {
  for (const choice of [
    { provider: 'gemini', accountId: null },
    { provider: null, accountId: 'work' },
    { provider: null, accountId: '' },
  ]) {
    const { state } = composer();
    Object.assign(state.draft, { provider: 'codex', accountId: 'personal' });
    state.submit();
    Object.assign(state.draft, choice);
    await flush();
    assert.equal(state.draft.provider, choice.provider);
    assert.equal(state.draft.accountId, choice.accountId);
  }
  const { state } = composer();
  Object.assign(state.draft, { provider: 'codex', accountId: 'personal' });
  state.submit();
  await flush();
  assert.equal(state.draft.provider, 'codex');
  assert.equal(state.draft.accountId, 'personal');
});

test('direct and delegated replies wait for every pending file before submitting the composer', async () => {
  const { state, draft, calls, askTargets } = composer();
  const { appendDraftAttachments } = loadSource(new URL('runtimeComposer.ts', runtime), {
    '../../../lib/toastError': {}, '../../../lib/telemetry': {}, './hostCommands': {}, './timeline': {},
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { owns: () => true } },
  }, { btoa });
  let finish!: (bytes: ArrayBuffer) => void;
  const add = (name: string, arrayBuffer: () => Promise<ArrayBuffer>) =>
    appendDraftAttachments('a', draft, [{ name, size: 1, type: 'image/png', arrayBuffer }], () => true);
  const first = add('slow', () => new Promise(resolve => { finish = resolve; }));
  const second = add('fast', async () => new ArrayBuffer(1));
  state.submit();
  assert.equal(calls.length, 0);
  await second;
  let delegated = 0;
  askTargets.byThread.a = [{ provider: 'codex' }];
  state.askFromComposer = () => delegated++;
  state.submit();
  assert.equal(delegated, 0);
  finish(new ArrayBuffer(1));
  await first;
  assert.equal(draft.images.length, 3);
  state.submit();
  assert.equal(delegated, 1);
});

test('Edit on an earlier turn restores one copy while its attachments load and releases after error', async () => {
  const { draft } = composer();
  let reads = 0;
  const { restoreFailedTurnToDraft } = loadSource(new URL('runtimeRetryRestore.ts', runtime), {
    '../../../lib/api/client': {}, '../../../lib/stores/runtimeDraftPersistence': {},
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { owns: () => true } },
    '../../../lib/toastError': { toastError() {} },
    './runtimeComposer': {
      hydrateRetryAttachments: async () => {
        if (++reads === 1) throw new Error('offline');
        return [{ name: 'earlier', mime: 'image/png', data_base64: 'AQ==' }];
      },
      mergeQueuedEdit: (a: string, b: string) => a + '\n' + b,
      mergeQueuedAttachments: (a: unknown[], b: unknown[]) => [...a, ...b],
    },
  });
  const edit = () => restoreFailedTurnToDraft({ sessionId: 'a', draft, plan: true, text: 'earlier', focusComposer() {} });
  await edit();
  assert.equal(draft.plan, false);
  await Promise.all([edit(), edit()]);
  assert.equal(draft.plan, true);
  assert.equal(draft.text, 'hello\nearlier');
  assert.equal(reads, 2);
  assert.equal(draft.images.length, 2);
});

// ── OT-03.01 · Reconcile unknown send outcomes separately from explicit refusals ──

test('OT-03.01 classifySendFailure separates explicit 4xx/policy refusals from transport/timeout unknown outcomes', () => {
  assert.equal(classifySendFailure(new FakeApiError(400, 'invalid body')).kind, 'refused');
  assert.equal(classifySendFailure(new FakeApiError(403, 'policy denied', 'policy')).kind, 'refused');
  assert.equal(classifySendFailure(new FakeApiError(409, 'queue full', 'conflict')).kind, 'refused');
  assert.equal(classifySendFailure(new FakeApiError(413, 'too large')).kind, 'refused');
  assert.equal(classifySendFailure(new FakeApiError(422, 'unprocessable')).kind, 'refused');
  assert.equal(classifySendFailure({ code: 'policy_denied', message: 'blocked' }).kind, 'refused');

  // Unknown outcomes: transport drop, timeout, 408, 5xx, offline
  assert.equal(classifySendFailure(new FakeApiError(0, 'timed out', 'timeout')).kind, 'unknown');
  assert.equal(classifySendFailure(new FakeApiError(408, 'request timeout')).kind, 'unknown');
  assert.equal(classifySendFailure(new FakeApiError(502, 'bad gateway')).kind, 'unknown');
  assert.equal(classifySendFailure(new FakeApiError(503, 'service unavailable')).kind, 'unknown');
  assert.equal(classifySendFailure(new FakeApiError(504, 'gateway timeout')).kind, 'unknown');
  assert.equal(classifySendFailure(new TypeError('Failed to fetch')).kind, 'unknown');
  assert.equal(classifySendFailure(new Error('offline')).kind, 'unknown');
});

test('OT-03.01 unknown transport/timeout outcome blocks blind duplicate resend until reconciled', async () => {
  const { state, draft, calls } = composer({ error: new TypeError('Failed to fetch') });
  state.submit();
  await flush();

  assert.equal(calls.length, 1);
  assert.equal(state.failedSend.outcome, 'unknown');
  assert.equal(state.failedSend.reconciled, 'pending');
  assert.equal(state.canReconcile(state.failedSend), true);
  assert.equal(state.canResend(state.failedSend), false, 'unknown outcome must block blind resend');
  assert.match(draft.startError ?? '', /check status/i);

  // Calling resend directly while unreconciled must NOT fire a duplicate POST
  state.resend();
  await flush();
  assert.equal(calls.length, 1);
});

test('OT-03.01 reconciling an unknown send that actually landed in timeline clears duplicate without resending', async () => {
  const { state, draft, calls, toastsInfo, consumed } = composer({
    error: new FakeApiError(0, 'The Otto daemon didn’t answer in time.', 'timeout'),
  });
  state.hasExternalContext = true;
  state.submit();
  draft.text = 'follow-up typed during timeout';
  await flush();
  assert.equal(draft.text, 'hello\nfollow-up typed during timeout');
  assert.equal(state.failedSend.outcome, 'unknown');
  const sid = state.failedSend.submissionId;
  assert.ok(sid, 'submission must carry a stable submissionId');

  // Server refresh shows the message with matching submission_id arrived in the timeline
  state.runtimeViews.refreshNow = async () => ({
    lastSequence: 12,
    items: [{ id: 'msg-new-1', type: 'user_message', text: 'hello', submission_id: sid }],
    queued: [],
  });
  await state.reconcileSend();

  assert.equal(calls.length, 1, 'must never resend an already-delivered message');
  assert.equal(state.failedSend, null);
  assert.equal(draft.startError, null);
  assert.equal(draft.text, 'follow-up typed during timeout', 'only the restored copy is stripped; newer typing survives');
  assert.equal(draft.images.length, 0);
  assert.equal(consumed(), 1);
  assert.equal(toastsInfo[0]?.title, 'Message already delivered');
});

test('OT-03.01 reconciling an unknown send that landed in queue clears failure without resending', async () => {
  const { state, draft, calls, toastsInfo } = composer({ error: new Error('socket hang up') });
  state.submit();
  await flush();
  const sid = state.failedSend.submissionId;

  state.runtimeViews.refreshNow = async () => ({
    lastSequence: 14,
    items: [],
    queued: [{ id: 'q-new-1', text: 'hello', submission_id: sid }],
  });
  await state.reconcileSend();

  assert.equal(calls.length, 1);
  assert.equal(state.failedSend, null);
  assert.equal(draft.startError, null);
  assert.equal(draft.text, '');
  assert.match(toastsInfo[0]?.body ?? '', /waiting in the queue/i);
});

test('OT-03.01 reconciling ignores older identical messages and safely unlocks Resend when authoritatively confirmed not delivered', async () => {
  const priorProjection = {
    lastSequence: 5,
    items: [{ id: 'msg-old-1', type: 'user_message', text: 'hello' }],
    queued: [],
  };
  const { state, draft, calls } = composer({
    error: new FakeApiError(504, 'gateway timeout'),
    projection: priorProjection,
    checkSubmissionStatus: async (_sid, submissionId) => ({
      submission_id: submissionId,
      status: 'not_found',
      sequence: 5,
    }),
  });
  state.submit();
  await flush();
  assert.equal(state.canResend(state.failedSend), false);
  const originalSid = state.failedSend.submissionId;

  // Daemon refresh + authoritative receipt confirm submission was not delivered
  state.runtimeViews.refreshNow = async () => priorProjection;
  await state.reconcileSend();

  assert.equal(state.failedSend.reconciled, 'not_found');
  assert.equal(state.canReconcile(state.failedSend), false);
  assert.equal(state.canResend(state.failedSend), true, 'confirmed missing send can now be retried safely');
  assert.match(draft.startError ?? '', /wasn’t delivered/i);

  state.runtimeThreads.prompt = async (_: string, body: unknown) => { calls.push(body); return { sequence: 10 }; };
  state.resend();
  await flush();
  assert.equal(calls.length, 2);
  assert.equal((calls[1] as { submission_id?: string }).submission_id, originalSid, 'retry reuses the exact stable submission_id');
  assert.equal(state.failedSend, null);
  assert.equal(draft.text, '');
});

test('OT-03.01 failed reconcile check while still offline keeps unknown outcome and resend blocked', async () => {
  const { state, draft, calls } = composer({ error: new TypeError('Failed to fetch') });
  state.submit();
  await flush();

  state.runtimeViews.refreshNow = async () => null;
  await state.reconcileSend();

  assert.equal(state.failedSend.outcome, 'unknown');
  assert.equal(state.failedSend.reconciled, 'pending');
  assert.equal(state.canResend(state.failedSend), false);
  assert.equal(state.canReconcile(state.failedSend), true);
  assert.match(draft.startError ?? '', /still couldn’t reach/i);
  state.resend();
  await flush();
  assert.equal(calls.length, 1);
});

// ── OT-03.01 Round 2 Regressions ──

test('OT-03.01 Round 2: simultaneous identical prompts with distinct attachments never falsely reconcile or strip A’s unsent attachment', async () => {
  const { state, draft, calls } = composer({ error: new TypeError('Failed to fetch') });
  draft.text = 'Yes';
  draft.images = [{ id: 'att-A', name: 'attachment-a.png', mime: 'image/png', data_base64: 'QQ==' }];

  state.submit();
  await flush();
  assert.equal(calls.length, 1);
  const sidA = state.failedSend.submissionId;
  assert.equal((calls[0] as { submission_id?: string }).submission_id, sidA);

  // Another client submits identical text "Yes" with attachment B (different ID / different submission_id),
  // landing both in timeline and in queue!
  const otherClientProjection = {
    lastSequence: 20,
    items: [{ id: 'msg-client-B', type: 'user_message', text: 'Yes', submission_id: 'sub-client-B' }],
    queued: [{ id: 'q-client-B', text: 'Yes', submission_id: 'sub-client-B-q' }],
  };
  const isoOutcome = reconcileUnknownSend(
    { submissionId: sidA, finalPrompt: 'Yes', baselineUserIds: [], baselineQueueIds: [] },
    otherClientProjection,
  );
  assert.equal(isoOutcome.status, 'pending', 'different submission_id with same text must never return delivered');

  // Even an unattributed identical-text item without submission_id must NOT falsely match A!
  const unattributedOutcome = reconcileUnknownSend(
    { submissionId: sidA, finalPrompt: 'Yes', baselineUserIds: [], baselineQueueIds: [] },
    {
      lastSequence: 21,
      items: [{ id: 'msg-other', type: 'user_message', text: 'Yes' }],
      queued: [{ id: 'q-other', text: 'Yes' }],
    },
  );
  assert.equal(unattributedOutcome.status, 'pending');

  // Reconciling against B's projection keeps A's draft and attachment A intact!
  state.runtimeViews.refreshNow = async () => otherClientProjection;
  await state.reconcileSend();
  assert.ok(state.failedSend, 'A remains unresolved');
  assert.equal(draft.images.length, 1, 'attachment A must NOT be removed on false match');
  assert.equal(draft.images[0].name, 'attachment-a.png');

  // Once A's own submission_id receipt arrives, ONLY A's attachment is consumed once (leaving any newer attachment C intact).
  draft.images = [...draft.images, { id: 'att-C', name: 'attachment-c.png', mime: 'image/png', data_base64: 'Qw==' }];
  state.checkSubmissionStatus = async (_id: string, sid: string) => ({
    submission_id: sid,
    status: 'delivered',
    turn_id: 'turn-A',
    sequence: 22,
  });
  await state.reconcileSend();
  assert.equal(state.failedSend, null);
  assert.equal(draft.images.length, 1, 'only attachment A consumed; newer attachment C preserved');
  assert.equal(draft.images[0].name, 'attachment-c.png');
});

test('OT-03.01 Round 2: Enter/submit on restored draft before delayed receipt AND after stale empty projection never duplicates send', async () => {
  const { state, draft, calls } = composer({ error: new FakeApiError(504, 'gateway timeout') });
  draft.text = 'Deploy release';
  state.submit();
  await flush();
  assert.equal(calls.length, 1);
  assert.equal(state.failedSend.outcome, 'unknown');
  assert.equal(state.failedSend.reconciled, 'pending');
  assert.equal(draft.text, 'Deploy release', 'catch restored the draft');

  // 1. User presses Enter (submit) on the restored copy while Check status is pending & timeline event is delayed!
  //    Server returns a stale empty projection (delayed event not visible yet, no authoritative not_found receipt).
  state.runtimeViews.refreshNow = async () => ({ lastSequence: 1, items: [], queued: [] });
  state.submit();
  await flush();
  assert.equal(calls.length, 1, 'Enter before delayed receipt must NOT fire a duplicate POST');
  assert.ok(state.failedSend, 'failedSend must NOT be cleared by Enter');
  assert.equal(state.failedSend.reconciled, 'pending', 'stale empty projection must NOT falsely unlock retry');

  // 2. User explicitly clicks Check status against the stale empty projection, then presses Enter again!
  await state.reconcileSend();
  assert.equal(state.failedSend.reconciled, 'pending', 'still pending without authoritative not_found receipt');
  assert.equal(state.canResend(state.failedSend), false);
  state.submit();
  await flush();
  assert.equal(calls.length, 1, 'Enter after stale projection must STILL not fire a duplicate POST');

  // 3. Delayed authoritative receipt arrives proving the original submission WAS delivered!
  const originalSid = state.failedSend.submissionId;
  state.checkSubmissionStatus = async () => ({
    submission_id: originalSid,
    status: 'delivered',
    turn_id: 'turn-delayed',
    sequence: 9,
  });
  await state.reconcileSend();
  assert.equal(calls.length, 1, 'delayed receipt resolves cleanly with zero duplicate sends');
  assert.equal(state.failedSend, null);
  assert.equal(draft.text, '');
  assert.equal(draft.images.length, 0);
});
