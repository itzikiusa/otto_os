// Comprehensive Round 2 + Postfix behavioral regressions for all 30 OT-14 IDs.
// Pure module imports only (no readFileSync on .svelte files).
import assert from 'node:assert/strict';
import test from 'node:test';
import type { CommentTriage, DiffResp, FileDiff, Finding, PrCommit, PrDetail, ReviewComment } from '../src/lib/api/types';
import { buildFileRows } from '../src/lib/diff/diff-model.ts';
import { hasVisibleRenderedPatch, resolveViewedRevision } from '../src/modules/git/pr-head-follow.ts';
import { unseenHead } from '../src/modules/git/pr-merge-gate.ts';
import { loadRepoCodeownersDetailed, resolveCodeownersTargetRevs } from '../src/modules/git/prCodeowners.ts';
import {
  emptyDependencyGraph,
  evaluateLandingPlan,
  linkPrerequisite,
  parsePositivePrNumber,
  updatePrNodeState,
} from '../src/modules/git/prDependencyGraph.ts';
import {
  buildFallbackCommitTouches,
  buildSiblingBranchCommitsFromLog,
  detectInheritedFeatureCommits,
  explainLocalVsProviderDiff,
  inferFileDependenciesFromDiff,
  suggestPrSplits,
  verifySplitPlanRevision,
} from '../src/modules/git/prDiffIntelligence.ts';
import {
  applyConflictResolutionToDescription,
  applyTitleTaskAlignment,
  checkTitleTaskConsistency,
  detectClosedIssueReferences,
  extractReferencedIssueKeys,
  refreshAgentDraftPreservingManualEdits,
  resolveReferencedIssues,
  summarizeLargePrForProvider,
  verifyLargePrSummaryRevision,
} from '../src/modules/git/prDraftHygiene.ts';
import {
  groupFilesBySubsystem,
  identifyGeneratedAndSourcePairs,
  verifySubsystemActionRevision,
} from '../src/modules/git/prFileGrouping.ts';
import {
  describeMergeStrategyEffects,
  detectDuplicateMergedPatch,
  evaluateSubmissionPermissions,
  explainSyntheticMergeCi,
  getForgeReviewCapabilities,
  linkRevertedPrEvidence,
  previewReviewerNotificationRecipients,
} from '../src/modules/git/prForgeGovernance.ts';
import { buildOmissionLedger, manifestFromDiffResp, validatePatchRevision } from '../src/modules/git/prLargeDiffLoader.ts';
import {
  captureNoteAnchor,
  reanchorNote,
  removeUnpublishedNoteForHead,
  resolveComposerOpenText,
  syncComposerDraftNote,
} from '../src/modules/git/prNoteAnchors.ts';
import {
  buildReviewerHandoffSummary,
  buildWaitEventsFromPr,
  classifyReviewerVerdicts,
  computePrWaitTimes,
  findPostPushReplies,
  verifyHandoffRevision,
} from '../src/modules/git/prReviewSignals.ts';
import { classifyPrChecks, isChecksPayloadForHead, type PrChecksRespWithMeta } from '../src/modules/git/prChecksState.ts';
import {
  aiReviewTabIndicator,
  buildAiOverlayIndex,
  classifyOverlayEventAction,
  createFileAiOverlayMatcher,
} from '../src/modules/git/diffAiOverlay.ts';

const H1 = '1111aaaa1111aaaa1111aaaa1111aaaa1111aaaa';
const H2 = '2222bbbb2222bbbb2222bbbb2222bbbb2222bbbb';

function fd(path: string, extra?: Partial<FileDiff>): FileDiff {
  return {
    fingerprint: '',
    path,
    old_path: null,
    is_binary: false,
    hunks: [],
    added: 5,
    deleted: 2,
    ...extra,
  };
}

function makePr(overrides?: Partial<PrDetail>): PrDetail {
  return {
    number: 42,
    title: 'PROJ-124: Harden checkout',
    author: 'author-dev',
    state: 'open',
    source_branch: 'feat/PROJ-124-checkout',
    target_branch: 'main',
    updated_at: '2026-12-20T14:00:00Z',
    created_at: '2026-12-20T10:00:00Z',
    url: 'https://github.com/acme/app/pull/42',
    head_sha: H1,
    description_md: '',
    comments: [],
    approved_by: [],
    reviewers: [],
    mergeable: true,
    ...overrides,
  };
}

// ── Postfix 1: OT-14.01 ────────────────────────────────────────────────────

