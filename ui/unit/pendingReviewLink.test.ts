import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const source = (name: string) => new URL('../src/modules/ide/security/' + name + '.ts', import.meta.url);
const link = { repo: 'fixture', number: 21 };
const linked = { state: 'in_progress', repo_id: 'fixture', number: 21 };

test('a reload recovers only the scoped PR identity, never a draft or provider payload', () => {
  const entries = new Map<string, string>();
  const localStorage = {
    getItem: (key: string) => entries.get(key) ?? null,
    setItem: (key: string, value: string) => entries.set(key, value),
    removeItem: (key: string) => entries.delete(key),
  };
  const reload = () => loadSource(source('pendingReviewLink'), {}, { localStorage, TextEncoder }, { relative: true }) as typeof import('../src/modules/ide/security/pendingReviewLink.ts');
  const api = reload();
  const scope = ['owner', 'workspace', 'project', 'report', 'occurrence'] as const;
  const key = api.receiptKey(...scope)!;
  assert.ok(key);
  const extra = { ...link, title: 'private title', description: 'draft' };
  assert.equal(api.recordReceipt(key, extra), true);
  assert.equal(entries.get(key), JSON.stringify(link));
  assert.deepEqual(structuredClone(reload().readReceipt(key)), link);
  for (let i = 0; i < scope.length; i++) {
    const other = scope.map((v, j) => i === j ? 'other' : v);
    assert.equal(api.readReceipt(api.receiptKey(...other)), undefined);
  }
  api.forgetReceipt(key, { ...link, number: 22 });
  assert.ok(api.readReceipt(key));
  api.forgetReceipt(key, link);
  assert.equal(entries.size, 0);
  for (const raw of ['{', 'null', '{"repo":"../other","number":1}', '{"repo":"fixture","number":0}']) {
    entries.set(key, raw);
    assert.equal(api.readReceipt(key), undefined);
  }
  assert.equal(api.recordReceipt(undefined, link), false);
});

function setup(current: unknown, afterRead?: () => void) {
  const counts = { reads: 0, saves: 0, refreshes: 0 };
  const api = {
    async get() { counts.reads++; afterRead?.(); return { current }; },
    async post() { counts.saves++; },
  };
  const { linkReview } = loadSource(source('reviewLink'), {
    '../../../lib/api/client': { api }, '../../../lib/stores/auth.svelte': { auth: { me: { id: 'owner' } } },
    '../../../lib/stores/workspace.svelte': { ws: { currentId: 'ws' } }, './pendingReviewLink': {},
  }) as typeof import('../src/modules/ide/security/reviewLink.ts');
  return { counts, retry: (active = () => true) => linkReview('/base', 'scan', 'key', 'fixture', 21, true,
    active, async () => { counts.refreshes++; }) };
}

test('lost response reconciles the existing link without a second write', async () => {
  const { counts, retry } = setup(linked);
  await retry();
  assert.deepEqual(counts, { reads: 1, saves: 0, refreshes: 1 });
});

test('a different decision survives, and leaving the report cancels a pending retry', async () => {
  for (const record of [{ ...linked, number: 23 }, { state: 'not_relevant' }]) {
    const { counts, retry } = setup(record);
    await assert.rejects(retry(), /Another review/);
    assert.equal(counts.saves, 0);
  }
  let active = true;
  const { counts, retry } = setup(null, () => { active = false; });
  await assert.rejects(retry(() => active), /original report/);
  assert.equal(counts.saves, 0);
});

test('the missing link is saved exactly once after an explicit retry', async () => {
  const { counts, retry } = setup(null);
  await retry();
  assert.deepEqual(counts, { reads: 1, saves: 1, refreshes: 1 });
});
