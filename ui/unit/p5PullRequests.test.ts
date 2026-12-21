// Comprehensive Pass 5 Pull Request unit tests covering ALL 21 tasks
// (OT-14.04 through OT-14.27). Every test exercises a fixture PR with a second
// head arriving during review and verifies that all actions retain their
// intended revision or request explicit reconfirmation.
// Zero .svelte source scraping (pure behavioral assertions).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { FileDiff, PrChecksResp, PrComment, PrCommit, PrDetail } from '../src/lib/api/types';
import {
  detectInheritedFeatureCommits,
  explainLocalVsProviderDiff,
  groupFilesBySubsystem,
  identifyGeneratedAndSourcePairs,
  loadFileGroupMode,
  saveFileGroupMode,
  suggestPrSplits,
  verifyInheritedCommitActionRevision,
  verifySplitPlanRevision,
  verifySubsystemActionRevision,
} from '../src/modules/git/prDiffIntelligence.ts';
import {
  applyClosedIssueFix,
  applyTitleTaskAlignment,
  checkTitleTaskConsistency,
  detectClosedIssueReferences,
  loadSelectedDraftingProvider,
  refreshAgentDraftPreservingManualEdits,
  resolveMergedSectionConflict,
  saveSelectedDraftingProvider,
  summarizeLargePrForProvider,
  verifyLargePrSummaryRevision,
} from '../src/modules/git/prDraftHygiene.ts';
import {
  buildReviewerHandoffSummary,
  classifyReviewerVerdicts,
  computePrWaitTimes,
  findPostPushReplies,
  findUnansweredQuestions,
  formatWaitDuration,
  verifyHandoffRevision,
  verifyQuestionActionRevision,
} from '../src/modules/git/prReviewSignals.ts';
import {
  describeMergeStrategyEffects,
  detectDuplicateMergedPatch,
  evaluateSubmissionPermissions,
  explainSyntheticMergeCi,
  getForgeReviewCapabilities,
  linkRevertedPrEvidence,
  previewReviewerNotificationRecipients,
  verifyDuplicateActionRevision,
  verifyReviewerUpdateRevision,
} from '../src/modules/git/prForgeGovernance.ts';
import { createRevisionPin, evaluateRevisionPin } from '../src/modules/git/prRevisionGuard.ts';

const HEAD_1 = '1111aaa000000000000000000000000000000001';
const HEAD_2 = '2222bbb000000000000000000000000000000002';
const BASE_1 = 'aaaa111000000000000000000000000000000001';
const BASE_2 = 'bbbb222000000000000000000000000000000002';

function makeFile(path: string, added = 10, deleted = 2, lines?: { origin: 'add' | 'del' | 'context'; content: string }[]): FileDiff {
  return {
    path,
    old_path: null,
    is_binary: false,
    added,
    deleted,
    hunks: lines
      ? [
          {
            header: '@@ -1,2 +1,2 @@',
            lines: lines.map((l, i) => ({
              origin: l.origin,
              content: l.content,
              old_line: l.origin === 'add' ? null : i + 1,
              new_line: l.origin === 'del' ? null : i + 1,
            })),
          },
        ]
      : [],
  };
}

function makePr(overrides: Partial<PrDetail> = {}): PrDetail {
  return {
    number: 42,
    title: 'PROJ-124: Harden billing checkout flow',
    author: 'author-dev',
    state: 'open',
    source_branch: 'feat/PROJ-124-billing',
    target_branch: 'main',
    updated_at: '2026-12-20T16:00:00Z',
    created_at: '2026-12-20T10:00:00Z',
    url: 'https://github.com/org/repo/pull/42',
    head_sha: HEAD_1,
    description_md: '## Summary\nHardens checkout retries.',
    comments: [],
    approved_by: [],
    reviewers: [],
    mergeable: true,
    ...overrides,
  };
}

function installMockStorage(): Map<string, string> {
  const store = new Map<string, string>();
  const storage = {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => { store.set(k, String(v)); },
    removeItem: (k: string) => { store.delete(k); },
    clear: () => { store.clear(); },
    key: (i: number) => [...store.keys()][i] ?? null,
    get length() { return store.size; },
  };
  Object.defineProperty(globalThis, 'localStorage', { value: storage, configurable: true });
  return store;
}

// ── OT-14.04: Suggest splitting a PR along independent change groups ────────

test('OT-14.04: suggests splitting independent change groups and requests reconfirmation when a second head arrives', () => {
  const files = [
    makeFile('crates/otto-git/src/providers/github.rs', 80, 10),
    makeFile('crates/otto-git/src/providers/gitlab.rs', 40, 5),
    makeFile('docs/features/git.md', 30, 0),
    makeFile('ui/src/modules/usage/UsageChart.svelte', 65, 12),
  ];

  const plan = suggestPrSplits({
    headSha: HEAD_1,
    sourceBranch: 'feat/mixed-pr',
    prTitle: 'Mixed git + usage + docs updates',
    files,
    commitTouches: [
      { sha: 'c100000000000000000000000000000000000001', subject: 'Update git providers', files: ['crates/otto-git/src/providers/github.rs', 'crates/otto-git/src/providers/gitlab.rs'] },
      { sha: 'c200000000000000000000000000000000000002', subject: 'Fix usage chart', files: ['ui/src/modules/usage/UsageChart.svelte'] },
      { sha: 'c300000000000000000000000000000000000003', subject: 'Document git flow', files: ['docs/features/git.md'] },
    ],
  });

  assert.equal(plan.shouldSplit, true);
  assert.equal(plan.groups.length, 3);
  assert.equal(plan.revisionPin.expectedHeadSha, HEAD_1);

  // Action against intended revision passes directly; second head arriving requires reconfirmation.
  const sameRev = verifySplitPlanRevision(plan, HEAD_1);
  assert.equal(sameRev.retainsIntendedRevision, true);
  assert.equal(sameRev.needsReconfirmation, false);

  const movedRev = verifySplitPlanRevision(plan, HEAD_2);
  assert.equal(movedRev.retainsIntendedRevision, false);
  assert.equal(movedRev.needsReconfirmation, true);
  assert.match(movedRev.headline, /1111aaa → 2222bbb/);
});