test('OT-14.01 R2: collapsed 100-file summary without rendered patch never advances viewedRev on first visit or after push', () => {
  const collapsedSummaryRows = [
    { kind: 'file' },
    { kind: 'end' },
  ];
  assert.equal(hasVisibleRenderedPatch(collapsedSummaryRows, 100), false);
  const firstVisit = resolveViewedRevision(
    { headSha: '', baseSha: null },
    { filesVisible: true, diffLoaded: true, diffHead: H1, diffBaseSha: null, autoFollowed: false, patchRendered: false },
  );
  assert.equal(firstVisit.headSha, '', 'first visit with collapsed summary stays unread');

  // Once first patch expands and renders a hunk, viewedRev advances to H1.
  assert.equal(hasVisibleRenderedPatch([{ kind: 'file' }, { kind: 'hunk' }, { kind: 'line' }, { kind: 'end' }], 100), true);
  const afterFirstPatch = resolveViewedRevision(
    firstVisit,
    { filesVisible: true, diffLoaded: true, diffHead: H1, diffBaseSha: 'base111', autoFollowed: false, patchRendered: true },
  );
  assert.equal(afterFirstPatch.headSha, H1);

  // Push B arrives; returning to Files with B collapsed keeps viewedRev pinned at H1.
  const returnedCollapsedAtH2 = resolveViewedRevision(
    afterFirstPatch,
    { filesVisible: true, diffLoaded: true, diffHead: H2, diffBaseSha: 'base111', autoFollowed: false, patchRendered: false },
  );
  assert.equal(returnedCollapsedAtH2.headSha, H1, 'collapsed B summary preserves reviewed H1');
});

// ── Postfix 2: OT-14.02 ────────────────────────────────────────────────────

test('OT-14.02 R2: resolves origin/<target> ahead of stale local branch and distinguishes unavailable revision from missing CODEOWNERS', async () => {
  const resolved = resolveCodeownersTargetRevs({
    targetBranch: 'release',
    branches: [
      { name: 'release', is_remote: false, commit_sha: '1111old' },
      { name: 'origin/release', is_remote: true, commit_sha: '2222new' },
    ],
  });
  assert.equal(resolved.candidates[0], '2222new');
  assert.equal(resolved.candidates[1], 'origin/release');
  assert.equal(resolved.revAvailable, true);

  // Remote-only branch (no local `release` branch at all).
  const remoteOnly = await loadRepoCodeownersDetailed(
    async <T>(url: string): Promise<T> => {
      if (url.endsWith('/branches')) {
        return [{ name: 'origin/release', is_remote: true, commit_sha: '3333rem' }] as T;
      }
      if (url.includes('path=.github%2FCODEOWNERS') && url.includes('rev=3333rem')) {
        return { exists: true, binary: false, truncated: false, content: '/api/ @alice\n/ui/ @bob\n/db/ @carol\n' } as T;
      }
      return { exists: false, binary: false, truncated: false, content: null } as T;
    },
    'repo-1',
    { targetBranch: 'release' },
  );
  assert.equal(remoteOnly.status, 'found');
  if (remoteOnly.status === 'found') {
    assert.equal(remoteOnly.rev, '3333rem');
    assert.match(remoteOnly.content, /@alice/);
  }

  // Unavailable revision (neither local nor remote `release` exists).
  const unavail = await loadRepoCodeownersDetailed(
    async <T>(url: string): Promise<T> => {
      if (url.endsWith('/branches')) return [{ name: 'main', is_remote: false, commit_sha: 'aaaa111' }] as T;
      return { exists: false, binary: false, truncated: false, content: null } as T;
    },
    'repo-1',
    { targetBranch: 'release' },
  );
  assert.equal(unavail.status, 'rev_unavailable');
});

// ── Postfix 3: OT-14.03 ────────────────────────────────────────────────────

test('OT-14.03 R2: parses numeric & string PR numbers without .trim errors and preserves superseded prerequisite state when linking a second consumer', () => {
  assert.equal(parsePositivePrNumber(101), 101);
  assert.equal(parsePositivePrNumber(' 142 '), 142);
  assert.equal(parsePositivePrNumber(''), null);
  assert.equal(parsePositivePrNumber(0), null);
  assert.equal(parsePositivePrNumber(101.5), null);
  assert.equal(parsePositivePrNumber(null), null);

  let g = emptyDependencyGraph();
  const api101 = { repoId: 'api', repoLabel: 'api', prNumber: 101 };
  const api142 = { repoId: 'api', repoLabel: 'api', prNumber: 142 };
  const consumer1 = { repoId: 'ui', repoLabel: 'ui', prNumber: 10 };
  const consumer2 = { repoId: 'mobile', repoLabel: 'mobile', prNumber: 20 };

  g = linkPrerequisite(g, consumer1, api101).graph;
  g = updatePrNodeState(g, api101, { state: 'superseded', supersededBy: api142 });
  // Second consumer links to already-superseded api#101 (even if caller passes defaults).
  g = linkPrerequisite(g, consumer2, api101, { prerequisiteMeta: { state: 'open' } }).graph;

  assert.equal(g.nodes['api#101'].state, 'superseded');
  assert.equal(g.nodes['api#101'].supersededBy?.prNumber, 142);
  const plan1 = evaluateLandingPlan(g, consumer1);
  assert.equal(plan1.directPrerequisites[0].needsRepoint, true);
  assert.equal(plan1.directPrerequisites[0].replacement?.prNumber, 142);
});

// ── Postfix 4: OT-14.16 ────────────────────────────────────────────────────

