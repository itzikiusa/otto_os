// OT-14.28: Count new commits by verified ancestry instead of timestamp order.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  countCommitsByAncestry,
  mergeAncestryCommits,
  unseenDetailText,
  unseenHead,
  unseenText,
  type AncestryCommit,
} from '../src/modules/git/pr-merge-gate.ts';

const full = (prefix: string): string => `${prefix}${'0'.repeat(40 - prefix.length)}`;

test('OT-14.28: synthetic A -> B -> C where B is dated BEFORE A counts 2 by verified ancestry', () => {
  // Even with inverted timestamps (B older than A) and shuffled array order,
  // verified parent links C -> B -> A must report exactly 2 new commits.
  const A = full('aaaa1111');
  const B = full('bbbb2222');
  const C = full('cccc3333');
  const root = full('00001111');
  const commits: (AncestryCommit & { date: string })[] = [
    { sha: B, date: '2025-01-01T00:00:00Z', parents: [A] },
    { sha: C, date: '2026-06-02T12:00:00Z', parents: [B] },
    { sha: A, date: '2026-06-01T12:00:00Z', parents: [root] },
  ];

  const u = unseenHead(C, A, commits);
  assert.equal(u.status, 'stale');
  assert.equal(u.moved, true);
  assert.equal(u.count, 2);
  assert.equal(u.countReason, null);
  assert.equal(unseenText(u), '2 new commits since you opened this diff');
});

test('OT-14.28: trusted comparison A..C returns exact ahead count, or count unknown on truncation/rewrite', () => {
  const A = full('aaaa1111');
  const C = full('cccc3333');

  const ok = unseenHead(C, A, null, { base: A, head: C, aheadBy: 2, isAncestor: true });
  assert.equal(ok.status, 'stale');
  assert.equal(ok.moved, true);
  assert.equal(ok.count, 2);
  assert.equal(unseenText(ok), '2 new commits since you opened this diff');

  const truncated = unseenHead(C, A, null, { base: A, head: C, aheadBy: 2, isAncestor: true, truncated: true });
  assert.equal(truncated.moved, true);
  assert.equal(truncated.count, null);
  assert.equal(truncated.countReason, 'truncated');
  assert.match(unseenText(truncated), /count unknown/i);
  assert.match(unseenDetailText(truncated), /incomplete|unknown/i);

  const rewritten = unseenHead(C, A, null, { base: A, head: C, aheadBy: 2, isAncestor: false });
  assert.equal(rewritten.moved, true);
  assert.equal(rewritten.count, null);
  assert.equal(rewritten.countReason, 'rewritten');
  assert.match(unseenText(rewritten), /count unknown/i);
  assert.match(unseenDetailText(rewritten), /rewritten|force-pushed/i);
});

test('OT-14.28: commits without verified parent metadata never fall back to timestamp sorting', () => {
  const A = full('aaaa1111');
  const B = full('bbbb2222');
  const C = full('cccc3333');
  const commitsNoParents = [
    { sha: A, date: '2026-06-01T10:00:00Z' },
    { sha: B, date: '2026-06-01T11:00:00Z' },
    { sha: C, date: '2026-06-01T12:00:00Z' },
  ];

  const u = unseenHead(C, A, commitsNoParents);
  assert.equal(u.status, 'stale');
  assert.equal(u.moved, true);
  assert.equal(u.count, null);
  assert.equal(u.countReason, 'ancestry-unavailable');
  assert.equal(unseenText(u), 'New commits since you opened this diff (count unknown)');
});

test('OT-14.28: merge commit inside A..C counts commits reachable from C and not from A', () => {
  // E <- A <- B <- C (merge of B and D), where E <- D
  // Commits in A..C = {C, B, D} => 3
  const E = full('eeee0000');
  const A = full('aaaa1111');
  const B = full('bbbb2222');
  const D = full('dddd4444');
  const C = full('cccc3333');
  const commits: AncestryCommit[] = [
    { sha: C, parents: [B, D] },
    { sha: B, parents: [A] },
    { sha: D, parents: [E] },
    { sha: A, parents: [E] },
    { sha: E, parents: [] },
  ];
  const res = countCommitsByAncestry(C, A, commits);
  assert.deepEqual(res, { count: 3, reason: null });
});

test('OT-14.28: rewritten branch sharing common ancestor E proves A is not an ancestor of C', () => {
  // Old branch: E <- A; Rewritten branch: E <- B2 <- C
  const E = full('eeee0000');
  const A = full('aaaa1111');
  const B2 = full('bbbb9999');
  const C = full('cccc3333');
  const commits: AncestryCommit[] = [
    { sha: C, parents: [B2] },
    { sha: B2, parents: [E] },
    { sha: A, parents: [E] },
    { sha: E, parents: [] },
  ];

  const u = unseenHead(C, A, commits);
  assert.equal(u.status, 'stale');
  assert.equal(u.moved, true);
  assert.equal(u.count, null);
  assert.equal(u.countReason, 'rewritten');
  assert.match(unseenText(u), /count unknown/i);
});

test('OT-14.28: truncated history missing intermediate commit B returns truncated & count unknown', () => {
  const A = full('aaaa1111');
  const B = full('bbbb2222');
  const C = full('cccc3333');
  // B is missing from the commit list (truncated)
  const commits: AncestryCommit[] = [
    { sha: C, parents: [B] },
    { sha: A, parents: [] },
  ];
  const u = unseenHead(C, A, commits);
  assert.equal(u.moved, true);
  assert.equal(u.count, null);
  assert.equal(u.countReason, 'truncated');
  assert.match(unseenText(u), /count unknown/i);
});

test('OT-14.28: boundary slice [B, C] where B.parents=[A] still proves 2 commits', () => {
  const A = full('aaaa1111');
  const B = full('bbbb2222');
  const C = full('cccc3333');
  const commits: AncestryCommit[] = [
    { sha: C, parents: [B] },
    { sha: B, parents: [A] },
  ];
  const u = unseenHead(C, A, commits);
  assert.equal(u.moved, true);
  assert.equal(u.count, 2);
  assert.equal(u.countReason, null);
});

test('OT-14.28: mergeAncestryCommits enriches parentless PR commits from local git log', () => {
  const A = full('aaaa1111');
  const B = full('bbbb2222');
  const C = full('cccc3333');
  const prCommits = [{ sha: A }, { sha: B }, { sha: C }];
  const localLog = [
    { sha: C, parents: [B] },
    { sha: B, parents: [A] },
    { sha: A, parents: [] },
  ];
  const merged = mergeAncestryCommits(prCommits, localLog);
  const u = unseenHead(C, A, merged);
  assert.equal(u.moved, true);
  assert.equal(u.count, 2);
});
