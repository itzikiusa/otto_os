import test from 'node:test';
import assert from 'node:assert/strict';
import type { ProviderSession, ProviderTurn, RuntimeSession, TurnItem } from '../src/lib/api/types';
import { RUNTIME_PROVIDERS } from '../src/lib/providerRegistry.ts';
import { effortName, pendingSetup, preparedInput, setupHistory, TRANSPORT, turnSetup } from '../src/modules/threads/runtime/agentSetup.ts';
import { sameAgent } from '../src/modules/threads/runtime/composerTarget.ts';

const current = {
  provider: 'grok', meta: { account_id: 'private-id' }, model: 'earlier', effort: 'medium', access_mode: 'full-access',
} as const;
const draft = { provider: null, accountId: null, model: undefined, effort: null, pickedMode: null, freshContext: false };
const account = (key: string) => key ? 'Work' : 'Default login';

test('every supported CLI names its real protocol and preserves unfamiliar levels', () => {
  assert.deepEqual(Object.keys(TRANSPORT).sort(), [...RUNTIME_PROVIDERS].sort());
  assert.deepEqual(RUNTIME_PROVIDERS.filter(p => TRANSPORT[p] === 'ACP').sort(), ['agy', 'gemini', 'grok', 'muse', 'opencode']);
  assert.equal(effortName('none'), 'Off');
  assert.equal(effortName('minimal'), 'Minimal');
  assert.equal(effortName('adaptive'), 'adaptive');
  assert.equal(effortName(null), 'Provider default');
});

test('inherited picks are quiet, explicit clears, Plan and next-turn access are separate', () => {
  assert.deepEqual(pendingSetup(current, draft, false, account, String), []);
  assert.deepEqual(pendingSetup(current, { ...draft, effort: 'medium', model: 'earlier' }, false, account, String), []);
  assert.deepEqual(pendingSetup(current, { ...draft, effort: '', model: null, pickedMode: 'approval-required' }, true, account, String), [
    ['Model', 'Provider default'], ['Reasoning', 'Provider default'], ['Access', 'approval-required'], ['Mode', 'Plan'],
  ]);
  assert.deepEqual(pendingSetup({ ...current, meta: { read_only: true } }, { ...draft, pickedMode: 'approval-required' }, false, account, String), []);
});

test('a handoff uses destination choices and exposes no internal account identifiers', () => {
  const next = pendingSetup(current, { ...draft, provider: 'pi', effort: 'none', accountId: 'another-private-id' }, false, account, String);
  assert.deepEqual(next, [['Continue with', 'Pi · Work'], ['Model', 'Provider default'], ['Reasoning', 'Off']]);
  assert.deepEqual(pendingSetup(current, { ...draft, accountId: '' }, false, account, String)[0], ['Continue with', 'Grok · Default login']);
});

test('unknown earlier turn settings stay unreported and stale account reports do not supply context', () => {
  assert.equal(turnSetup({} as ProviderTurn), 'Not reported');
  assert.equal(turnSetup({ model: 'previous', effort: 'high' } as ProviderTurn), 'previous · High');
  assert.equal(turnSetup(null), 'No turn recorded');
  const report = { provider: 'grok', account_id: 'previous' } as ProviderSession;
  assert.equal(sameAgent('grok', report, current as RuntimeSession), false);
  assert.equal(sameAgent('other', { ...report, account_id: 'private-id' }, current as RuntimeSession), false);
  assert.equal(sameAgent('grok', { ...report, account_id: 'private-id' }, current as RuntimeSession), true);
});

test('setup follows the latest turn until pinned and never substitutes a newer turn for trimmed history', () => {
  const [a, b, c, d] = [1, 7, 8, 20].map(ordinal => ({ ordinal, id: String(ordinal) } as ProviderTurn));
  assert.deepEqual(setupHistory([b, a], null), { selected: b, previous: a, next: null, latest: b });
  assert.deepEqual(setupHistory([c, b, d, a], b.id), { selected: b, previous: a, next: c, latest: d });
  assert.deepEqual(setupHistory([c, d], b.id), { selected: null, previous: null, next: null, latest: d });
  assert.deepEqual(setupHistory([], null), { selected: null, previous: null, next: null, latest: null });
});

test('only the first message can confirm delivery of the recorded turn inputs', () => {
  const input = { provider: 'gemini', access_mode: 'approval-required', plan: true, workspace_text: true,
    history_handoff: true, delegation_instructions: true };
  const turn = { id: 'first', input } as ProviderTurn;
  const item = { id: 'first:user', turn_id: 'first', type: 'user_message', status: 'pending' } as TurnItem;
  const steer = { ...item, id: 'steer', status: 'completed' } as TurnItem;
  assert.equal(preparedInput(null, []), null);
  assert.equal(preparedInput({} as ProviderTurn, [item]), null);
  assert.equal(preparedInput(turn, [steer])?.delivery, 'Delivery unknown');
  assert.deepEqual(preparedInput(turn, [item, steer]), {
    input, delivery: 'Waiting to send', additions: 'Subagent instructions · Conversation handoff · Workspace text',
  });
  assert.equal(preparedInput(turn, [{ ...item, status: 'failed' }, steer])?.delivery, 'Not sent');
  assert.equal(preparedInput(turn, [{ ...item, status: 'interrupted' }])?.delivery, 'Interrupted');
  assert.equal(preparedInput(turn, [{ ...item, status: 'completed' }])?.delivery, 'Submitted');
  assert.equal(preparedInput({ ...turn, input: { provider: 'grok', access_mode: 'full-access' } }, [item])?.additions, 'None');
});
