import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';
import { RUNTIME_PROVIDERS } from '../src/lib/providerRegistry.ts';
import { INTERACTIVE_SLASH_COMMANDS, parseInteractiveSlashInput } from '../src/lib/slashActions.ts';
import type { ProviderSession, ProviderTurn, RuntimeSession, TurnItem } from '../src/lib/api/types.ts';
import { runtimeModeCommands, sendBlock, targetCaps } from '../src/modules/threads/runtime/composerTarget.ts';
import { EXCERPT_UNITS, recentContext, recentMessages } from '../src/modules/threads/runtime/recentMessages.ts';
import { assembleComposerMessage } from '../src/modules/threads/runtime/composerContext.ts';
import { failureCause } from '../src/modules/threads/runtime/turnFailure.ts';
import { componentFunctions } from './componentFunctions.ts';
import { acknowledgeComposer, snapshotDraft } from '../src/lib/stores/runtimeDraftPersistence.ts';

const source = new URL('../src/modules/threads/runtime/', import.meta.url);
const { liveSelection, acceptedSelection } = loadSource(new URL('runtimeThreadStatus.ts', source), { './childThreads': {} });
const original = { steer: true, files: true, images: true, plan: true, efforts: ['low', 'medium', 'high'] };
const limited = { steer: false, files: false, images: true, plan: false, efforts: [] };

test('all families use the destination capabilities, including an armed account change and custom slugs', () => {
  for (const provider of RUNTIME_PROVIDERS) {
    const meta = { provider_families: { named: provider }, provider_models: {}, runtime_capabilities: { [provider]: limited } };
    const session = { provider, capabilities: original, meta: { account_id: 'work' } } as unknown as RuntimeSession;
    const process = { provider, capabilities: original, account_id: 'work' } as unknown as ProviderSession;
    assert.equal(targetCaps(provider, true, process, session, meta), limited);
    assert.equal(targetCaps('named', true, process, session, meta), limited);
    assert.equal(targetCaps(provider, false, { ...process, account_id: null, capabilities: limited }, session, meta), original);
    assert.equal(targetCaps(provider, false, { ...process, capabilities: limited }, session, meta), limited);
    assert.equal(targetCaps(provider, true, process, session, null).images, false);
  }
});

test('a task cannot silently lose Plan or an attachment, including if only PDFs are supported', () => {
  const pic = { name: 'note.png', mime: 'image/png' };
  const pdf = { name: 'details.pdf', mime: 'application/pdf' };
  assert.match(sendBlock('Pi', limited, true, [pdf])!, /Plan/);
  assert.match(sendBlock('Pi', limited, false, [pic, pdf])!, /details.pdf/);
  assert.equal(sendBlock('Agent', { images: false, files: true }, false, [pdf]), null);
  assert.match(sendBlock('Agent', { images: false, files: true }, false, [pic])!, /note.png/);
  assert.equal(sendBlock('Claude', original, true, [pic, pdf]), null);
  const names = (plan: boolean, access: boolean) => runtimeModeCommands(INTERACTIVE_SLASH_COMMANDS, plan, access).map(c => c.name);
  for (const cmd of ['code', 'plan']) {
    assert.ok(names(true, false).includes(cmd));
    assert.ok(!names(false, true).includes(cmd));
  }
  assert.ok(names(false, true).includes('mode'));
  assert.ok(!names(true, false).includes('mode'));
});

test('live selections include a same-provider reset and clear the previous account on handoff', () => {
  const row = { provider: 'codex', model: 'old', effort: 'medium', access_mode: 'approval-required', capabilities: original, meta: { account_id: 'work', source: 'threads' } };
  const updated = liveSelection(row, { provider: 'codex', model: 'new', effort: 'high', access_mode: 'auto-accept-edits' });
  assert.equal(updated.model, 'new');
  assert.equal(updated.effort, 'high');
  assert.equal(updated.access_mode, 'auto-accept-edits');
  assert.equal(liveSelection(row, { model: null }).model, undefined);
  const moved = { ...row, ...liveSelection(row, { provider: 'gemini', provider_slug: 'custom', model: null }) };
  assert.equal(moved.model, undefined);
  assert.equal(moved.capabilities, undefined);
  assert.equal(moved.meta.account_id, undefined);
  assert.equal(moved.meta.provider_slug, 'custom');
  assert.equal(moved.meta.source, 'threads');
  assert.equal(moved.effort, null);
});