// ── OT-14.05: Warn about commits accidentally inherited from another branch ─

test('OT-14.05: warns about commits accidentally inherited from another feature branch, withholds --onto for mixed merges, and guards remediation on second head', () => {
  const inheritedSha = '9999eee000000000000000000000000000000009';
  // 1. Pure inherited sibling prefix -> safe concrete `git rebase --onto` boundary.
  const purePrefix = detectInheritedFeatureCommits({
    headSha: HEAD_1,
    sourceBranch: 'feat/PROJ-124-billing',
    targetBranch: 'main',
    prTitle: 'PROJ-124: Harden billing checkout',
    commits: [
      { sha: inheritedSha, short_sha: '9999eee', author: 'other-dev', date: '2026-12-20T09:00:00Z', subject: 'Add formatter' },
      { sha: HEAD_1, short_sha: '1111aaa', author: 'author-dev', date: '2026-12-20T10:00:00Z', subject: 'PROJ-124: Harden billing checkout' },
    ],
    siblingBranchCommits: { 'feat/PAY-88-stripe': [inheritedSha] },
  });
  assert.equal(purePrefix.hasInheritedCommits, true);
  assert.equal(purePrefix.findings[0].reason, 'sibling_branch_ancestry');
  assert.equal(purePrefix.findings[0].suspectedBranch, 'feat/PAY-88-stripe');
  assert.equal(purePrefix.remediationCommand, 'git rebase --onto origin/main 9999eee feat/PROJ-124-billing');
  assert.equal(verifyInheritedCommitActionRevision(purePrefix, HEAD_1).retainsIntendedRevision, true);
  assert.equal(verifyInheritedCommitActionRevision(purePrefix, HEAD_2).needsReconfirmation, true);

  // 2. Mixed feature merge after own commit -> MUST NOT suggest `--onto` (would drop own commit A).
  const mixedMerge = detectInheritedFeatureCommits({
    headSha: HEAD_1,
    sourceBranch: 'feat/PROJ-124-billing',
    targetBranch: 'main',
    prTitle: 'PROJ-124: Harden billing checkout',
    commits: [
      { sha: 'aaaa111000000000000000000000000000000001', short_sha: 'aaaa111', author: 'author-dev', date: '2026-12-20T09:00:00Z', subject: 'PROJ-124: Own commit A' },
      { sha: '8888ddd000000000000000000000000000000008', short_sha: '8888ddd', author: 'author-dev', date: '2026-12-20T09:30:00Z', subject: "Merge branch 'feat/other-experiment' into feat/PROJ-124-billing" },
      { sha: HEAD_1, short_sha: '1111aaa', author: 'author-dev', date: '2026-12-20T10:00:00Z', subject: 'PROJ-124: Own commit B' },
    ],
  });
  assert.equal(mixedMerge.hasInheritedCommits, true);
  assert.equal(mixedMerge.findings[0].reason, 'feature_merge_commit');
  assert.equal(mixedMerge.remediationCommand, null);
  assert.match(mixedMerge.summary, /cherry-pick|own commits/i);
});

// ── OT-14.06: Explain differences between the local diff and provider diff ──

test('OT-14.06: explains local vs provider diff discrepancies including a second remote head arriving during review', () => {
  const report = explainLocalVsProviderDiff({
    targetBranch: 'main',
    local: {
      headSha: HEAD_1,
      comparisonMode: 'two_dot',
      ignoreWhitespace: true,
      uncommittedPaths: ['src/scratch.ts'],
      files: [makeFile('src/a.ts', 12, 4), makeFile('src/local-only.ts', 5, 0)],
    },
    provider: {
      headSha: HEAD_2,
      comparisonMode: 'three_dot',
      ignoreWhitespace: false,
      truncated: true,
      files: [makeFile('src/a.ts', 18, 4), makeFile('src/remote-push.ts', 22, 1)],
    },
  });

  assert.equal(report.hasDifferences, true);
  assert.deepEqual(report.localOnlyPaths, ['src/local-only.ts']);
  assert.deepEqual(report.providerOnlyPaths, ['src/remote-push.ts']);
  assert.equal(report.lineCountMismatches.length, 1);

  const kinds = new Set(report.discrepancies.map((d) => d.kind));
  assert.ok(kinds.has('remote_ahead_of_local'));
  assert.ok(kinds.has('uncommitted_local_changes'));
  assert.ok(kinds.has('two_dot_vs_three_dot_base_drift'));
  assert.ok(kinds.has('whitespace_mode_mismatch'));
  assert.ok(kinds.has('provider_truncation'));

  // Pin targets HEAD_2; confirming an action drafted for HEAD_1 against HEAD_2 requests reconfirmation.
  const revCheck = evaluateRevisionPin(createRevisionPin(HEAD_1), report.revisionPin.expectedHeadSha, undefined, 'syncing diff');
  assert.equal(revCheck.needsReconfirmation, true);
});

