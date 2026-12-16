import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import * as transcriptTrim from '../src/lib/stores/transcriptTrim.ts';
import * as paneHeader from '../src/lib/paneHeader.ts';
import { TranscriptLifecycle } from '../src/lib/stores/transcriptLifecycle.ts';
import { askQuestions } from '../src/modules/agents/conversation/format.ts';

const agent = (file: string) => new URL('../src/modules/agents/' + file, import.meta.url);
const composer = agent('conversation/Composer.svelte');
const enter = { key: 'Enter', preventDefault() {} };

function launchSheet(kind: string) {
  const s = componentFunctions(agent('NewSession.svelte'), ['providerKeys', 'bump', 'selectPrimary'], {
    kind, total: kind === 'terminal' ? 2 : 1, counts: { claude: kind === 'terminal' ? 2 : 1 },
    countsTouched: false, MAX_PER_PROVIDER: 10, provider: 'claude', providers: ['claude', 'codex'],
    model: 'opus', effort: null, providerReadiness: () => ({ available: true }),
    queueMicrotask, cardEls: [], countOf: (p: string): number => s.counts[p] ?? 0,
  });
  return s;
}

test('arrowing over an unselected provider preserves a terminal batch’s primary model', () => {
  const s = launchSheet('terminal');
  let focus = 0;
  s.cardEls[1] = { focus: () => { focus++; } };
  s.queueMicrotask = (f: () => void) => f();
  s.providerKeys({ key: 'ArrowRight', preventDefault() {} }, 'claude');
  assert.equal(focus, 1);
  assert.equal(s.provider, 'claude');
  assert.equal(s.model, 'opus');
});

test('chat provider keys cannot step the hidden batch counters', () => {
  const s = launchSheet('chat');
  s.providerKeys({ key: '+', preventDefault() {} }, 'claude');
  assert.equal(s.counts.claude, 1);
  s.providerKeys({ key: '-', preventDefault() {} }, 'claude');
  assert.equal(s.counts.claude, 1);
});

test('IME compatibility Enter cannot launch or submit a draft', () => {
  const writes: string[] = [];
  const sheet = componentFunctions(agent('NewSession.svelte'), ['onGlobalKeydown'], {
    gridEl: null, confirmer: {}, browsing: null, pickingModel: false, optionsOpen: false, isTouchFirst: () => false,
    busy: false, checkingCwd: false, total: 1, create: () => writes.push('launch'),
  });
  const chat = componentFunctions(composer, ['onKeydown'], {
    emojiEl: null, busy: false, mentionOpen: false, cmdOpen: false, submitOrSlash: () => writes.push('chat'),
  });
  const split = componentFunctions(agent('Splits.svelte'), ['onBroadcastKeydown'], { sendBroadcast: () => writes.push('broadcast') });
  const room = componentFunctions(agent('../rooms/RoomChat.svelte'), ['onDraftKey'], { submit: () => writes.push('room') });
  for (const keyCode of [229, 13]) {
    const event = { ...enter, keyCode, target: { id: 'ns-prompt', contains: () => false } };
    sheet.onGlobalKeydown(event);
    chat.onKeydown(event);
    split.onBroadcastKeydown(event);
    room.onDraftKey({ ...event, ctrlKey: true });
    assert.deepEqual(writes, keyCode === 229 ? [] : ['launch', 'chat', 'broadcast', 'room']);
  }
});

test('broadcast retry cannot expand to unrelated panes when the missed panes disappear', async () => {
  const writes: string[][] = [];
  const s = componentFunctions(agent('Splits.svelte'), ['sendBroadcast'], {
    broadcastText: 'check', broadcastBusy: false, targetWorkspace: 'w',
    failedDraft: 'check', failedTargets: ['b', 'c'], retryMissedTargets: [], broadcastTargets: ['a', 'd'],
    plural: () => '', toasts: { info() {}, warn() {} }, toastError: assert.fail,
    api: { post: async (_: string, req: { session_ids: string[] }) => {
      writes.push([...req.session_ids]); return req;
    } },
  });
  await s.sendBroadcast();
  assert.deepEqual(writes, []);
  s.broadcastTargets = ['a', 'b'];
  s.retryMissedTargets = ['b'];
  await s.sendBroadcast();
  assert.deepEqual(writes, [['b']]);
  assert.deepEqual([...s.failedTargets], ['c']);
  assert.equal(s.broadcastText, 'check');
  s.broadcastTargets = ['a', 'c'];
  s.retryMissedTargets = ['c'];
  await s.sendBroadcast();
  assert.deepEqual(writes, [['b'], ['c']]);
  assert.equal(s.broadcastText, '');
});