test('a late HTTP reply cannot undo live changes or claim the execution settings of a handoff', () => {
  const row = { provider: 'grok', model: 'old', effort: 'medium', access_mode: 'approval-required', capabilities: original, last_sequence: 6 };
  const pick = { text: 'task', model: 'new', effort: 'high' };
  assert.equal(acceptedSelection(row, pick, 6), row);
  assert.equal(acceptedSelection(row, { ...pick, provider: 'pi' }, 7), row);
  assert.equal(acceptedSelection(row, { ...pick, account_id: '' }, 7), row);
  assert.equal(acceptedSelection(row, pick, 7).effort, 'medium', 'ACP requires agent acknowledgement');
  assert.equal(acceptedSelection({ ...row, provider: 'codex' }, pick, 7).effort, 'high');
});

test('/plan and /code apply to the actual task, access stays unchanged and concurrent edits survive', async () => {
  for (const command of ['plan', 'code']) {
    let release!: () => void;
    const posted: { text: string; access_mode?: string; plan?: boolean }[] = [];
    const draft = {
      text: '/' + command + ' use migration 3', context: [], images: [], freshContext: false, model: 'old', pickedMode: 'approval-required',
      effort: 'low', provider: null, accountId: null, plan: command === 'code', flushSave() {},
    };
    const state = componentFunctions(new URL('RuntimeThread.svelte', source), ['submit', 'send'], {
      snapshotDraft, acknowledgeComposer, blocked: null, agentChat: null, assembleComposerMessage, parseInteractiveSlashInput,
      askTargets: { for: () => [] }, draft, ownerId: 'A', running: false, closed: false,
      runtimeDrafts: { owns: () => true },
      runtimeThreads: { prompt: async (_: string, body: typeof posted[number]) => {
        posted.push(body);
        await new Promise<void>(resolve => { release = resolve; });
        return { sequence: 1 };
      } },
    });
    state.submit();
    assert.equal(draft.plan, command === 'plan');
    assert.equal(!!posted[0].plan, draft.plan);
    assert.equal(posted.length, 1);
    assert.equal(posted[0].text, 'use migration 3');
    assert.equal(posted[0].access_mode, 'approval-required');
    draft.model = 'picked while sending';
    release();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(draft.model, 'picked while sending');
    assert.equal(draft.effort, null);
    assert.equal(draft.pickedMode, null);
  }
});

const turn = (id: string, status = 'completed') => ({ id, status }) as ProviderTurn;
const msg = (turn_id: string, text: string, type = 'user_message', extra = {}) =>
  ({ turn_id, type, text, status: 'completed', ...extra }) as TurnItem;

test('reviewed recovery carries only completed top-level conversation after the last boundary', () => {
  const preview = recentMessages({
    turns: [turn('old'), turn('new'), turn('failed', 'failed'), { ...turn('bot'), origin: 'agent' }],
    items: [
      msg('old', 'must not cross'), msg('new', '', 'session_boundary'),
      msg('new', 'question', 'user_message', { attachments: [{ name: 'private' }] }),
      msg('new', 'tools', 'command_execution'), msg('new', 'thought', 'reasoning'),
      msg('new', 'child', 'assistant_message', { parent_item_id: 'tool' }),
      msg('new', 'answer', 'assistant_message'), msg('new', 'unfinished', 'assistant_message', { streaming: true }),
      msg('bot', 'automated'), msg('failed', 'try again'),
    ], hasOlder: true,
  });
  assert.deepEqual(preview, { count: 2, text: 'User:\nquestion\n\nAssistant:\nanswer', limited: false });
  const context = recentContext('S', 'Edited excerpt');
  assert.equal(assembleComposerMessage('finish', [context]), 'finish\n\n--- Previous conversation for reference: Recent messages ---\nEdited excerpt');
});

test('recent context is bounded in UTF-8 and makes omissions visible', () => {
  const items = Array.from({ length: 25 }, (_, i) => msg('t', 'message ' + i + ' ' + '😺'.repeat(9000)));
  const result = recentMessages({ turns: [turn('t')], items, hasOlder: false });
  assert.equal(result.limited, true);
  assert.ok(result.text.length <= EXCERPT_UNITS);
  assert.ok(Buffer.byteLength(result.text) < 128 * 1024);
  assert.equal(Buffer.from(result.text).toString(), result.text);
  assert.match(result.text, /message 24/);
  assert.doesNotMatch(result.text, /message 0 /);
  assert.match(result.text, /excerpt ends/);
});

test('resume failures and exhausted context offer specific remedies, without false quota or sign-in advice', () => {
  const cause = (message: string) => failureCause({ class: 'provider_error', message });
  assert.equal(cause('Could not resume your conversation'), 'resume');
  assert.equal(cause('This Codex thread is open in another Codex client'), 'resume');
  assert.equal(cause('Context limit exceeded'), 'context_full');
  assert.equal(cause('This client is no longer supported. Update authentication.'), 'cli_unsupported');
  assert.equal(cause('Rate limit exceeded'), 'usage_limit');
  assert.equal(failureCause({ class: 'provider_error', message: '', code: 'context_length_exceeded' }), 'context_full');
});