test('OT-14.16 R2: head-scoped draft identity preserves unresolved head A draft when typing/posting at same coords on head B, and unloaded hunks return pending_verification', () => {
  const fileA = fd('p.ts', {
    hunks: [{ header: '@@ -1,2 +1,2 @@', lines: [{ origin: 'add', content: 'const oldLine = 1;', old_line: null, new_line: 5 }] }],
  });
  const fileB = fd('p.ts', {
    hunks: [{ header: '@@ -1,2 +1,2 @@', lines: [{ origin: 'add', content: 'const replaced = 2;', old_line: null, new_line: 5 }] }],
  });

  const noteA = captureNoteAnchor({ prKey: 'r1#42', headSha: H1, file: fileA, line: fileA.hunks[0].lines[0], body: 'Original draft on A' });
  let notes = [noteA];

  // Type a new comment on head B at the EXACT same coordinates (p.ts RIGHT line 5).
  const afterTypeB = syncComposerDraftNote({
    notes,
    prKey: 'r1#42',
    headSha: H2,
    file: fileB,
    composer: { path: 'p.ts', side: 'new', oldLine: null, newLine: 5 },
    body: 'New comment on B',
  });
  assert.ok(afterTypeB);
  notes = afterTypeB;
  assert.equal(notes.length, 2, 'draft A and draft B both exist distinctly');
  assert.ok(notes.some((n) => n.body === 'Original draft on A'));
  assert.ok(notes.some((n) => n.body === 'New comment on B'));

  // Reopening line 5 on B populates B's draft, while A stays outdated.
  const diffB: DiffResp = { files: [fileB] };
  const reanchored = notes.map((n) => reanchorNote(n, diffB, H2));
  const openText = resolveComposerOpenText({
    prMode: true,
    stateKey: 'r1#42',
    reanchored,
    fallbackDrafts: new Map(),
    fallbackKey: '',
    composer: { path: 'p.ts', side: 'new', oldLine: null, newLine: 5 },
    headSha: H2,
  });
  assert.equal(openText, 'New comment on B');

  // Posting B removes ONLY B, retaining A until explicitly re-anchored or discarded.
  const afterPostB = removeUnpublishedNoteForHead(notes, 'p.ts', 'RIGHT', null, 5, H2);
  assert.equal(afterPostB.length, 1);
  assert.equal(afterPostB[0].body, 'Original draft on A');

  // Unloaded lazy file after push returns pending_verification (never moved with contextScore=1).
  const collapsedB: DiffResp = { files: [fd('p.ts', { hunks: [], hunks_omitted: true })] };
  const pending = reanchorNote(noteA, collapsedB, H2);
  assert.equal(pending.status, 'pending_verification');
  assert.equal(pending.target, null);
  assert.equal(pending.pendingPath, 'p.ts');
});

// ── Postfix 5: OT-14.18 ────────────────────────────────────────────────────

test('OT-14.18 R2: rejects remote-push checks mismatch for local head A and reconciles Bitbucket aggregate builds 0/1 -> pending -> passing', () => {
  const checksForB: PrChecksRespWithMeta = {
    ci: { state: 'success', total: 1, passed: 1, failed: 0, url: null },
    checks: [{ name: 'ci', state: 'success', url: null }],
    head_sha: H2,
  };
  assert.equal(isChecksPayloadForHead(checksForB, H1), false, 'B checks must not be cached under local head A');
  assert.equal(isChecksPayloadForHead(checksForB, H2), true);

  // Bitbucket `builds` missing -> pending -> passing on the same head without full PR reload.
  const bbPr = makePr({
    head_sha: H1,
    merge_checks: [{ key: 'builds', label: 'At least 1 successful build', passed: false, detail: '0 of 1 successful' }],
  });
  const beforeAny = classifyPrChecks(bbPr, { ci: { state: 'none', total: 0, passed: 0, failed: 0, url: null }, checks: [] });
  assert.equal(beforeAny.counts.missingRequired, 1);

  const pendingBuild = classifyPrChecks(bbPr, {
    ci: { state: 'pending', total: 1, passed: 0, failed: 0, url: null },
    checks: [{ name: 'pipelines', state: 'pending', url: null }],
  });
  assert.equal(pendingBuild.counts.missingRequired, 0);
  assert.equal(pendingBuild.counts.pending, 1);

  const passedBuild = classifyPrChecks(bbPr, {
    ci: { state: 'success', total: 1, passed: 1, failed: 0, url: null },
    checks: [{ name: 'pipelines', state: 'success', url: null }],
  });
  assert.equal(passedBuild.counts.missingRequired, 0, 'passing build reconciles stale 0-of-1 builds rule');
  assert.equal(passedBuild.counts.passing, 1);
});

// ── Postfix 6: OT-14.26 ────────────────────────────────────────────────────

