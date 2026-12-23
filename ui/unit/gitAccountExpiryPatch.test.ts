import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

const src = (rel: string) => new URL(`../src/${rel}`, import.meta.url);

// EC-04: the edit form's PATCH is keep / clear / set for the token expiry.
async function patchBody(stored: string | null, typed: string): Promise<Record<string, unknown>> {
  let body: Record<string, unknown> = {};
  const account = { id: 'a1', label: 'L', user_id: 'u', provider: 'bitbucket', api_base_url: null, username: 'me', token_ref: 'r', token_expires_at: stored };
  const ga = componentFunctions(src('modules/git/GitAccounts.svelte'), ['fromDateInput', 'toDateInput', 'closeModal', 'save'], {
    disposed: false, loadSeq: 0, formTestSeq: 0, accounts: [account], loading: false, addOpen: true, busy: false,
    editing: account, provider: 'bitbucket', label: 'L', username: 'me', token: '', apiBaseUrl: '', namespace: '',
    tokenExpiresAt: typed, formTest: null, loadErrorText: String, toastError() {}, toasts: { success() {}, error() {} },
    api: { patch: async (_url: string, b: Record<string, unknown>) => { body = JSON.parse(JSON.stringify(b)); return account; } },
  });
  await ga.save();
  return body;
}

test('git account PATCH keeps an untouched expiry, clears an emptied one, sets a new one', async () => {
  assert.equal('token_expires_at' in (await patchBody('2027-01-01T00:00:00Z', '2027-01-01')), false);
  assert.equal((await patchBody('2027-01-01T00:00:00Z', ''))['token_expires_at'], null);
  assert.equal((await patchBody(null, '2027-02-03'))['token_expires_at'], '2027-02-03T00:00:00.000Z');
});
