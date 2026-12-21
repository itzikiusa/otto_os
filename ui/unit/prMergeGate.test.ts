// Merging what you didn't read (modules/git/pr-merge-gate.ts): the merge
// dialog distinguishes three states (unread, matched, stale), counts unseen
// commits strictly by verified ancestry (never timestamp order), and uses
// provider-accurate strategy labels (pr-merge-strategy.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { countCommitsByAncestry, sameHead, unseenHead, unseenText, type AncestryCommit } from '../src/modules/git/pr-merge-gate.ts';
import { resolveViewedRevision, type ViewedDiffRevision } from '../src/modules/git/pr-head-follow.ts';
import { mergeStrategies, strategyMenuLabel } from '../src/modules/git/pr-merge-strategy.ts';
import { componentFunctions } from './componentFunctions.ts';

const sha = (prefix: string): string => `${prefix}${'0'.repeat(40 - prefix.length)}`;
const c = (prefix: string, parents?: string[]): AncestryCommit => ({
  sha: sha(prefix),
  short_sha: prefix.slice(0, 7),
  ...(parents !== undefined ? { parents: parents.map(sha) } : {}),
});

test('heads compare across Bitbucket abbreviations, never on empty', () => {
  assert.ok(sameHead('c1fac680', 'c1fac6800000000000000000000000000000000'));
  assert.ok(sameHead('C1FAC680', 'c1fac680'));
  assert.ok(!sameHead('c1fac680', 'c7e57a11'));
  assert.ok(!sameHead('', ''));
});

test('OT-14.01: distinguishes unread PR from a reviewed head that still matches', () => {
  const matched = unseenHead('c1fac680', 'c1fac680aaaa', null);
  assert.equal(matched.status, 'matched');
  assert.equal(matched.moved, false);
  assert.equal(matched.count, null);
  assert.equal(unseenText(matched), 'Reviewed diff matches current head');

  for (const [live, reviewed] of [
    ['c1fac680', ''],
    ['c1fac680', null],
    [null, 'c1fac680'],
  ] as const) {
    const unread = unseenHead(live, reviewed, null);
    assert.equal(unread.status, 'unread');
    assert.equal(unread.moved, false);
    assert.equal(unread.count, null);
    assert.equal(unseenText(unread), 'Diff not loaded before opening Merge');
  }
});

test('a push after the diff was read is caught and counted from verified parent ancestry (any order)', () => {
  // b0000000 <- c1fac680 <- a2222222 <- a3333333 (unordered array)
  const commits = [
    c('a3333333', ['a2222222']),
    c('c1fac680', ['b0000000']),
    c('a2222222', ['c1fac680']),
    c('b0000000', []),
  ];
  const u = unseenHead(sha('a3333333'), sha('c1fac680'), commits);
  assert.equal(u.status, 'stale');
  assert.equal(u.moved, true);
  assert.equal(u.count, 2);
  assert.equal(u.countReason, null);
  assert.equal(unseenText(u), '2 new commits since you opened this diff');
  assert.equal(unseenText(unseenHead(sha('a3333333'), sha('a2222222'), commits)), '1 new commit since you opened this diff');
});

test('unknown count: commits not loaded, missing parents, or rewritten history show "count unknown"', () => {
  const noCommits = unseenHead('a3333333', 'c1fac680', null);
  assert.equal(noCommits.status, 'stale');
  assert.equal(noCommits.moved, true);
  assert.equal(noCommits.count, null);
  assert.equal(noCommits.countReason, 'ancestry-unavailable');
  assert.match(unseenText(noCommits), /count unknown/i);

  const rewritten = unseenHead(sha('a3333333'), sha('deadbeef'), [c('a3333333', [])]);
  assert.equal(rewritten.status, 'stale');
  assert.equal(rewritten.moved, true);
  assert.equal(rewritten.count, null);
  assert.equal(rewritten.countReason, 'rewritten');
  assert.equal(unseenText(rewritten), 'New commits since you opened this diff (count unknown)');
});