test('OT-14.26 R2: rejects mismatched revision envelope, classifies capped/unavailable files as omitted, and flags unknown unlisted count when truncated without total_files', () => {
  // Mismatched Bitbucket envelope rejected before caching.
  const mismatch = validatePatchRevision({
    path: 'a.rs',
    expectedHeadSha: H1,
    expectedBaseSha: 'base111',
    responseHeadSha: H2,
    responseBaseSha: 'base222',
  });
  assert.equal(mismatch?.kind, 'both_mismatch');

  // Capped / unavailable responses in vs.loaded Map are NOT counted as loaded patches.
  const summaryFile = fd('big.ts', { hunks: [], hunks_omitted: true });
  const cappedResp = fd('big.ts', { hunks: [], hunks_omitted: true, too_large: true });
  const loadedMap = new Map<string, FileDiff>([['big.ts', cappedResp]]);
  const ledgerCapped = buildOmissionLedger(manifestFromDiffResp({ files: [summaryFile] }, H1), loadedMap);
  assert.equal(ledgerCapped.loadedCount, 0);
  assert.equal(ledgerCapped.totalOmitted, 1);
  assert.equal(ledgerCapped.byReason.patch_byte_cap, 1);

  // After "Load anyway" succeeds with real hunks, loadedCount becomes 1.
  const fullResp = fd('big.ts', {
    hunks: [{ header: '@@ -1 +1 @@', lines: [{ origin: 'add', content: 'ok', old_line: null, new_line: 1 }] }],
    hunks_omitted: false,
    too_large: false,
  });
  const ledgerLoaded = buildOmissionLedger(manifestFromDiffResp({ files: [summaryFile] }, H1), new Map([['big.ts', fullResp]]));
  assert.equal(ledgerLoaded.loadedCount, 1);
  assert.equal(ledgerLoaded.totalOmitted, 0);

  // Truncated diff WITHOUT authoritative total_files marks unlistedCountUnknown=true (never 0 unlisted).
  const truncUnknown = buildOmissionLedger(
    manifestFromDiffResp({ files: [fd('f1.ts'), fd('f2.ts')], truncated: true }, H1),
    new Map(),
  );
  assert.equal(truncUnknown.unlistedCountUnknown, true);
  assert.match(truncUnknown.summaryLine, /unknown/i);

  // 5000-file provider fixture carrying total_files=5000 accounts for 3000 unlisted paths.
  const listed2000 = Array.from({ length: 2000 }, (_, i) => fd(`src/f${i}.ts`, { hunks_omitted: true }));
  const diff5000 = { files: listed2000, truncated: true, total_files: 5000 } as DiffResp;
  const ledger5000 = buildOmissionLedger(manifestFromDiffResp(diff5000, H1), new Map());
  assert.equal(ledger5000.reportedTotalFiles, 5000);
  assert.equal(ledger5000.providerTruncatedUnlistedCount, 3000);
  assert.equal(ledger5000.unlistedCountUnknown, false);
});

// ── Postfix 7: OT-14.28 ────────────────────────────────────────────────────

test('OT-14.28 R2: truncated ancestry below reviewed A rejects unresolved side branch B (C=[A,B], A=[D,F], B=[F], F=[]), and exact short node still detects longer SHA collision', () => {
  // Complete graph: B already belongs to A via D -> unseen count is 1 (only C).
  const fullGraph = [
    { sha: 'cccc0000', parents: ['aaaa0000', 'bbbb0000'] },
    { sha: 'aaaa0000', parents: ['dddd0000', 'ffff0000'] },
    { sha: 'dddd0000', parents: ['bbbb0000'] },
    { sha: 'bbbb0000', parents: ['ffff0000'] },
    { sha: 'ffff0000', parents: [] },
  ];
  const complete = unseenHead('cccc0000', 'aaaa0000', fullGraph);
  assert.equal(complete.count, 1);

  // Remove D while keeping A->D: B is now an unresolved side branch -> count MUST be null (truncated), NOT 2!
  const truncatedGraph = fullGraph.filter((n) => n.sha !== 'dddd0000');
  const truncated = unseenHead('cccc0000', 'aaaa0000', truncatedGraph);
  assert.equal(truncated.status, 'stale');
  assert.equal(truncated.count, null);
  assert.equal(truncated.countReason, 'truncated');

  // Provable linear boundary case still works: C=[B], B=[A] (A omitted).
  const linear = unseenHead('cccc0000', 'aaaa0000', [
    { sha: 'cccc0000', parents: ['bbbb0000'] },
    { sha: 'bbbb0000', parents: ['aaaa0000'] },
  ]);
  assert.equal(linear.count, 2);

  // Parentless short PR node `aabbccdd` alongside two full parent expansions `aabbccdd000...` & `aabbccdd111...`.
  const ambig = unseenHead('cccc0000', 'aabbccdd', [
    { sha: 'aabbccdd' },
    { sha: 'cccc0000', parents: ['aabbccdd' + '0'.repeat(32)] },
    { sha: 'dddd0000', parents: ['aabbccdd' + '1'.repeat(32)] },
  ]);
  assert.equal(ambig.status, 'stale');
  assert.equal(ambig.count, null);
  assert.equal(ambig.countReason, 'ancestry-unavailable');
});

// ── Postfix 8: OT-14.29 ────────────────────────────────────────────────────