const mentions = loadSource(agent('conversation/fileMentions.ts'), { './api': {} });
test('removing a mention preserves longer dotted paths and unrelated indentation', () => {
  const draft = 'Compare @src/a.ts and @src/a.ts.bak.\n    keep  this\n@src/a.ts';
  assert.equal(mentions.removeMentionFromDraft(draft, 'src/a.ts'), 'Compare and @src/a.ts.bak.\n    keep  this\n');
  assert.equal(mentions.removeMentionFromDraft('@a @a now', 'a'), 'now');
});

test('Enter during file search neither inserts a stale match nor sends an unfinished mention', () => {
  const writes: string[] = [];
  const s = componentFunctions(composer, ['onKeydown'], {
    busy: false, cmdOpen: false, emojiEl: null, mentionOpen: true, fileIdx: 0, fileSearching: true,
    fileHits: ['old'], acceptMention: (entry: string) => writes.push(entry), submitOrSlash: () => writes.push('send'),
  });
  s.onKeydown(enter);
  s.fileHits = [];
  s.onKeydown(enter);
  assert.deepEqual(writes, []);
  s.fileSearching = false;
  s.fileHits = ['fresh'];
  s.onKeydown(enter);
  assert.deepEqual(writes, ['fresh']);
});

test('a question with repeated labels supplies unique option keys', () => {
  assert.deepEqual(askQuestions({ questions: [{ question: 'Choose', options: ['One', { label: 'One' }, 'Two'] }] }),
    [{ question: 'Choose', options: ['One', 'Two'] }]);
});

function session() {
  return loadSource(new URL('../src/lib/stores/transcript.svelte.ts', import.meta.url), {
    './transcriptLifecycle': { TranscriptLifecycle }, './transcriptTrim': transcriptTrim, '../paneHeader': paneHeader,
    '../win': { winKey: (key: string) => key }, '../api/client': { api: {} },
  }).transcript;
}

test('remounted approval and question actions share the pending session write', async () => {
  const pending = deferred<void>();
  const transcript = session();
  const writes: string[] = [];
  const post = (_: string, value: string) => { writes.push(value); return pending.promise; };
  const mount = () => componentFunctions(agent('conversation/ComposerApprovalDock.svelte'), ['sendDecision', 'pickOption'], {
    transcript, busyAction: null, sessionId: 'a', agentName: 'Test', sendRawInput: post, submitPrompt: post,
    toastError() {}, toasts: { info() {} },
  });
  const first = mount().sendDecision('n\r', 'Denied');
  const duplicate = mount().sendDecision('n\r', 'Denied');
  const option = mount().pickOption('reply');
  pending.reject(new Error('offline'));
  await Promise.all([first, duplicate, option]);
  assert.deepEqual(writes, ['n\r']);
  assert.equal(transcript.sending('a'), false);
  const retry = mount().pickOption('retry');
  await mount().pickOption('retry');
  await retry;
  assert.deepEqual(writes, ['n\r', 'retry']);
});

test('a pending plan change reserves the message before awaiting the mode change', async () => {
  const transcript = session();
  const pending = deferred<boolean>(), late = deferred<boolean>();
  let changes = 0, sends = 0;
  const { runComposerSlashIntent } = loadSource(agent('conversation/composerSlash.ts'), {
    '../../../lib/providerModels': {}, '../../../lib/stores/auth.svelte': {}, '../../../lib/stores/transcript.svelte': {},
    '../../../lib/stores/workspace.svelte': {}, '../../../lib/toast.svelte': {}, '../../../lib/toastError': {}, './api': {},
  });
  const mount = () => componentFunctions(composer, ['executeSlashIntent', 'sendDirectPrompt', 'runSlashIntent'], {
    transcript, text: '/plan check', ownerId: 'a', uploading: 0, cmdDismissed: false,
    applyModeChange() { return ++changes === 1 ? pending.promise : late.promise; }, applyModelChange() {}, applyEffortChange() {},
    runComposerSlashIntent, restoreComposerFocus() {}, submitPrompt: async () => { sends++; },
    ondiff: null, onfiles: null, ontoggleterminal: null, onnewthread: null, onsidechat: null,
  });
  const intent = { kind: 'set-mode', mode: 'plan', prompt: 'check' };
  const first = mount().executeSlashIntent(intent);
  const second = mount().executeSlashIntent(intent);
  pending.resolve(true);
  await first;
  late.resolve(true);
  await second;
  assert.equal(changes, 1);
  assert.equal(sends, 1);
  assert.equal(transcript.sending('a'), false);
});