test('Bitbucket calls its "rebase" what it is: a fast-forward', () => {
  assert.deepEqual(mergeStrategies('bitbucket').map((o) => [o.value, o.label]), [['merge', 'Merge commit'], ['squash', 'Squash'], ['rebase', 'Fast-forward']]);
  assert.deepEqual(mergeStrategies('github').map((o) => o.label), ['Merge commit', 'Squash', 'Rebase']);
  assert.deepEqual(mergeStrategies(null).map((o) => o.label), ['Merge commit', 'Squash', 'Rebase']);
  assert.equal(strategyMenuLabel('bitbucket', 'rebase'), 'Fast-forward merge');
  assert.equal(strategyMenuLabel('gitlab', 'rebase'), 'Rebase and merge');
  assert.equal(strategyMenuLabel('bitbucket', 'squash'), 'Squash and merge');
});

test('a truncated commit list or a shared short prefix cannot establish how many commits are unseen', () => {
  const partial = [c('c1fac680', []), c('a2222222', ['c1fac680'])];
  assert.equal(unseenHead(sha('a3333333'), sha('c1fac680'), partial).count, null);
  assert.equal(unseenHead(sha('a3333333'), sha('c1fac680'), partial).countReason, 'truncated');
  assert.equal(unseenHead(sha('a2222222'), sha('c1fac68f'), partial).count, null);
});

test('OT-14.28 regression: ambiguous short reviewed prefix with two full SHAs returns unknown count + stale warning (never boundary shortcut)', () => {
  const reviewedPrefix = 'aabbccdd';
  const shaZeros = `aabbccdd${'0'.repeat(32)}`;
  const shaOnes = `aabbccdd${'1'.repeat(32)}`;
  const liveC = `cccccccc${'2'.repeat(32)}`;

  // Exact Codex reproduction: both colliding SHAs exist in graph; live C points only to shaOnes.
  const commits: AncestryCommit[] = [
    { sha: shaZeros, parents: [] },
    { sha: shaOnes, parents: [] },
    { sha: liveC, parents: [shaOnes] },
  ];
  const direct = countCommitsByAncestry(liveC, reviewedPrefix, commits);
  assert.equal(direct.count, null, 'ambiguous prefix must NOT count 1 via boundary shortcut');
  assert.equal(direct.reason, 'ancestry-unavailable');

  const gate = unseenHead(liveC, reviewedPrefix, commits);
  assert.equal(gate.status, 'stale');
  assert.equal(gate.moved, true);
  assert.equal(gate.count, null);
  assert.equal(gate.countReason, 'ancestry-unavailable');
  assert.equal(unseenText(gate), 'New commits since you opened this diff (count unknown)');

  // Also ambiguous when both colliding SHAs only appear as parent references outside the node list.
  const boundaryOnly: AncestryCommit[] = [
    { sha: liveC, parents: [shaOnes] },
    { sha: `dddddddd${'3'.repeat(32)}`, parents: [shaZeros] },
  ];
  const gateBoundary = unseenHead(liveC, reviewedPrefix, boundaryOnly);
  assert.equal(gateBoundary.status, 'stale');
  assert.equal(gateBoundary.count, null);
  assert.equal(gateBoundary.countReason, 'ancestry-unavailable');

  // Even when live equals one of the two colliding commits, an ambiguous short prefix stays stale.
  const samePrefixLive = unseenHead(shaOnes, reviewedPrefix, commits);
  assert.equal(samePrefixLive.status, 'stale');
  assert.equal(samePrefixLive.moved, true);
  assert.equal(samePrefixLive.count, null);
});