test('OT-14.29 R2: linked draft+finding uses finding status (open->fixed->verified) and re-run review B triggers overlay reload', () => {
  const draft: ReviewComment = {
    id: 'c1',
    review_id: 'rev-A',
    path: 'src/a.ts',
    line: 10,
    severity: 'bug',
    body: 'Null pointer dereference on token',
    state: 'draft',
    posted: false,
    created_at: '2026-12-20T10:00:00Z',
  };
  const baseFinding: Finding = {
    id: 'f1',
    review_id: 'rev-A',
    workspace_id: 'ws',
    repo_id: 'r1',
    pr_number: 42,
    fingerprint: 'fp1',
    severity: 'high',
    category: 'bug',
    path: 'src/a.ts',
    line: 10,
    line_end: 10,
    title: 'Null pointer dereference',
    body: 'Null pointer dereference on token',
    evidence: '',
    agent_reasoning_summary: '',
    suggested_fix: null,
    status: 'open',
    linked_commit: null,
    linked_test: null,
    reviewer: 'agent',
    state: 'open',
    regressed: false,
    requires_human_approval: false,
    approval_decision: null,
    approved_by: null,
    approved_at: null,
    jira_key: null,
    jira_url: null,
    produced_by_agent: null,
    repo_rule_id: null,
    fix_session_id: null,
    occurrence_count: 1,
    created_at: '2026-12-20T10:00:00Z',
    updated_at: '2026-12-20T10:00:00Z',
  };
  const triage: CommentTriage[] = [{ comment_id: 'c1', finding_id: 'f1', finding_status: 'open', unverified: false, on_pr: null }];

  assert.equal(aiReviewTabIndicator('done', [draft], [baseFinding], triage).openCount, 1);
  assert.equal(aiReviewTabIndicator('done', [draft], [baseFinding], triage).tone, 'danger');

  // After finding transitions to fixed or verified (draft still intact): count clears to 0 and tone to neutral.
  assert.equal(aiReviewTabIndicator('done', [draft], [{ ...baseFinding, status: 'fixed' }], triage).openCount, 0);
  assert.equal(aiReviewTabIndicator('done', [draft], [{ ...baseFinding, status: 'fixed' }], triage).tone, 'neutral');
  assert.equal(aiReviewTabIndicator('done', [draft], [{ ...baseFinding, status: 'verified' }], triage).openCount, 0);

  // Re-run creates review B while overlay holds completed review A -> must trigger 'reload'.
  assert.equal(classifyOverlayEventAction('rev-A', 'rev-B', 2, 'review'), 'reload');
  assert.equal(classifyOverlayEventAction('rev-A', 'rev-B', 2, 'finding'), 'reload');
  assert.equal(classifyOverlayEventAction('rev-A', 'rev-A', 2, 'finding'), 'findings');
});

// ── Postfix 9: OT-14.30 ────────────────────────────────────────────────────

test('OT-14.30 R2: split mode emits separately keyed old/10 and new/5 overlay rows when paired replacement lines have distinct numbers', () => {
  const file = fd('src/end.ts', {
    hunks: [
      {
        header: '@@ -10,1 +5,1 @@',
        lines: [
          { origin: 'del', content: 'oldLineTen();', old_line: 10, new_line: null },
          { origin: 'add', content: 'newLineFive();', old_line: null, new_line: 5 },
        ],
      },
    ],
  });
  const comments: ReviewComment[] = [
    { id: 'c-old', review_id: 'r', path: 'src/end.ts', line: 10, severity: 'bug', body: 'Old line 10 issue', state: 'draft', posted: false, created_at: '2026-12-20T10:00:00Z' },
    { id: 'c-new', review_id: 'r', path: 'src/end.ts', line: 5, severity: 'warn', body: 'New line 5 issue', state: 'draft', posted: false, created_at: '2026-12-20T10:00:00Z' },
  ];
  const idx = buildAiOverlayIndex(comments, []);
  const matcher = createFileAiOverlayMatcher(idx, file);
  const splitRows = buildFileRows({
    fc: undefined,
    uncapped: undefined,
    composer: null,
    loadError: undefined,
    forceFull: false,
    file,
    eff: file,
    collapsed: false,
    first: true,
    split: true,
    canLoad: false,
    aiForLine: matcher,
  });
  const aiRows = splitRows.filter((r) => r.kind === 'ai');
  assert.equal(aiRows.length, 2, 'old/10 and new/5 get two distinct keyed overlay rows in split mode');
  assert.equal(aiRows[0].side, 'old');
  assert.equal(aiRows[0].line, 10);
  assert.equal(aiRows[1].side, 'new');
  assert.equal(aiRows[1].line, 5);
  assert.notEqual(aiRows[0].key, aiRows[1].key);
});

// ── Round 1 OT-14.04..27 Regressions ───────────────────────────────────────

test('OT-14.04 R2: coupled crate+UI change is not called independently landable and stale diff SHA triggers reconfirmation', () => {
  const files = [fd('crates/otto-git/src/http.rs'), fd('ui/src/modules/git/PrDetail.svelte')];
  const commits: PrCommit[] = [{ sha: H1, short_sha: '1111aaa', author: 'dev', date: '2026-12-20T10:00:00Z', subject: 'Wire PR diff headers' }];
  const plan = suggestPrSplits({
    headSha: H1,
    sourceBranch: 'feat/pr-diff',
    prTitle: 'Wire PR diff headers',
    files,
    commitTouches: buildFallbackCommitTouches(commits, files),
    fileDependencies: inferFileDependenciesFromDiff(files),
  });
  assert.equal(plan.shouldSplit, false, 'single-commit coupled crate+UI change stays together');
  assert.equal(verifySplitPlanRevision(plan, H2).needsReconfirmation, true);
});

