// "Continue with another provider" (providerSwitch.ts): the picker's list,
// the armed line, what a send adds, the divider's words and the row change.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { armSwitch,
  armedSwitchLine,
  handoffSummary,
  handoffTitle,
  hasArmedSwitch,
  switchPromptFields,
  switchTargets,
} from '../src/modules/threads/runtime/providerSwitch.ts';
import { acknowledgeDraft, emptyDraft } from '../src/lib/stores/runtimeDraftPersistence.ts';
import {
  accountProvidersFor,
  displayProvider,
  providerAccountParent,
  topLevelProviders,
} from '../src/lib/providerRegistry.ts';
import { formToProvider, inferredProviderFamily, providerToForm } from '../src/modules/settings/providerForm.ts';

const h = { from_provider: 'claude', to_provider: 'codex', turns: 3, omitted_turns: 0, images_omitted: 0, text: 'x' };

test('the picker lists the thread’s provider first, then every other switchable one', () => {
  const all = ['codex', 'claude', 'gemini', 'shell', 'pi'];
  assert.deepEqual(switchTargets('claude', all, (p) => p !== 'shell' && p !== 'pi'), ['claude', 'codex', 'gemini']);
  // A thread on a provider no longer listed keeps it at the top.
  assert.deepEqual(switchTargets('claudework', ['claude'], () => true), ['claudework', 'claude']);
});

test('arming says where the next message goes; sending carries provider, model and effort', () => {
  assert.equal(armedSwitchLine('codex'), 'Next message continues on Codex');
  assert.deepEqual(switchPromptFields({ provider: 'codex', model: 'gpt-5.5', effort: 'high' }, 'claude'), { provider: 'codex', model: 'gpt-5.5', effort: 'high' });
  // "Default model" on the new provider sends no model.
  assert.deepEqual(switchPromptFields({ provider: 'codex', model: null, effort: null }, 'claude'), { provider: 'codex' });
  // Not armed, or armed on the thread's own provider: an ordinary send.
  assert.deepEqual(switchPromptFields({ provider: null, model: 'opus', effort: null }, 'claude'), {});
  assert.deepEqual(switchPromptFields({ provider: 'claude', model: 'opus', effort: null }, 'claude'), {});
});

test('an accepted send disarms only the switch it carried', () => {
  const sent = { ...emptyDraft(), text: 'hi', provider: 'codex' };
  const current = { ...emptyDraft(), text: 'hi', provider: 'codex' };
  acknowledgeDraft(current, sent);
  assert.equal(current.provider, null);
  // Re-armed onto another provider while the send ran: that one stays.
  const later = { ...emptyDraft(), provider: 'gemini' };
  acknowledgeDraft(later, sent);
  assert.equal(later.provider, 'gemini');
});

test('the divider names both providers and what was handed over, in words', () => {
  assert.equal(handoffTitle(h), 'Context handoff · Claude Code → Codex');
  assert.equal(handoffSummary(h), '3 turns handed over.');
  assert.equal(handoffSummary({ ...h, turns: 1, omitted_turns: 4, images_omitted: 2 }), '1 turn handed over · 4 earlier turns left out (still readable above) · 2 images not handed over.');
  assert.equal(handoffSummary({ ...h, turns: 0 }), 'Nothing to hand over yet: the thread had no messages.');
});

test('armSwitch: the one way to arm a switch (model picker and a usage limit’s Continue with)', () => {
  const d = { provider: null as string | null, model: 'opus' as string | null | undefined, effort: 'high' as unknown };
  armSwitch(d, 'claude', 'codex');
  assert.deepEqual(d, { provider: 'codex', model: null, effort: null });
  armSwitch(d, 'claude', 'claude');
  assert.deepEqual(d, { provider: null, model: undefined, effort: null });
});