test('OT-14.01 regression: followHead refresh while Files tab is hidden preserves viewed head A for Merge until Files is actually viewed', async () => {
  const headA = sha('aaaa1111');
  const headB = sha('bbbb2222');
  const baseA = sha('baseaaaa');

  // 1. User reads Files at A -> viewedRev records A.
  let viewed: ViewedDiffRevision = { headSha: '', baseSha: null };
  viewed = resolveViewedRevision(viewed, {
    filesVisible: true,
    diffLoaded: true,
    diffHead: headA,
    diffBaseSha: baseA,
    autoFollowed: false,
  });
  assert.equal(viewed.headSha, headA);
  assert.equal(viewed.baseSha, baseA);

  // 2. User switches to Timeline (filesVisible=false); periodic refresh follows push B.
  //    Background diffHead moves to B, but viewedRev MUST stay pinned to A.
  viewed = resolveViewedRevision(viewed, {
    filesVisible: false,
    diffLoaded: true,
    diffHead: headB,
    diffBaseSha: baseA,
    autoFollowed: true,
  });
  assert.equal(viewed.headSha, headA, 'hidden auto-follow must not overwrite viewed head A');

  // Opening Merge from Timeline compares viewed A against live B -> stale!
  const gateWhileHidden = unseenHead(headB, viewed.headSha, [
    { sha: headB, parents: [headA] },
    { sha: headA, parents: [] },
  ]);
  assert.equal(gateWhileHidden.status, 'stale');
  assert.equal(gateWhileHidden.moved, true);
  assert.equal(gateWhileHidden.count, 1);

  // 3. Drive PrDetail.svelte's real loadDiff + followHead + selectTab directly:
  const prDetailUrl = new URL('../src/modules/git/PrDetail.svelte', import.meta.url);
  const st = componentFunctions(prDetailUrl, ['loadDiff', 'followHead', 'applyPending', 'selectTab'], {
    repoId: 'r1',
    number: 7,
    disposed: false,
    activeTab: 'timeline',
    compactInfoOpen: false,
    diffAbort: null,
    diffLoading: false,
    diffError: null,
    diffAsked: '',
    diff: { files: [] },
    diffHead: headA,
    diffBaseSha: baseA,
    diffAutoFollowed: false,
    viewedRev: { headSha: headA, baseSha: baseA },
    pr: { number: 7, head_sha: headB, target_branch: 'main' },
    commits: [{ sha: headA }],
    pending: null,
    headNote: null,
    tabKey: () => 'otto_pr_tab_r1_7',
    viewport: { isShort: false },
    localStorage: { setItem() {} },
    invalidatePr() {},
    load: async (_r: string, _n: number, _q: boolean, _f: boolean, autoFollow: boolean) => {
      return st.loadDiff('r1', 7, autoFollow);
    },
    loadCommits: async () => { st.commits = [{ sha: headA }, { sha: headB }]; },
    prDiffSummary: async () => ({ files: [] }),
    prDiffHead: () => headB,
    prIgnoreWhitespace: () => false,
    extractDiffRevisionMeta: () => ({ headSha: headB, baseSha: baseA, reportedTotalFiles: 0, omittedPaths: [] }),
    extractPrRevisionMeta: () => ({ headSha: headB, baseSha: baseA }),
    findTargetBranchSha: () => baseA,
    api: { bg: { get: async () => [] } },
    AbortController,
    isAbortError: () => false,
    loadErrorText: String,
    headMovedLabel: (n: number | null) => `${n} new commit · files updated`,
    newCommitCount: () => 1,
  });

  await st.followHead('r1', 7);
  assert.equal(st.diffHead, headB, 'background diff cache updated to B');
  assert.equal(st.diffAutoFollowed, true, 'marked as background auto-follow');
  // Re-evaluating the viewed revision while still on Timeline preserves A:
  st.viewedRev = resolveViewedRevision(st.viewedRev, {
    filesVisible: st.activeTab === 'code',
    diffLoaded: !!st.diff && !st.diffLoading && !st.diffError,
    diffHead: st.diffHead,
    diffBaseSha: st.diffBaseSha,
    autoFollowed: st.diffAutoFollowed,
  });
  assert.equal(st.viewedRev.headSha, headA, 'PrDetail preserves A until Files tab is actually viewed');

  // 4. Reviewer switches back to Files ('code'): diffAutoFollowed clears and viewedRev advances to B.
  st.selectTab('code');
  assert.equal(st.diffAutoFollowed, false);
  st.viewedRev = resolveViewedRevision(st.viewedRev, {
    filesVisible: st.activeTab === 'code',
    diffLoaded: !!st.diff && !st.diffLoading && !st.diffError,
    diffHead: st.diffHead,
    diffBaseSha: st.diffBaseSha,
    autoFollowed: st.diffAutoFollowed,
  });
  assert.equal(st.viewedRev.headSha, headB);
  assert.equal(unseenHead(headB, st.viewedRev.headSha, null).status, 'matched');
});
