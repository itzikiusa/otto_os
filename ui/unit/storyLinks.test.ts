// Story → development links (E1/E2): remote-only auto matching, same-named
// repositories never exchange links, corrections persist and are re-checked,
// and a story without a branch gets a draft only.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { branchKey, correctionsOf, draftFor, pick, prFor, prNumber, remove, repoAddress, resolve, restore, serialize, type RepoRef } from '../src/modules/product/storyLinks/storyLinkModel.ts';

const A: RepoRef = { id: 'ra', workspace_id: 'wa', name: 'billing', path: '/tmp/a/billing', remote_url: 'git@example.invalid:team-a/billing.git' };
const B: RepoRef = { id: 'rb', workspace_id: 'wb', name: 'billing', path: '/tmp/b/billing', remote_url: 'https://example.invalid/team-b/billing.git' };
const branch = (repo: string, url: string) => ({ name: 'feature/BILL-432', repo, url });

test('repository addresses normalise ssh, https, web and credentials', () => {
  assert.equal(repoAddress('git@Example.invalid:team-a/billing.git'), 'example.invalid/team-a/billing');
  assert.equal(repoAddress('https://user@example.invalid:443/team-a/billing/tree/feature/x'), 'example.invalid/team-a/billing');
  assert.equal(repoAddress('ssh://git@example.invalid/team-a/billing.git'), 'example.invalid/team-a/billing');
  assert.equal(repoAddress('https://example.invalid/team-a/billing/pull/7'), 'example.invalid/team-a/billing');
  assert.equal(repoAddress(null), null);
});

test('only a remote match links automatically; same names need a choice', () => {
  const [byRemote] = resolve([branch('billing', 'https://example.invalid/team-a/billing/tree/feature/BILL-432')], [A, B], {});
  assert.equal(byRemote.state, 'matched');
  assert.equal(byRemote.repo?.id, 'ra');
  const [byName] = resolve([branch('billing', 'https://elsewhere.invalid/x/billing/tree/feature/BILL-432')], [A, B], {});
  assert.equal(byName.state, 'choose');
  assert.equal(byName.repo, null);
  assert.deepEqual(byName.candidates.map((r) => r.id), ['ra', 'rb']);
  assert.match(byName.why, /2 repositories are named “billing”/);
  const [single] = resolve([branch('billing', 'https://elsewhere.invalid/x/billing')], [A], {});
  assert.equal(single.state, 'choose', 'a lone name match is not linked without confirmation');
});

test('corrections win, persist, and are re-checked against the live list', () => {
  const b = branch('billing', 'https://elsewhere.invalid/x/billing');
  const key = branchKey(b);
  let c = pick({}, key, B, 1);
  const back = correctionsOf(serialize(c));
  assert.deepEqual(back, c);
  assert.equal(resolve([b], [A, B], back)[0].state, 'picked');
  assert.equal(resolve([b], [A, B], back)[0].repo?.id, 'rb');
  // B re-registered elsewhere (same id, new path) or gone: lost, never re-matched to A.
  assert.equal(resolve([b], [A, { ...B, path: '/tmp/moved' }], back)[0].state, 'lost');
  assert.equal(resolve([b], [A], back)[0].state, 'lost');
  c = remove(c, key, 2);
  assert.equal(resolve([b], [A, B], c)[0].state, 'removed');
  assert.equal(resolve([b], [A, B], restore(c, key))[0].state, 'choose');
  assert.deepEqual(correctionsOf('{"v":2}'), {});
  assert.deepEqual(correctionsOf('not json'), {});
});

test('PR numbers and the draft-only path', () => {
  assert.equal(prNumber('https://example.invalid/team-a/billing/pull/42'), 42);
  assert.equal(prNumber('https://bitbucket.invalid/t/billing/pull-requests/7'), 7);
  const [row] = resolve([branch('billing', 'https://example.invalid/team-a/billing/tree/feature/BILL-432')], [A, B], {});
  assert.deepEqual(prFor(row, [{ id: '1', name: 'feature/BILL-432 invoice', url: 'https://example.invalid/team-a/billing/pull/42', status: 'OPEN', repo: 'billing' }]), { number: 42, status: 'OPEN' });
  assert.equal(prFor(row, [{ id: '1', name: 'x', url: 'https://example.invalid/team-b/billing/pull/9', status: 'OPEN', repo: 'billing' }]), null);
  const d = draftFor('bill-432', 'Disputed billing: invoice total!');
  assert.equal(d.branch, 'feature/BILL-432-disputed-billing-invoice-total');
  assert.match(d.prompt, /wait for my approval before changing files/);
});
