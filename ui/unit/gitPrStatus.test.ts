// A pull request in words (modules/git/prStatus.ts): one status line, one
// next step, the list row's word and the PR the list opens on.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { firstNeedingPr, needsYou, prRowWord, prStatusLine, reviewPlacement } from '../src/modules/git/prStatus.ts';
import type { PrChecksResp, PrDetail, PrSummary } from '../src/lib/api/types';

const base = {
  number: 7, title: 'x', author: 'dana', state: 'open', source_branch: 'feat/x', target_branch: 'main',
  updated_at: '2026-11-24T00:00:00Z', url: '', description_md: '', comments: [], approved_by: [], reviewers: [], mergeable: true,
} as unknown as PrDetail;
const checks = (states: string[]): PrChecksResp => ({
  ci: { state: 'x', total: states.length, passed: states.filter((s) => s === 'success').length, failed: states.filter((s) => s === 'failure').length, url: null },
  checks: states.map((state, i) => ({ name: `c${i}`, state, url: state === 'failure' ? `https://ci/${i}` : null })) as PrChecksResp['checks'],
});

test('failing checks lead, with the count and the page "Open failed check" opens', () => {
  const s = prStatusLine(base, checks(['success', 'failure', 'failure', 'success']), null);
  assert.deepEqual(s, { words: '2 of 4 checks failing', tone: 'danger', next: 'fix-checks', failingUrl: 'https://ci/1', blocked: 'Checks failing' });
});

test('then conflicts, changes requested, running checks, ready to merge, waiting', () => {
  assert.equal(prStatusLine({ ...base, mergeable: false }, null, null).words, 'Conflicts with main');
  const req = { ...base, reviewers: [{ name: 'Iris', approved: false, changes_requested: true, avatar_url: null, reviewed_at: null }] };
  assert.deepEqual(prStatusLine(req, null, null), { words: 'Changes requested by Iris', tone: 'warning', next: 'review', failingUrl: null, blocked: 'Changes requested by Iris' });
  assert.equal(prStatusLine(base, checks(['pending', 'success']), null).words, '1 of 2 checks running');
  const ok = { ...base, reviewers: [{ name: 'Iris', approved: true, changes_requested: false, avatar_url: null, reviewed_at: null }] };
  assert.deepEqual(prStatusLine(ok, checks(['success']), null), { words: 'Ready to merge', tone: 'success', next: 'merge', failingUrl: null, blocked: null });
  assert.equal(prStatusLine(base, null, null).next, 'review');
  assert.equal(prStatusLine(base, null, null).words, 'Waiting for review');
  assert.equal(prStatusLine(base, null, null).blocked, 'No approval yet');
  assert.equal(prStatusLine({ ...base, state: 'merged' } as PrDetail, null, null).next, 'none');
});

test('a failing forge rule (not CI) blocks Merge even with an approval; tasks never do', () => {
  const ok = { ...base, reviewers: [{ name: 'Iris', approved: true, changes_requested: false, avatar_url: null, reviewed_at: null }] };
  const rules = [
    { key: 'minimum_approvals', label: 'At least 2 approvals', passed: false, detail: '1 of 2 approvals' },
    { key: 'all_builds_passed', label: 'All builds passed', passed: false },
  ];
  const s = prStatusLine({ ...ok, merge_checks: rules, task_count: { open: 1, resolved: 0 } } as PrDetail, checks(['success']), null);
  assert.deepEqual(s, { words: 'Merge blocked · At least 2 approvals', tone: 'warning', next: 'review', failingUrl: null, blocked: 'At least 2 approvals' });
  // Only the CI rule fails (the checks line already says it), and an open task: ready.
  const ci = prStatusLine({ ...ok, merge_checks: [rules[1]], task_count: { open: 1, resolved: 0 } } as PrDetail, checks(['success']), null);
  assert.equal(ci.next, 'merge');
});

test('Review is the primary only while it is your next step; otherwise one secondary', () => {
  const waiting = prStatusLine(base, null, null);
  assert.equal(reviewPlacement(base, waiting, null), 'primary');
  assert.equal(reviewPlacement(base, waiting, 'approved'), 'secondary'); // you reviewed: no primary, your verdict stays visible
  const failing = prStatusLine(base, checks(['failure']), null);
  assert.equal(reviewPlacement(base, failing, null), 'secondary');
  assert.equal(reviewPlacement({ ...base, state: 'merged' } as PrDetail, prStatusLine({ ...base, state: 'merged' } as PrDetail, null, null), null), 'none');
});

