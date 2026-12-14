import assert from 'node:assert/strict';
import { test } from 'node:test';
import { afterFailure, destination, receiptOf, reference, retain, targetOf, type Receipt } from '../src/lib/receipts/model.ts';
import { clearWarning, trackWarning } from '../src/lib/receipts/warnings.ts';
import { loadSource } from './sourceHarness.ts';

const job = { kind: 'build', controller: 'ci1', job: 'mobile/release' } as const;
const workflow = { kind: 'workflow', workflow: 'wf1' } as const;
const ticket = { kind: 'jira', account: 'a', story: 's', issue: 'QA-13' } as const;
const review = { kind: 'changes', repo: 'lib', number: 13 } as const;
const receipt: Receipt = { id: 'a', at: 1, changed: 2, state: 'unknown', target: job };

test('receipts scope uncertain submissions by original target across review verbs and Jira aliases', () => {
  assert.equal(destination(ticket), destination({ ...ticket, story: 'other-view' }));
  assert.notEqual(destination(ticket), destination({ ...ticket, account: 'b' }));
  assert.equal(destination(review), destination({ ...review, kind: 'approve' }));
  assert.notEqual(destination(review), destination({ ...review, number: 14 }));
  assert.notEqual(destination(job), destination({ ...job, controller: 'ci2' }));
  assert.notEqual(destination(workflow), destination({ ...workflow, workflow: 'wf2' }));
});

test('only safe typed identifiers survive storage, including data from wider response objects', () => {
  const extra = { body: 'private', parameters: { parameter: 'private' }, title: 'private', url: 'https://private.example/' };
  for (const target of [ticket, review, workflow, job]) {
    assert.deepEqual(receiptOf({ ...receipt, ...extra, target: { ...target, ...extra } }), { ...receipt, target });
  }
  assert.deepEqual(reference(workflow, { id: 'run-42', ...extra }), { run: 'run-42' });
  assert.deepEqual(reference(job, { queue_id: 42, ...extra }), { queue: 42 });
  assert.deepEqual(reference(workflow, { id: extra.url }), {});
  assert.deepEqual(reference(job, { queue_id: -10 }), {});
  for (const value of [extra.url, '../../another', '../x', 'name?x', 'name#x', 'a\\b']) {
    assert.equal(targetOf({ ...job, job: value }), null);
    assert.equal(targetOf({ ...workflow, workflow: value }), null);
  }
  assert.equal(receiptOf({ ...receipt, state: 'toString' }), null);
});

test('only definitive refusals permit resubmission, unresolved rows survive bounded history', () => {
  for (const status of [0, 408, 409, 429, 500, 502, 503]) assert.equal(afterFailure({ status }), 'unknown');
  for (const status of [400, 401, 403, 404, 422]) assert.equal(afterFailure({ status }), 'refused');
  assert.equal(afterFailure(new TypeError('Network error')), 'unknown');
  const rows = Array.from({ length: 60 }, (_, i): Receipt => ({ ...receipt, id: String(i), state: 'accepted' }));
  const kept = retain([...rows, receipt, { ...receipt, state: 'pending' }]);
  assert.equal(kept.length, 52);
  assert.deepEqual(kept.slice(-2).map(r => r.state), ['unknown', 'pending']);
});

test('effective user, real user and workspace all contribute to receipt ownership', () => {
  const auth = { me: { id: 'operator' }, realUser: { id: 'owner' } };
  const ws = { currentId: 'w1' };
  const { receiptScope } = loadSource(new URL('../src/lib/receipts/send.ts', import.meta.url), {
    './warnings': { trackWarning }, '../toast.svelte': {}, '../toastError': {}, '../stores/auth.svelte': { auth }, '../stores/workspace.svelte': { ws },
  });
  const keys = [receiptScope()];
  ws.currentId = 'w2';
  keys.push(receiptScope());
  auth.me.id = 'other';
  keys.push(receiptScope());
  auth.realUser.id = 'another';
  keys.push(receiptScope());
  assert.equal(new Set(keys).size, 4);
});

test('a resolved receipt clears only its own current warning and expired entries release their callback', () => {
  const dismissed: string[] = [];
  const first = trackWarning('ticket', () => dismissed.push('old'));
  const expire = trackWarning('build', () => dismissed.push('unrelated'));
  trackWarning('ticket', () => dismissed.push('current'));
  first();
  assert.deepEqual(dismissed, ['old']);
  clearWarning('ticket');
  clearWarning('ticket');
  expire();
  clearWarning('build');
  assert.deepEqual(dismissed, ['old', 'current']);
});