// ── OT-14.07: Detect references to closed issues in a generated description ─

test('OT-14.07: detects closed-issue references in a generated description and guards applying fixes on head move', () => {
  const desc = '## Summary\nFixes #101 and references PROJ-55.\n\n```ts\n// Fixes #999 (inside code block ignored)\n```\nCloses #102';
  const scan = detectClosedIssueReferences(
    desc,
    [
      { key: '#101', state: 'closed', title: 'Old login bug' },
      { key: 'PROJ-55', state: 'done', title: 'Completed billing epic' },
      { key: '#102', state: 'open', title: 'Active task' },
      { key: '#999', state: 'closed', title: 'Ignored in code fence' },
    ],
    HEAD_1,
  );

  assert.equal(scan.hasClosedReferences, true);
  assert.equal(scan.closedFindings.length, 2);
  assert.equal(scan.closedFindings[0].issueKey, '#101');
  assert.equal(scan.closedFindings[0].isClosingKeyword, true);
  assert.equal(scan.closedFindings[0].suggestedReplacement, 'Related to #101');
  assert.equal(scan.closedFindings[1].issueKey, 'PROJ-55');

  // Same head -> applies cleanly.
  const okFix = applyClosedIssueFix({
    description: desc,
    finding: scan.closedFindings[0],
    mode: 'downgrade_to_related',
    revisionPin: scan.revisionPin,
    liveHeadSha: HEAD_1,
  });
  assert.equal(okFix.applied, true);
  assert.match(okFix.description, /Related to #101/);

  // Second head arrived -> refuses silent write and requests reconfirmation.
  const blockedFix = applyClosedIssueFix({
    description: desc,
    finding: scan.closedFindings[0],
    mode: 'downgrade_to_related',
    revisionPin: scan.revisionPin,
    liveHeadSha: HEAD_2,
  });
  assert.equal(blockedFix.applied, false);
  assert.equal(blockedFix.verdict.needsReconfirmation, true);
});

// ── OT-14.08: Preserve manual PR edits when refreshing agent-drafted sections ─

test('OT-14.08: preserves manual edits and added sections when refreshing agent-drafted sections across a second head', () => {
  const prevAgent = '## Summary\nInitial summary for head 1.\n\n## Testing\nRan unit tests.\n\n## Rollout\nStandard deploy.';
  const userEdited =
    '## Summary\nInitial summary for head 1.\n\n## Testing\nRan unit tests + manual staging checkout verification.\n\n## Rollout\nHold behind billing_v2 flag.\n\n## Reviewer notes\nPay close attention to idempotency key.';
  const incomingAgent =
    '## Summary\nUpdated summary including head 2 retry fix.\n\n## Testing\nRan unit tests.\n\n## Rollout\nRequires DB migration before deploy.';

  const merged = refreshAgentDraftPreservingManualEdits({
    previousAgentDraft: prevAgent,
    currentUserDraft: userEdited,
    incomingAgentDraft: incomingAgent,
    previousHeadSha: HEAD_1,
    incomingHeadSha: HEAD_2,
    liveHeadSha: HEAD_2,
  });

  // Head moved -> verdict requests explicit reconfirmation for the refresh.
  assert.equal(merged.verdict.needsReconfirmation, true);
  // Untouched Summary refreshed from incoming agent draft.
  assert.ok(merged.refreshedAgentKeys.includes('summary'));
  assert.match(merged.mergedDescription, /Updated summary including head 2 retry fix/);
  // Manual Testing edit and manually added Reviewer notes preserved verbatim.
  assert.ok(merged.preservedManualKeys.includes('testing'));
  assert.ok(merged.preservedManualKeys.includes('reviewer notes'));
  assert.match(merged.mergedDescription, /manual staging checkout verification/);
  assert.match(merged.mergedDescription, /Pay close attention to idempotency key/);
  // Rollout was edited by both -> flagged as conflict, defaulting to manual text until resolved.
  assert.deepEqual(merged.conflictKeys, ['rollout']);
  assert.match(merged.mergedDescription, /Hold behind billing_v2 flag/);

  const resolvedBoth = resolveMergedSectionConflict(merged, 'rollout', 'append_both');
  assert.match(resolvedBoth, /Hold behind billing_v2 flag/);
  assert.match(resolvedBoth, /Requires DB migration before deploy/);
});

// ── OT-14.09: Preview reviewer notification recipients including team aliases ─

test('OT-14.09: previews notification recipients expanding team aliases, deduplicating members, excluding author, and guarding head moves', () => {
  const preview = previewReviewerNotificationRecipients({
    requestedReviewers: ['alice', '@org/platform', '@org/opaque-team'],
    prAuthor: 'author-dev',
    teamRosters: {
      '@org/platform': ['alice', 'bob', 'author-dev', 'carol'],
    },
    headSha: HEAD_1,
  });

  assert.deepEqual(preview.uniqueIndividualRecipients, ['alice', 'bob', 'carol']);
  assert.equal(preview.excludedAuthorHandle, 'author-dev');
  assert.deepEqual(preview.opaqueTeamAliases, ['@org/opaque-team']);
  assert.equal(preview.teamAliases.length, 2);
  assert.equal(preview.teamAliases[0].excludedAuthor, true);
  assert.equal(preview.teamAliases[1].rosterUnknown, true);

  assert.equal(verifyReviewerUpdateRevision(preview, HEAD_1).retainsIntendedRevision, true);
  assert.equal(verifyReviewerUpdateRevision(preview, HEAD_2).needsReconfirmation, true);
});

// ── OT-14.10: Offer a provider-specific checklist of missing submission permissions ─

test('OT-14.10: builds provider-specific missing submission permission checklists for GitHub, GitLab, and Bitbucket', () => {
  const gh = evaluateSubmissionPermissions({
    provider: 'github',
    headSha: HEAD_1,
    tokenScopes: ['read:user'],
    hasWriteAccess: false,
    ssoAuthorized: false,
    lastErrorStatus: 403,
    lastErrorMessage: 'Resource protected by organization SAML enforcement',
  });
  assert.equal(gh.canSubmit, false);
  assert.equal(gh.missingCount, 3);
  assert.ok(gh.items.some((i) => i.id === 'gh-sso' && i.status === 'missing'));

  const gl = evaluateSubmissionPermissions({
    provider: 'gitlab',
    headSha: HEAD_1,
    tokenScopes: ['read_api'],
    mergeChecks: [{ key: 'protected', label: 'Protected branch', passed: false, detail: 'Maintainer allowed to merge' }],
  });
  assert.equal(gl.canSubmit, false);
  assert.equal(gl.missingCount, 2);

  const bb = evaluateSubmissionPermissions({
    provider: 'bitbucket',
    headSha: HEAD_1,
    tokenScopes: ['pullrequest:write', 'repository:write'],
    hasWriteAccess: true,
  });
  assert.equal(bb.canSubmit, true);
  assert.equal(bb.missingCount, 0);

  // Submitting after fixing permissions still verifies whether a second head arrived.
  assert.equal(evaluateRevisionPin(gh.revisionPin, HEAD_2, undefined, 'retrying submission').needsReconfirmation, true);
});

// ── OT-14.11: Detect title references inconsistent with the linked task ─────

test('OT-14.11: detects inconsistent title task references and aligns title only when revision still matches', () => {
  const check = checkTitleTaskConsistency({
    title: 'PROJ-999: Fix checkout retry',
    linkedTaskKey: 'PROJ-124',
    sourceBranch: 'feat/PROJ-124-billing',
    headSha: HEAD_1,
  });

  assert.equal(check.consistent, false);
  assert.equal(check.kind, 'mismatched_key');
  assert.equal(check.suggestedTitle, 'PROJ-124: Fix checkout retry');

  const okAlign = applyTitleTaskAlignment({ consistency: check, liveHeadSha: HEAD_1 });
  assert.equal(okAlign.applied, true);
  assert.equal(okAlign.title, 'PROJ-124: Fix checkout retry');

  const staleAlign = applyTitleTaskAlignment({ consistency: check, liveHeadSha: HEAD_2 });
  assert.equal(staleAlign.applied, false);
  assert.equal(staleAlign.verdict.needsReconfirmation, true);
});

// ── OT-14.12: Let reviewers group files by subsystem instead of path ────────

test('OT-14.12: groups files by logical subsystem, persists mode safely, and guards bulk subsystem actions on head move', () => {
  installMockStorage();
  assert.equal(loadFileGroupMode(), 'path');
  saveFileGroupMode('subsystem');
  assert.equal(loadFileGroupMode(), 'subsystem');

  const files = [
    makeFile('crates/otto-git/src/providers/github.rs', 30, 5),
    makeFile('ui/src/modules/git/PrDetail.svelte', 15, 2),
    makeFile('ui/unit/p5PullRequests.test.ts', 90, 0),
    makeFile('docs/features/git.md', 12, 1),
  ];

  const grouped = groupFilesBySubsystem(files, {
    headSha: HEAD_1,
    codeownersText: '[Pull Requests]\n/crates/otto-git/ @git-team\n/ui/src/modules/git/ @git-team\n',
    viewed: new Set(['ui/src/modules/git/PrDetail.svelte']),
  });

  const prSub = grouped.groups.find((g) => g.name === 'Pull Requests');
  assert.ok(prSub, 'Expected CODEOWNERS section subsystem');
  assert.equal(prSub.files.length, 2);
  assert.equal(prSub.viewedCount, 1);

  assert.equal(verifySubsystemActionRevision(grouped, HEAD_1).retainsIntendedRevision, true);
  assert.equal(verifySubsystemActionRevision(grouped, HEAD_2).needsReconfirmation, true);
});

// ── OT-14.13: Identify generated files and their source inputs together ─────

test('OT-14.13: pairs generated files with source inputs and flags orphan edits and stale outputs', () => {
  const report = identifyGeneratedAndSourcePairs(
    [
      makeFile('proto/billing.proto'),
      makeFile('proto/billing.pb.go'),
      makeFile('ui/package-lock.json'), // orphan: ui/package.json missing
      makeFile('api/openapi.yaml'), // stale: api/client.gen.ts missing
    ],
    {
      headSha: HEAD_1,
      knownPairs: [{ source: 'api/openapi.yaml', generated: 'api/client.gen.ts', kind: 'OpenAPI SDK' }],
    },
  );

  const pbPair = report.pairs.find((p) => p.generatedPath === 'proto/billing.pb.go');
  assert.equal(pbPair?.status, 'paired');
  assert.deepEqual(pbPair?.matchedSourcesInPr, ['proto/billing.proto']);

  const orphanLock = report.pairs.find((p) => p.generatedPath === 'ui/package-lock.json');
  assert.equal(orphanLock?.status, 'orphan_generated_edit');

  assert.equal(report.staleSourceWarnings.length, 1);
  assert.equal(report.staleSourceWarnings[0].expectedGeneratedPath, 'api/client.gen.ts');
  assert.equal(evaluateRevisionPin(report.revisionPin, HEAD_2, undefined, 'collapsing generated files').needsReconfirmation, true);
});

// ── OT-14.14: Navigate directly to discussions with unanswered questions ────

test('OT-14.14: locates unresolved threads with unanswered questions and detects when a second head arrives', () => {
  const comments: PrComment[] = [
    {
      id: 'c1',
      thread_id: 'th-1',
      author: 'reviewer-a',
      body: 'Why did we remove the retry jitter here?',
      path: 'src/retry.ts',
      line: 42,
      side: 'new',
      created_at: '2026-12-20T11:00:00Z',
      resolved: false,
      replies: [],
    },
    {
      id: 'c2',
      thread_id: 'th-2',
      author: 'reviewer-b',
      body: 'Could you add a unit test?',
      path: 'src/billing.ts',
      line: 18,
      side: 'new',
      created_at: '2026-12-20T11:10:00Z',
      resolved: false,
      replies: [
        {
          id: 'c2-r1',
          author: 'author-dev',
          body: 'Added in the latest commit!',
          path: 'src/billing.ts',
          line: 18,
          created_at: '2026-12-20T11:30:00Z',
          resolved: false,
          replies: [],
        },
      ],
    },
  ];

  const report = findUnansweredQuestions(comments, 'author-dev', {
    headSha: HEAD_1,
    lastPushAt: '2026-12-20T12:00:00Z',
  });

  assert.equal(report.totalUnanswered, 1);
  assert.equal(report.items[0].threadId, 'th-1');
  assert.equal(report.items[0].path, 'src/retry.ts');
  assert.equal(report.items[0].line, 42);
  assert.equal(report.items[0].headMovedSinceQuestion, true);

  assert.equal(verifyQuestionActionRevision(report.items[0], HEAD_1).retainsIntendedRevision, true);
  assert.equal(verifyQuestionActionRevision(report.items[0], HEAD_2).needsReconfirmation, true);
});

// ── OT-14.15: Show which replies arrived after the author's last push ───────

test('OT-14.15: identifies replies arriving after the author’s last push and recalculates cleanly on a second head', () => {
  const commitsHead1: PrCommit[] = [
    { sha: HEAD_1, short_sha: '1111aaa', author: 'author-dev', date: '2026-12-20T12:00:00Z', subject: 'Initial impl' },
  ];
  const comments: PrComment[] = [
    {
      id: 'c1',
      author: 'reviewer-a',
      body: 'Comment before push',
      path: 'src/a.ts',
      line: 5,
      created_at: '2026-12-20T11:30:00Z',
      resolved: false,
      replies: [
        {
          id: 'r-after-1',
          author: 'reviewer-a',
          body: 'Follow-up after push 1',
          path: 'src/a.ts',
          line: 5,
          created_at: '2026-12-20T12:30:00Z',
          resolved: false,
          replies: [],
        },
      ],
    },
  ];

  // Without an explicit push boundary, commit author dates are NOT conflated with push times.
  const withoutBoundary = findPostPushReplies(comments, commitsHead1, { headSha: HEAD_1 });
  assert.equal(withoutBoundary.pushBoundaryAvailable, false);
  assert.equal(withoutBoundary.entries.length, 0);

  // With the actual push boundary at 12:00 -> reply at 12:30 is after push.
  const beforeSecondHead = findPostPushReplies(comments, commitsHead1, {
    headSha: HEAD_1,
    explicitLastPushAt: '2026-12-20T12:00:00Z',
  });
  assert.equal(beforeSecondHead.pushBoundaryAvailable, true);
  assert.equal(beforeSecondHead.entries.length, 1);
  assert.equal(beforeSecondHead.postPushCommentIds.has('r-after-1'), true);
  assert.equal(beforeSecondHead.countByThreadId.get('c1'), 1);

  // Second head authored at 11:00 but pushed at 13:00 -> reply at 12:30 is BEFORE push, reply at 13:15 is AFTER push.
  const commitsHead2: PrCommit[] = [
    ...commitsHead1,
    { sha: HEAD_2, short_sha: '2222bbb', author: 'author-dev', date: '2026-12-20T11:00:00Z', subject: 'Address feedback' },
  ];
  const commentsWithAfterPush2: PrComment[] = [
    {
      ...comments[0],
      replies: [
        ...comments[0].replies,
        {
          id: 'r-after-2',
          author: 'reviewer-b',
          body: 'Looks good after push 2',
          path: 'src/a.ts',
          line: 5,
          created_at: '2026-12-20T13:15:00Z',
          resolved: false,
          replies: [],
        },
      ],
    },
  ];
  const afterSecondHead = findPostPushReplies(commentsWithAfterPush2, commitsHead2, {
    headSha: HEAD_2,
    explicitLastPushAt: '2026-12-20T13:00:00Z',
  });
  assert.equal(afterSecondHead.entries.length, 1);
  assert.equal(afterSecondHead.postPushCommentIds.has('r-after-1'), false);
  assert.equal(afterSecondHead.postPushCommentIds.has('r-after-2'), true);
  assert.equal(evaluateRevisionPin(beforeSecondHead.revisionPin, HEAD_2, undefined, 'replying to post-push thread').needsReconfirmation, true);
});

// ── OT-14.17: Distinguish dismissed approvals from requested changes ────────

test('OT-14.17: keeps dismissed approvals distinct from active requested changes after a second head arrives', () => {
  const pr = makePr({
    head_sha: HEAD_2,
    reviewers: [
      { name: 'alice', approved: false, changes_requested: false, avatar_url: null, reviewed_at: '2026-12-20T11:00:00Z' },
      { name: 'bob', approved: false, changes_requested: true, avatar_url: null, reviewed_at: '2026-12-20T12:00:00Z' },
      { name: 'carol', approved: true, changes_requested: false, avatar_url: null, reviewed_at: '2026-12-20T13:10:00Z' },
    ],
  });

  const breakdown = classifyReviewerVerdicts(pr, [
    { reviewer: 'alice', state: 'approved', submittedAt: '2026-12-20T10:30:00Z', commitSha: HEAD_1 },
    { reviewer: 'alice', state: 'dismissed', submittedAt: '2026-12-20T13:00:00Z', commitSha: HEAD_1 },
    { reviewer: 'bob', state: 'changes_requested', submittedAt: '2026-12-20T12:00:00Z', commitSha: HEAD_1 },
    { reviewer: 'carol', state: 'approved', submittedAt: '2026-12-20T13:10:00Z', commitSha: HEAD_2 },
  ]);

  assert.equal(breakdown.dismissedApprovals.length, 1);
  assert.equal(breakdown.dismissedApprovals[0].name, 'alice');
  assert.equal(breakdown.dismissedApprovals[0].isBlockingChangeRequest, false);
  assert.match(breakdown.dismissedApprovals[0].dismissalNote ?? '', /1111aaa.*2222bbb/);

  assert.equal(breakdown.changesRequested.length, 1);
  assert.equal(breakdown.changesRequested[0].name, 'bob');
  assert.equal(breakdown.changesRequested[0].isBlockingChangeRequest, true);

  assert.equal(breakdown.approved.length, 1);
  assert.equal(breakdown.approved[0].name, 'carol');
});

// ── OT-14.19: Explain when CI ran against a synthetic merge commit ──────────

test('OT-14.19: explains synthetic merge-commit CI execution and detects staleness when a second head arrives', () => {
  const synthSha1 = '9999fff000000000000000000000000000000009';
  const synthSha2 = '8888eee000000000000000000000000000000008';

  const current = explainSyntheticMergeCi({
    provider: 'github',
    prNumber: 42,
    prHeadSha: HEAD_1,
    targetBranch: 'main',
    targetBaseSha: BASE_1,
    testedSha: synthSha1,
    testedMergeCommitSha: synthSha1,
    liveMergeCommitSha: synthSha1,
    ciRefName: 'refs/pull/42/merge',
  });
  assert.equal(current.status, 'synthetic_merge_current');
  assert.equal(current.isSyntheticMerge, true);
  assert.equal(current.isStale, false);
  assert.match(current.explanation, /refs\/pull\/42\/merge/);
  assert.ok(current.reproduceCommand?.includes('pull/42/merge'));

  // Second head arrives -> live merge commit advances -> synthetic CI becomes stale.
  const stale = explainSyntheticMergeCi({
    provider: 'github',
    prNumber: 42,
    prHeadSha: HEAD_2,
    targetBranch: 'main',
    targetBaseSha: BASE_2,
    testedSha: synthSha1,
    testedMergeCommitSha: synthSha1,
    liveMergeCommitSha: synthSha2,
    ciRefName: 'refs/pull/42/merge',
  });
  assert.equal(stale.status, 'synthetic_merge_stale');
  assert.equal(stale.isStale, true);
  assert.equal(evaluateRevisionPin(current.revisionPin, HEAD_2, BASE_2, 'merging with synthetic CI').needsReconfirmation, true);
});

// ── OT-14.20: Show the effect of each allowed merge strategy on commit history ─

test('OT-14.20: describes commit-history effects of every allowed merge strategy and enforces revision pin', () => {
  const ghMatrix = describeMergeStrategyEffects({
    provider: 'github',
    sourceBranch: 'feat/billing',
    targetBranch: 'main',
    headSha: HEAD_1,
    commitCount: 4,
    allowedStrategies: ['squash', 'rebase'],
  });

  const mergeEff = ghMatrix.effects.find((e) => e.strategy === 'merge')!;
  const squashEff = ghMatrix.effects.find((e) => e.strategy === 'squash')!;
  const rebaseEff = ghMatrix.effects.find((e) => e.strategy === 'rebase')!;

  assert.equal(mergeEff.allowed, false);
  assert.equal(squashEff.allowed, true);
  assert.equal(squashEff.resultingCommitsOnTarget, 1);
  assert.equal(squashEff.linearHistory, true);
  assert.equal(rebaseEff.allowed, true);
  assert.equal(rebaseEff.resultingCommitsOnTarget, 4);
  assert.equal(rebaseEff.preservesCommitShas, false);

  const bbMatrix = describeMergeStrategyEffects({
    provider: 'bitbucket',
    sourceBranch: 'feat/billing',
    targetBranch: 'main',
    headSha: HEAD_1,
    commitCount: 2,
    behindTarget: true,
  });
  const bbFf = bbMatrix.effects.find((e) => e.strategy === 'rebase')!;
  assert.equal(bbFf.label, 'Fast-forward');
  assert.equal(bbFf.failsIfBehindTarget, true);
  assert.ok(bbFf.warnings.some((w) => /behind main/i.test(w)));

  assert.equal(evaluateRevisionPin(ghMatrix.revisionPin, HEAD_2, undefined, 'merging PR').needsReconfirmation, true);
});

// ── OT-14.21: Detect a PR that duplicates a patch already merged elsewhere ──

test('OT-14.21: detects exact and partial duplicate patches already merged elsewhere and guards close action on head move', () => {
  const sharedFile = makeFile('src/fix.ts', 1, 1, [
    { origin: 'del', content: 'return retries;' },
    { origin: 'add', content: 'return Math.min(retries, 5);' },
  ]);
  const novelFile = makeFile('src/extra.ts', 1, 0, [
    { origin: 'add', content: 'export const EXTRA = true;' },
  ]);

  const mergedCandidate = {
    id: 'merged-39',
    label: 'PR #39',
    prNumber: 39,
    mergeCommitSha: '7777ccc000000000000000000000000000000007',
    files: [sharedFile],
  };

  const exact = detectDuplicateMergedPatch({
    headSha: HEAD_1,
    files: [sharedFile],
    mergedCandidates: [mergedCandidate],
  });
  assert.equal(exact.status, 'exact_duplicate');
  assert.equal(exact.matches[0].kind, 'exact_duplicate');
  assert.deepEqual(exact.matches[0].duplicatedPaths, ['src/fix.ts']);

  // Second head arrives introducing novelFile -> previous exact-duplicate verdict needs reconfirmation and re-evals as partial.
  assert.equal(verifyDuplicateActionRevision(exact, HEAD_2).needsReconfirmation, true);

  const afterPush = detectDuplicateMergedPatch({
    headSha: HEAD_2,
    files: [sharedFile, novelFile],
    mergedCandidates: [mergedCandidate],
  });
  assert.equal(afterPush.status, 'partial_duplicate');
  assert.deepEqual(afterPush.matches[0].novelPaths, ['src/extra.ts']);
});

// ── OT-14.22: Link a reverted PR to its original acceptance evidence ────────

test('OT-14.22: links a revert PR back to original acceptance evidence and retains revision pin', () => {
  const origMergeSha = '5555eee000000000000000000000000000000005';
  const linked = linkRevertedPrEvidence({
    headSha: HEAD_1,
    title: 'Revert "PROJ-124: Harden billing checkout flow" (#42)',
    description: `This reverts commit ${origMergeSha}.`,
    knownEvidence: [
      {
        prNumber: 42,
        title: 'PROJ-124: Harden billing checkout flow',
        mergeCommitSha: origMergeSha,
        approvedBy: ['alice', 'carol'],
        ciVerdict: '5/5 passed',
        linkedTaskKey: 'PROJ-124',
        proofPackSummary: 'Checkout E2E green',
      },
    ],
  });

  assert.equal(linked.isRevertPr, true);
  assert.equal(linked.revertedPrNumber, 42);
  assert.equal(linked.originalEvidence?.approvedBy.join(','), 'alice,carol');
  assert.match(linked.detail, /5\/5 passed/);
  assert.equal(evaluateRevisionPin(linked.revisionPin, HEAD_1).retainsIntendedRevision, true);
  assert.equal(evaluateRevisionPin(linked.revisionPin, HEAD_2, undefined, 'approving revert PR').needsReconfirmation, true);
});

// ── OT-14.23: Offer a handoff summary for a replacement reviewer ────────────

test('OT-14.23: builds a replacement-reviewer handoff summary keeping local notes private and requiring reconfirmation on head move', () => {
  const pr = makePr({
    comments: [
      {
        id: 'q1',
        thread_id: 't1',
        author: 'alice',
        body: 'Is this idempotency window safe across retries?',
        path: 'src/retry.ts',
        line: 20,
        side: 'new',
        created_at: '2026-12-20T11:00:00Z',
        resolved: false,
        replies: [],
      },
    ],
  });
  const checks: PrChecksResp = {
    ci: { state: 'failure', passed: 2, failed: 1, total: 3, url: null },
    checks: [{ name: 'unit-tests', state: 'failure', url: null, started_at: null, completed_at: null }],
  };

  const summary = buildReviewerHandoffSummary({
    pr,
    headSha: HEAD_1,
    changedFiles: ['src/retry.ts', 'src/checkout.ts', 'src/metrics.ts'],
    viewedFiles: new Set(['src/retry.ts']),
    checks,
    localDraftNotesCount: 2,
    replacementReviewer: '@dave',
    handoffNotes: 'Focus on src/checkout.ts error path.',
  });

  assert.deepEqual(summary.viewedFiles, ['src/retry.ts']);
  assert.deepEqual(summary.remainingFiles, ['src/checkout.ts', 'src/metrics.ts']);
  assert.equal(summary.unansweredQuestions.length, 1);
  assert.match(summary.markdown, /1111aaa/);
  assert.match(summary.markdown, /@dave/);
  assert.match(summary.markdown, /2 unpublished local draft notes remained local/);

  assert.equal(verifyHandoffRevision(summary, HEAD_1).retainsIntendedRevision, true);
  assert.equal(verifyHandoffRevision(summary, HEAD_2).needsReconfirmation, true);
});

// ── OT-14.24: Mark review requests unavailable on the selected forge ────────

test('OT-14.24: marks review requests unavailable on unsupported forges, unconfigured self-hosted GitLab, and read-only tokens', () => {
  const ghe = getForgeReviewCapabilities({
    provider: 'github',
    remoteUrl: 'https://github.corp.example/org/repo.git',
    headSha: HEAD_1,
  });
  assert.equal(ghe.reviewRequestsAvailable, false);
  assert.match(ghe.unavailableReason ?? '', /GitHub Enterprise/i);

  const selfGitlab = getForgeReviewCapabilities({
    provider: 'gitlab',
    remoteUrl: 'https://gitlab.internal.example/team/app.git',
    gitlabApiBaseUrl: null,
    headSha: HEAD_1,
  });
  assert.equal(selfGitlab.reviewRequestsAvailable, false);
  assert.match(selfGitlab.unavailableReason ?? '', /API base URL/i);

  const readOnly = getForgeReviewCapabilities({
    provider: 'github',
    remoteUrl: 'https://github.com/org/repo.git',
    readOnlyToken: true,
    headSha: HEAD_1,
  });
  assert.equal(readOnly.reviewRequestsAvailable, false);

  const ghOk = getForgeReviewCapabilities({
    provider: 'github',
    remoteUrl: 'https://github.com/org/repo.git',
    headSha: HEAD_1,
  });
  assert.equal(ghOk.reviewRequestsAvailable, true);
  assert.equal(ghOk.teamReviewRequestsAvailable, true);
  assert.equal(evaluateRevisionPin(ghOk.revisionPin, HEAD_2, undefined, 'requesting reviews').needsReconfirmation, true);
});

// ── OT-14.25: Track time waiting for review separately from author response time ─

test('OT-14.25: tracks waiting-for-review time separately from author response time and flips court when a second head arrives', () => {
  const breakdown = computePrWaitTimes(
    [
      { at: '2026-12-20T10:00:00Z', kind: 'opened', actor: 'author-dev', headSha: HEAD_1 },
      // 2h waiting on review
      { at: '2026-12-20T12:00:00Z', kind: 'changes_requested', actor: 'alice', headSha: HEAD_1 },
      // 1h30m waiting on author
      { at: '2026-12-20T13:30:00Z', kind: 'author_push', actor: 'author-dev', headSha: HEAD_2 },
      // 30m waiting on review after second head arrived
    ],
    '2026-12-20T14:00:00Z',
    HEAD_2,
  );

  assert.equal(breakdown.waitingForReviewMs, 2.5 * 3_600_000);
  assert.equal(breakdown.waitingForAuthorMs, 1.5 * 3_600_000);
  assert.equal(formatWaitDuration(breakdown.waitingForReviewMs), '2h 30m');
  assert.equal(formatWaitDuration(breakdown.waitingForAuthorMs), '1h 30m');
  assert.equal(breakdown.currentCourt, 'reviewer');
  assert.equal(breakdown.reviewTurns, 2);
  assert.equal(breakdown.authorTurns, 1);
  assert.equal(breakdown.revisionPin.expectedHeadSha, HEAD_2);
});

// ── OT-14.27: Allow a user-selected drafting provider to summarize a large PR and list omitted files ─

test('OT-14.27: summarizes a large PR using the user-selected drafting provider, lists every omitted file, and flags staleness on second head', () => {
  installMockStorage();
  saveSelectedDraftingProvider('codex');
  assert.equal(loadSelectedDraftingProvider(), 'codex');

  const files: FileDiff[] = [
    makeFile('src/core.ts', 40, 10),
    makeFile('src/api.ts', 50, 5),
    makeFile('src/overflow.ts', 30, 2),
    makeFile('ui/package-lock.json', 400, 100),
    { ...makeFile('assets/logo.png', 0, 0), is_binary: true },
  ];

  const summary = summarizeLargePrForProvider({
    providerId: 'codex',
    prTitle: 'Large billing overhaul',
    sourceBranch: 'feat/billing',
    targetBranch: 'main',
    maxFilesOverride: 2,
    manifest: {
      expectedHeadSha: HEAD_1,
      reportedTotalFiles: 50,
      files,
      truncated: true,
    },
  });

  assert.equal(summary.provider.id, 'codex');
  assert.deepEqual(summary.includedFiles, ['src/core.ts', 'src/api.ts']);
  assert.equal(summary.omittedFiles.length, 3);
  assert.equal(summary.unlistedTruncatedCount, 45);
  assert.match(summary.markdown, /Codex/);
  assert.match(summary.markdown, /1111aaa/);
  assert.match(summary.markdown, /Omitted files \(48\)/);
  assert.match(summary.markdown, /src\/overflow\.ts/);
  assert.match(summary.markdown, /ui\/package-lock\.json/);
  assert.match(summary.markdown, /assets\/logo\.png/);
  assert.match(summary.markdown, /45 additional files omitted by provider list truncation/);

  assert.equal(verifyLargePrSummaryRevision(summary, HEAD_1).retainsIntendedRevision, true);
  assert.equal(verifyLargePrSummaryRevision(summary, HEAD_2).needsReconfirmation, true);
});