test('OT-14.05 R2: detects unlabelled inherited commit via local branch reachability from log', () => {
  const siblingCommit = 'aaaa555000000000000000000000000000000005';
  const siblingMap = buildSiblingBranchCommitsFromLog({
    sourceBranch: 'feat/b',
    targetBranch: 'main',
    branches: [
      { name: 'main', commit_sha: '0000base' },
      { name: 'feat/a', commit_sha: siblingCommit },
      { name: 'feat/b', commit_sha: H1 },
    ],
    logCommits: [
      { sha: H1, parents: [siblingCommit] },
      { sha: siblingCommit, parents: ['0000base'] },
      { sha: '0000base', parents: [] },
    ],
  });
  const assessment = detectInheritedFeatureCommits({
    headSha: H1,
    sourceBranch: 'feat/b',
    targetBranch: 'main',
    commits: [
      { sha: siblingCommit, short_sha: 'aaaa555', author: 'dev', date: '2026-12-20T09:00:00Z', subject: 'Add formatter' },
      { sha: H1, short_sha: '1111aaa', author: 'dev', date: '2026-12-20T10:00:00Z', subject: 'Build feature B' },
    ],
    siblingBranchCommits: siblingMap,
  });
  assert.equal(assessment.hasInheritedCommits, true);
  assert.equal(assessment.findings[0].suspectedBranch, 'feat/a');
  assert.equal(assessment.remediationCommand, 'git rebase --onto origin/main aaaa555 feat/b');
});

test('OT-14.06 R2: distinguishes +2/-0 from +0/-2 on the same path', () => {
  const report = explainLocalVsProviderDiff({
    local: { headSha: H1, files: [fd('src/a.ts', { added: 2, deleted: 0 })] },
    provider: { headSha: H1, files: [fd('src/a.ts', { added: 0, deleted: 2 })] },
  });
  assert.equal(report.hasDifferences, true);
  assert.equal(report.lineCountMismatches.length, 1);
  assert.equal(report.lineCountMismatches[0].localAdded, 2);
  assert.equal(report.lineCountMismatches[0].providerDeleted, 2);
});

test('OT-14.07 R2: resolves closed, open, and unavailable issue references against trackers', async () => {
  const desc = 'Fixes #101\nRelated to #102\nTracks PROJ-55';
  const keys = extractReferencedIssueKeys(desc);
  const { knownIssues, unavailableKeys } = await resolveReferencedIssues({
    keys,
    fetchGithubIssue: async (n) => (n === 101 ? { state: 'closed', title: 'Old bug' } : { state: 'open', title: 'Active' }),
    fetchJiraIssue: async () => null,
  });
  assert.deepEqual(unavailableKeys, ['PROJ-55']);
  const scan = detectClosedIssueReferences(desc, knownIssues, H1);
  assert.equal(scan.hasClosedReferences, true);
  assert.equal(scan.closedFindings.length, 1);
  assert.equal(scan.closedFindings[0].issueKey, '#101');
});

test('OT-14.08 R2: resolving two conflicts with an intervening manual Testing edit preserves all edits', () => {
  const prevAgent = '## Rollout\nOld rollout\n\n## Security\nOld sec\n\n## Testing\nOld test';
  const userDraft = '## Rollout\nMy rollout\n\n## Security\nMy sec\n\n## Testing\nOld test';
  const nextAgent = '## Rollout\nAgent rollout\n\n## Security\nAgent sec\n\n## Testing\nOld test';

  const merged = refreshAgentDraftPreservingManualEdits({
    previousAgentDraft: prevAgent,
    currentUserDraft: userDraft,
    incomingAgentDraft: nextAgent,
    previousHeadSha: H1,
    incomingHeadSha: H2,
  });
  assert.equal(merged.verdict.needsReconfirmation, true);
  assert.equal(merged.conflictKeys.length, 2);

  // User manually edits Testing BEFORE resolving conflicts!
  const withTestingEdit = merged.mergedDescription.replace('Old test', 'Manually verified e2e suite');
  const step1 = applyConflictResolutionToDescription({
    currentDescription: withTestingEdit,
    mergeResult: merged,
    sectionKey: 'rollout',
    choice: 'keep_manual',
  });
  assert.match(step1.description, /Manually verified e2e suite/);
  assert.match(step1.description, /My rollout/);
  assert.deepEqual(step1.nextResult.conflictKeys, ['security']);

  const step2 = applyConflictResolutionToDescription({
    currentDescription: step1.description,
    mergeResult: step1.nextResult,
    sectionKey: 'security',
    choice: 'take_agent',
  });
  assert.match(step2.description, /Manually verified e2e suite/, 'intervening Testing edit preserved');
  assert.match(step2.description, /My rollout/, 'first conflict resolution preserved');
  assert.match(step2.description, /Agent sec/, 'second conflict resolution applied');
  assert.equal(step2.nextResult.conflictKeys.length, 0);
});