test('model and effort changes hold one write through a remount and release after cancellation', async () => {
  for (const kind of ['set-model', 'set-effort']) {
    const transcript = session(), pending = deferred<boolean>();
    let changes = 0;
    const apply = () => { changes++; return pending.promise; };
    const mount = () => componentFunctions(composer, ['executeSlashIntent', 'runSlashIntent'], {
      transcript, text: '/model sample', ownerId: 'a', uploading: 0, cmdDismissed: false,
      applyModelChange: apply, applyEffortChange: apply, applyModeChange() {},
      sendDirectPrompt() {}, restoreComposerFocus() {}, ondiff: null, onfiles: null,
      ontoggleterminal: null, onnewthread: null, onsidechat: null,
      runComposerSlashIntent: (_: unknown, h: any) => kind === 'set-model' ? h.applyModelChange() : h.applyEffortChange(),
    });
    const first = mount().executeSlashIntent({kind}), duplicate = mount().executeSlashIntent({kind});
    pending.resolve(false);
    await Promise.all([first, duplicate]);
    assert.equal(changes, 1);
    assert.equal(transcript.sending('a'), false);
    await mount().executeSlashIntent({kind});
    assert.equal(changes, 2);
  }
});

test('accepting a review completion with an image stages the command with the image', () => {
  const transcript = session(), writes: unknown[] = [];
  const s = componentFunctions(composer, ['acceptCmd'], {
    transcript, ownerId: 'a', cmdDismissed: false, caret: 0, attachments: [{path: 'diagram.png'}],
    isImmediateSlashCommand: () => true, parseInteractiveSlashInput: () => ({ kind: 'send-prompt' }),
    executeSlashIntent: (i: unknown) => writes.push(i), queueMicrotask: (f: () => void) => f(), ta: null, autosize() {},
  });
  const review = { source: 'interactive', name: 'review' };
  s.acceptCmd(review);
  assert.deepEqual(writes, []);
  assert.equal(transcript.draft('a'), '/review ');
  s.attachments = [];
  s.acceptCmd(review);
  assert.equal(writes.length, 1);
  transcript.flushDrafts();
});

test('PTY slash commands reach the CLI only where no thread host takes them', async () => {
  const { parseInteractiveSlashInput, mergeSlashCommands, HOST_ONLY_SLASH_COMMANDS } = await import('../src/lib/slashActions.ts');
  const writes: string[] = [], launches: boolean[] = [];
  const transcript = session();
  const { runComposerSlashIntent } = loadSource(agent('conversation/composerSlash.ts'), {
    '../../../lib/providerModels': {}, '../../../lib/stores/auth.svelte': {}, '../../../lib/stores/transcript.svelte': {},
    '../../../lib/stores/workspace.svelte': {}, '../../../lib/toast.svelte': {}, '../../../lib/toastError': {}, './api': {},
  });
  const s = componentFunctions(composer, ['submitOrSlash', 'executeSlashIntent', 'runSlashIntent', 'composerCommands'], {
    transcript, ownerId: 'a', uploading: 0, cmdDismissed: false, attachments: [], text: '', autosize() {}, queueMicrotask,
    applyModelChange() {}, applyEffortChange() {}, applyModeChange() {}, restoreComposerFocus() {},
    parseInteractiveSlashInput, runComposerSlashIntent, mergeSlashCommands, HOST_ONLY_SLASH_COMMANDS,
    ondiff: null, onfiles: null, ontoggleterminal: null, onnewthread: null, onsidechat: null, sendDirectPrompt: assert.fail,
    send: () => writes.push(s.text), cmds: [{name: 'clear', source: 'builtin'}, {name: 'new', source: 'builtin'}],
  });
  for (const command of ['/clear', '/new']) {
    s.text = command;
    await s.submitOrSlash();
  }
  assert.deepEqual(writes, ['/clear', '/new']);
  const suggestions = s.composerCommands();
  assert.equal(suggestions.find((c: any) => c.name === 'clear').source, 'builtin');
  assert.equal(suggestions.some((c: any) => c.name === 'new-beside'), false);
  s.onnewthread = (beside: boolean) => launches.push(beside);
  for (const command of ['/clear', '/new', '/new-beside']) {
    s.text = command;
    await s.submitOrSlash();
  }
  assert.deepEqual(launches, [false, false, true]);
  assert.equal(writes.length, 2);
});