test('list rows say what the PR needs; the list opens on what needs you', () => {
  const pr = (n: number, extra: Partial<PrSummary>): PrSummary => ({ ...(base as PrSummary), number: n, ...extra });
  assert.equal(prRowWord(pr(1, { ci_status: 'failure' })).word, 'Checks failing');
  // "Review requested" only when it asks YOU; someone else's pending review is calm.
  assert.deepEqual(prRowWord(pr(1, { asks_me: true, review: { status: 'waiting', approvals: 0 } })), { word: 'Review requested', tone: 'warning' });
  assert.deepEqual(prRowWord(pr(1, { review: { status: 'waiting', approvals: 0 } })), { word: 'Waiting for review', tone: 'calm' });
  assert.equal(prRowWord(pr(1, { state: 'merged' })).word, 'Merged');
  // The header's word for the same state (design review 2, N7): approved reads "Ready to merge", running checks first.
  assert.deepEqual(prRowWord(pr(1, { review: { status: 'approved', approvals: 1 } })), { word: 'Ready to merge', tone: 'success' });
  assert.equal(prRowWord(pr(1, { ci_status: 'pending', review: { status: 'approved', approvals: 1 } })).word, 'Checks running');
  const list = [pr(1, {}), pr(2, { asks_me: true }), pr(3, { ci_status: 'failure', is_mine: true })];
  assert.equal(firstNeedingPr(list, (p) => !!p.is_mine)?.number, 3);
  assert.equal(firstNeedingPr(list.slice(0, 2), (p) => !!p.is_mine)?.number, 2);
  // Waiting on someone else's review does not need you.
  assert.equal(firstNeedingPr([pr(1, {}), pr(2, { review: { status: 'waiting', approvals: 0 } })], () => false)?.number, 1);
  assert.equal(firstNeedingPr([pr(9, {})], () => false)?.number, 9);
  assert.equal(firstNeedingPr([], () => false), null);
});

test('needs you: a review asked of you, or your PR with failing checks or changes requested', () => {
  const pr = (extra: Partial<PrSummary>): PrSummary => ({ ...(base as PrSummary), ...extra });
  assert.equal(needsYou(pr({ asks_me: true }), false), true);
  assert.equal(needsYou(pr({ ci_status: 'failing' }), true), true);
  assert.equal(needsYou(pr({ review: { status: 'changes_requested', approvals: 0 } }), true), true);
  assert.equal(needsYou(pr({ ci_status: 'failing' }), false), false, "someone else's failing CI");
  assert.equal(needsYou(pr({ review: { status: 'waiting', approvals: 0 } }), false), false);
  assert.equal(needsYou(pr({ asks_me: true, state: 'merged' }), false), false, 'closed PRs need nobody');
});

test('unreadable CI is never calm or ready (G-345)', () => {
  const ok = { ...base, reviewers: [{ name: 'Iris', approved: true, changes_requested: false, avatar_url: null, reviewed_at: null }] };
  const unknown = { ci: { state: 'unknown', total: 0, passed: 0, failed: 0, url: null }, checks: [] } as PrChecksResp;
  assert.deepEqual(prStatusLine(ok, unknown, null), { words: 'Checks couldn’t be read', tone: 'warning', next: 'review', failingUrl: null, blocked: 'Checks unknown' });
  assert.deepEqual(prRowWord({ ...(base as PrSummary), ci_status: 'unknown' }), { word: 'Checks unknown', tone: 'warning' });
});

test('an approved PR with a known CI state remains blocked while the per-check read is unavailable', () => {
  const approved = { ...base, approved_by: ['Iris'] };
  assert.equal(prStatusLine({ ...approved, ci_status: 'failure' }, null, null).next, 'fix-checks');
  assert.equal(prStatusLine({ ...approved, ci_status: 'pending' }, null, null).next, 'review');
  assert.equal(prStatusLine({ ...approved, ci_status: 'unknown' }, null, null).blocked, 'Checks unknown');
  assert.equal(prStatusLine({ ...approved, ci_status: 'failure' }, checks(['success']), null).next, 'merge');
});