test('mid-thread account switch arms, submits, acknowledges, and formats handoff titles cleanly', () => {
  const d = { provider: null as string | null, accountId: null as string | null, model: 'gpt-5' as string | null | undefined, effort: 'high' as unknown };
  // Same-provider: Codex default -> Work account
  armSwitch(d, 'codex', 'codex', { homeAccountId: '', toAccountId: 'acct-work' });
  assert.deepEqual(d, { provider: null, accountId: 'acct-work', model: null, effort: null });
  assert.equal(hasArmedSwitch(d, 'codex', ''), true);
  assert.equal(armedSwitchLine('codex', 'Work'), 'Next message continues on Codex · Work');
  assert.deepEqual(
    switchPromptFields({ provider: null, account_id: 'acct-work', model: null, effort: null }, 'codex', ''),
    { account_id: 'acct-work' },
  );

  // Picking back home account disarms completely.
  armSwitch(d, 'codex', 'codex', { homeAccountId: '', toAccountId: '' });
  assert.deepEqual(d, { provider: null, accountId: null, model: undefined, effort: null });
  assert.equal(hasArmedSwitch(d, 'codex', ''), false);

  // Same-provider: Work account -> Default login ("")
  armSwitch(d, 'codex', 'codex', { homeAccountId: 'acct-work', toAccountId: '' });
  assert.deepEqual(d, { provider: null, accountId: '', model: null, effort: null });
  assert.deepEqual(
    switchPromptFields({ provider: null, account_id: '', model: null, effort: null }, 'codex', 'acct-work'),
    { account_id: '' },
  );

  // Cross-provider into a specific named account.
  armSwitch(d, 'claude', 'codex', { homeAccountId: '', toAccountId: 'acct-work' });
  assert.deepEqual(d, { provider: 'codex', accountId: 'acct-work', model: null, effort: null });
  assert.deepEqual(
    switchPromptFields({ provider: 'codex', account_id: 'acct-work', model: 'gpt-5', effort: 'medium' }, 'claude', ''),
    { provider: 'codex', account_id: 'acct-work', model: 'gpt-5', effort: 'medium' },
  );

  // Acknowledge clears only the acknowledged account_id.
  const sent = { ...emptyDraft(), text: 'hi', account_id: 'acct-work' };
  const current = { ...emptyDraft(), text: 'hi', account_id: 'acct-work' };
  acknowledgeDraft(current, sent);
  assert.equal(current.account_id, null);

  // Handoff divider titles for same-provider account switches.
  assert.equal(
    handoffTitle({ ...h, from_provider: 'codex', to_provider: 'codex', to_account_id: 'acct-work' }, (id) => (id === 'acct-work' ? 'Work' : undefined)),
    'Context handoff · Codex (Default login → Work)',
  );
  assert.equal(
    handoffTitle({ ...h, from_provider: 'claude', to_provider: 'codex', to_account_id: 'acct-work' }, (id) => (id === 'acct-work' ? 'Work' : undefined)),
    'Context handoff · Claude Code → Codex (Work)',
  );
});

test('custom providers with as_account fold under their parent family in pickers', () => {
  const meta = {
    providers: ['claude', 'claude-work', 'codex', 'kilo'],
    provider_models: {},
    provider_account_parents: { 'claude-work': 'claude' },
  };
  assert.equal(providerAccountParent('claude-work', meta), 'claude');
  assert.equal(providerAccountParent('kilo', meta), null);
  assert.deepEqual(accountProvidersFor('claude', meta), ['claude-work']);
  assert.deepEqual(topLevelProviders(meta.providers, meta), ['claude', 'codex', 'kilo']);
  assert.equal(displayProvider('claude-work', meta), 'claude');

  // If the parent is disabled/missing, keep the custom provider top-level.
  const withoutClaude = { ...meta, providers: ['claude-work', 'codex'] };
  assert.equal(providerAccountParent('claude-work', withoutClaude), null);
  assert.deepEqual(topLevelProviders(withoutClaude.providers, withoutClaude), ['claude-work', 'codex']);

  // Provider form preserves as_account round-trip and infers family from name/cmd.
  assert.equal(inferredProviderFamily({ cmd: 'claude-work' }, 'claude-work'), 'claude');
  const saved = formToProvider({ cmd: 'claude-work', args: '', resumeArgs: '', updateCmd: '', modelArgs: '', asAccount: true });
  assert.equal(saved.as_account, true);
  assert.equal(providerToForm(saved).asAccount, true);
  const cleared = formToProvider({ cmd: 'claude-work', args: '', resumeArgs: '', updateCmd: '', modelArgs: '', asAccount: false }, saved);
  assert.equal('as_account' in cleared, false);
});