test('OT-14.10 R2: distinguishes unverified, verified, missing forge scopes, and local workspace Editor 403', () => {
  const unverified = evaluateSubmissionPermissions({ provider: 'github', headSha: H1 });
  assert.equal(unverified.overallStatus, 'unverified');
  assert.equal(unverified.unverifiedCount, 2);

  const verified = evaluateSubmissionPermissions({
    provider: 'github',
    headSha: H1,
    tokenScopes: ['repo'],
    hasWriteAccess: true,
  });
  assert.equal(verified.overallStatus, 'verified');

  const wsDenied = evaluateSubmissionPermissions({
    provider: 'github',
    headSha: H1,
    lastErrorStatus: 403,
    lastErrorMessage: 'workspace Editor role required to merge pull requests',
  });
  assert.equal(wsDenied.workspaceRoleDenied, true);
  assert.equal(wsDenied.overallStatus, 'workspace_denied');
  assert.equal(wsDenied.items.find((i) => i.id === 'gh-pr-write')?.status, 'unverified', 'does not falsely blame GitHub OAuth scope');
});

test('OT-14.11 R2: aligns title against explicit linked task and guards head drift', () => {
  const check = checkTitleTaskConsistency({
    title: 'PROJ-999: Fix checkout',
    linkedTaskKey: 'PROJ-124',
    sourceBranch: 'misc-cleanup',
    headSha: H1,
  });
  assert.equal(check.consistent, false);
  assert.equal(check.suggestedTitle, 'PROJ-124: Fix checkout');
  assert.equal(applyTitleTaskAlignment({ consistency: check, liveHeadSha: H1 }).applied, true);
  assert.equal(applyTitleTaskAlignment({ consistency: check, liveHeadSha: H2 }).verdict.needsReconfirmation, true);
});

test('OT-14.12 & OT-14.13 R2: subsystem action pins head revision and generated report exposes matched sources for 5+ files', () => {
  const grouping = groupFilesBySubsystem([fd('a.ts'), fd('b.ts')], { headSha: H1 });
  assert.equal(verifySubsystemActionRevision(grouping, H1, 'marking files viewed').retainsIntendedRevision, true);
  assert.equal(verifySubsystemActionRevision(grouping, H2, 'marking files viewed').needsReconfirmation, true);

  const genFiles = [
    fd('api/billing.proto'),
    fd('api/billing.pb.go'),
    fd('api/a.pb.go'),
    fd('api/b.pb.go'),
    fd('api/c.pb.go'),
    fd('api/d.pb.go'),
  ];
  const gen = identifyGeneratedAndSourcePairs(genFiles, { headSha: H1 });
  assert.equal(gen.pairs.length, 5);
  assert.deepEqual(gen.pairs[0].matchedSourcesInPr, ['api/billing.proto']);
});

test('OT-14.17 R2: bodyless GitHub dismissed review comment classifies reviewer as dismissed_approval alongside active changes_requested', () => {
  const pr = makePr({
    head_sha: H2,
    reviewers: [
      { name: 'alice', approved: false, changes_requested: false, avatar_url: null, reviewed_at: '2026-12-20T11:00:00Z' },
      { name: 'bob', approved: false, changes_requested: true, avatar_url: null, reviewed_at: '2026-12-20T11:05:00Z' },
    ],
    comments: [
      { id: 'review-102', author: 'alice', body: '', path: null, line: null, created_at: '2026-12-20T11:00:00Z', replies: [], resolved: false, review_state: 'dismissed' },
    ],
  });
  const verdicts = classifyReviewerVerdicts(pr);
  assert.equal(verdicts.dismissedApprovals.length, 1);
  assert.equal(verdicts.dismissedApprovals[0].name, 'alice');
  assert.equal(verdicts.changesRequested.length, 1);
  assert.equal(verdicts.changesRequested[0].name, 'bob');
});

test('OT-14.19 & OT-14.20 R2: synthetic merge CI card uses refs/pull/42/merge and merge strategy matrix handles 4 commits, restricted repo, and unknown policy', () => {
  const synth = explainSyntheticMergeCi({
    provider: 'github',
    prNumber: 42,
    prHeadSha: H1,
    targetBranch: 'main',
    testedSha: 'merge9999999',
    testedMergeCommitSha: 'merge9999999',
    liveMergeCommitSha: 'merge9999999',
    ciRefName: 'refs/pull/42/merge',
  });
  assert.equal(synth.isSyntheticMerge, true);
  assert.equal(synth.isStale, false);

  const fourCommits = describeMergeStrategyEffects({
    provider: 'github',
    sourceBranch: 'feat/x',
    targetBranch: 'main',
    headSha: H1,
    commitCount: 4,
    allowedStrategies: ['squash'],
  });
  assert.equal(fourCommits.effects.find((e) => e.strategy === 'merge')?.resultingCommitsOnTarget, 5);
  assert.equal(fourCommits.effects.find((e) => e.strategy === 'merge')?.availability, 'disallowed');
  assert.equal(fourCommits.effects.find((e) => e.strategy === 'squash')?.availability, 'allowed');

  const unknownPolicy = describeMergeStrategyEffects({
    provider: 'github',
    sourceBranch: 'feat/x',
    targetBranch: 'main',
    headSha: H1,
    commitCount: null,
    allowedStrategies: null,
  });
  assert.equal(unknownPolicy.commitCountKnown, false);
  assert.equal(unknownPolicy.strategyAvailabilityKnown, false);
  assert.equal(unknownPolicy.effects[0].availability, 'unknown');
  assert.equal(unknownPolicy.effects[0].resultingCommitsOnTarget, null);
});

