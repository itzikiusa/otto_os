import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const account = {
  id: 'one', provider: 'linear', label: 'Team', email: '', base_url: 'https://linear.app/team',
  token_expires_at: '2027-02-04T18:05:00Z',
};

function settings() {
  const reply = deferred<typeof account>();
  const writes: Record<string, string | null>[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/IssueAccounts.svelte', import.meta.url),
    ['openEdit', 'openAdd', 'closeModal', 'toDateInput', 'fromDateInput', 'save', 'create', 'providerName',
      'accountUrl', 'finishSave', 'accountDraft'], {
      accounts: [account], testResults: {}, addOpen: false, editing: null, busy: false, isLinear: true,
      provider: '', label: '', email: '', baseUrl: '', token: '', needsToken: false, tokenExpiresAt: '', modalId: 0,
      issueAccounts: { upsert() {} }, toasts: { success() {}, error() {} }, loadErrorText: String,
      updateIssueAccount: (_id: string, data: Record<string, string | null>) => {
        writes.push(data);
        return reply.promise;
      },
      createIssueAccount: () => reply.promise,
    });
  return { c, writes, reply };
}

test('editing just a label does not turn an exact tracker expiry into midnight', async () => {
  const { c, writes, reply } = settings();
  c.openEdit(account);
  c.label = 'Renamed';
  reply.resolve(account);
  await c.save();
  assert.equal(writes[0].token_expires_at, undefined);
  c.openEdit(account);
  c.tokenExpiresAt = '';
  await c.save();
  assert.equal(writes[1].token_expires_at, null);
});

test('clearing the optional Linear workspace URL restores the default site on edit', async () => {
  const { c, writes, reply } = settings();
  c.openEdit(account);
  c.baseUrl = '  ';
  reply.resolve(account);
  await c.save();
  assert.equal(writes[0].base_url, 'https://linear.app');
});

test('creating an account keeps later edits as a draft for that same account', async () => {
  const { c, reply } = settings();
  c.openAdd();
  Object.assign(c, { provider: 'linear', label: 'Team', token: 'sample' });
  const saving = c.create();
  c.label = 'Next label';
  reply.resolve({ ...account, id: 'two' });
  await saving;
  assert.equal(c.addOpen, true);
  assert.equal(c.editing.id, 'two');
  assert.equal(c.label, 'Next label');
  assert.equal(c.token, '');
});

test('finishing a save never closes a newly opened account editor', async () => {
  const { c, reply } = settings();
  c.openEdit(account);
  const saving = c.save();
  c.closeModal();
  c.openEdit({ ...account, id: 'new' });
  reply.resolve(account);
  await saving;
  assert.equal(c.editing?.id, 'new');
  assert.equal(c.addOpen, true);
});

test('deleting a tracker while its connection test runs does not block refresh forever', async () => {
  const gate = deferred<object>();
  const c = componentFunctions(new URL('../src/modules/settings/IssueAccounts.svelte', import.meta.url),
    ['remove', 'testAccount', 'providerName'], {
      accounts: [account], deleting: {}, testResults: {}, listIssueProjects: () => gate.promise,
      confirmer: { ask: async () => true }, deleteIssueAccount: async () => {},
      issueAccounts: { remove() {} }, toasts: { success() {} },
    });
  const test = c.testAccount(account);
  await c.remove(account);
  gate.resolve({ items: [] });
  await test;
  assert.equal(c.accounts.length, 0);
  assert.equal(Object.values(c.testResults).includes('busy'), false);
});

test('token expiry labels follow local calendar days across midnight', () => {
  const now = new Date(2026, 2, 18, 23, 58);
  const c = componentFunctions(new URL('../src/modules/settings/IssueAccounts.svelte', import.meta.url),
    ['expiryLabel'], { Date: class extends Date { static now() { return now.getTime(); } }, nowMinute: () => now.getTime() });
  assert.equal(c.expiryLabel(new Date(2026, 2, 19, 0, 2).toISOString()), 'expires in 1 day');
  assert.equal(c.expiryLabel(new Date(2026, 2, 18, 23, 59).toISOString()), 'expires today');
  assert.equal(c.expiryLabel(now.toISOString()), 'expired');
});