test('OT-14.21 & OT-14.22 R2: unavailable hunks return unknown (never exact_duplicate) and revert links real evidence', () => {
  // Same path with empty hunks and empty fingerprint -> unknown, NEVER exact_duplicate.
  const noHunks = detectDuplicateMergedPatch({
    headSha: H1,
    files: [fd('src/pay.ts', { hunks: [], fingerprint: '' })],
    mergedCandidates: [
      { id: 'pr-39', label: 'PR #39', prNumber: 39, mergeCommitSha: '9999mmm', files: [fd('src/pay.ts', { hunks: [], fingerprint: '' })] },
    ],
  });
  assert.equal(noHunks.status, 'unknown');
  assert.deepEqual(noHunks.unavailablePatchPaths, ['src/pay.ts']);

  // Revert PR linked to fetched evidence.
  const rev = linkRevertedPrEvidence({
    headSha: H1,
    title: 'Revert "Harden checkout (#42)"',
    description: 'This reverts commit abc1234.',
    knownEvidence: [
      { prNumber: 42, title: 'Harden checkout', mergeCommitSha: 'abc1234', approvedBy: ['alice'], ciVerdict: 'success' },
    ],
  });
  assert.equal(rev.isRevertPr, true);
  assert.equal(rev.originalEvidence?.prNumber, 42);
  assert.match(rev.detail, /alice/);
});

test('OT-14.23, OT-14.24, OT-14.25, OT-14.27 R2: unknown handoff coverage before Files loaded, self-hosted GitLab configured vs unconfigured, delayed push wait split, and >50 named omissions', () => {
  // OT-14.23: diffLoaded=false reports unknown coverage (not 0/0).
  const handoff = buildReviewerHandoffSummary({
    pr: makePr({ head_sha: H1 }),
    headSha: H1,
    changedFiles: [],
    viewedFiles: new Set(),
    diffLoaded: false,
  });
  assert.equal(handoff.fileCoverageKnown, false);
  assert.match(handoff.markdown, /Files reviewed:\*\* unknown/i);
  assert.equal(verifyHandoffRevision(handoff, H2).needsReconfirmation, true);

  // OT-14.24: self-hosted GitLab with api_base_url is available; without it is unavailable.
  assert.equal(
    getForgeReviewCapabilities({ provider: 'gitlab', remoteUrl: 'https://gitlab.corp.example/team/app', gitlabApiBaseUrl: 'https://gitlab.corp.example' }).reviewRequestsAvailable,
    true,
  );
  assert.equal(
    getForgeReviewCapabilities({ provider: 'gitlab', remoteUrl: 'https://gitlab.corp.example/team/app', gitlabApiBaseUrl: null }).reviewRequestsAvailable,
    false,
  );

  // OT-14.25: delayed push (authored 11:00, pushed 13:30 after 12:00 changes_requested) produces 2h30 review + 1h30 author at 14:00.
  const prWait = makePr({
    created_at: '2026-12-20T10:00:00Z',
    reviewers: [{ name: 'bob', approved: false, changes_requested: true, avatar_url: null, reviewed_at: '2026-12-20T12:00:00Z' }],
  });
  const commitsDelayed: PrCommit[] = [
    { sha: H2, short_sha: '2222bbb', author: 'author-dev', date: '2026-12-20T11:00:00Z', subject: 'Fix authored early' },
  ];
  const waitEvents = buildWaitEventsFromPr(prWait, commitsDelayed, {
    pushEvents: [{ at: '2026-12-20T13:30:00Z', headSha: H2, actor: 'author-dev' }],
  });
  const breakdown = computePrWaitTimes(waitEvents, '2026-12-20T14:00:00Z', H2);
  assert.equal(breakdown.waitingForReviewMs, 2.5 * 3600_000, '2h30 waiting on review');
  assert.equal(breakdown.waitingForAuthorMs, 1.5 * 3600_000, '1h30 waiting on author');

  // OT-14.27: >50 named omissions are all preserved completely without truncation, and real narrative sets generatedByProvider=true.
  const files65 = Array.from({ length: 65 }, (_, i) => fd(`src/f${i + 1}.ts`, { added: 100, deleted: 0 }));
  const summary = summarizeLargePrForProvider({
    providerId: 'codex',
    manifest: manifestFromDiffResp({ files: files65 }, H1),
    prTitle: 'Large refactor',
    sourceBranch: 'feat/big',
    targetBranch: 'main',
    providerNarrative: 'Codex inspected the 5 core files.',
    maxFilesOverride: 5,
  });
  assert.equal(summary.generatedByProvider, true);
  assert.equal(summary.omittedFiles.length, 60);
  assert.match(summary.markdown, /src\/f65\.ts/);
  assert.doesNotMatch(summary.markdown, /more listed omitted file/);
  assert.equal(verifyLargePrSummaryRevision(summary, H2).needsReconfirmation, true);

  // OT-14.09: preview deduplicates team + direct handles cleanly.
  const recips = previewReviewerNotificationRecipients({
    requestedReviewers: ['@alice', '@org/platform'],
    teamRosters: { '@org/platform': ['alice', 'bob'] },
    headSha: H1,
  });
  assert.deepEqual(recips.uniqueIndividualRecipients, ['@alice', 'bob']);
});
