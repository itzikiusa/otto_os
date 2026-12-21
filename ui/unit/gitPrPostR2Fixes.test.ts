import { describe, it } from 'node:test';
import assert from 'node:assert/strict';

import {
  annotateReflogReachability,
  computeMultiRepoBatchFingerprint,
  explainConflictAncestor,
  interpretMultiRepoApplyReport,
  validateMultiRepoBatchItems,
  type MultiRepoApplyReportResp,
  type MultiRepoBatchDraftItem,
} from '../src/modules/git/gitWorktreeRecoveryInsights.ts';
import {
  buildHistoricalCommitDiffUrl,
  fileRenamesPageUrl,
  mergeDaemonRenameTraces,
  type DaemonRenameTrace,
} from '../src/modules/git/gitWorktreeBranchInsights.ts';
import {
  confirmSubmoduleCheckoutPreflight,
  type DaemonSubmoduleCheckoutReport,
} from '../src/modules/git/submoduleCheckoutPreflight.ts';
import {
  buildFirstPushTrackingPreview,
  correlateLockedWorktreeOwner,
} from '../src/modules/git/gitWorktreeSubmoduleWorktree.ts';
import {
  resolvePushTrackingContext,
  runPushPreflight,
} from '../src/modules/git/pushPreflight.ts';
import {
  buildSiblingBranchCommitsFromLog,
  detectInheritedFeatureCommits,
  mapRefsToBranchTips,
} from '../src/modules/git/prDiffIntelligence.ts';
import {
  acceptPinnedPrCommits,
  clearPinnedPrCommitsForHead,
  describeMergeStrategyEffects,
  detectDuplicateMergedPatch,
  linkRevertedPrEvidence,
  loadComparablePrPatchFiles,
  resolvePinnedPrCommitCount,
  resolveRevertedPrEvidence,
  type PinnedPrCommitsState,
} from '../src/modules/git/prMergeIntel.ts';
import {
  assessWaitPushTiming,
  buildWaitEventsFromPr,
  computePrWaitTimes,
  findPostPushReplies,
  resolveRecordedPushTimestamp,
  resolveUnansweredQuestionNavigation,
} from '../src/modules/git/prReviewSignals.ts';
import type { FileDiff, PrComment, PrCommit, PrDetail } from '../src/lib/api/types';

// ── OT-13.02: Multi-repo batch validation, invalidation & apply failures ────

describe('OT-13.02 multi-repo batch rehearsal & apply handling', () => {
  it('refuses rehearsal when any checked repo has a blank pinned base SHA instead of silently dropping it', () => {
    const items: MultiRepoBatchDraftItem[] = [
      {
        repo_id: 'r1',
        label: 'api',
        selected: true,
        branch: 'main',
        expected_base_sha: '111111111111',
        target_ref_or_sha: 'origin/main',
        strategy: 'fast_forward',
      },
      {
        repo_id: 'r2',
        label: 'web',
        selected: true,
        branch: 'main',
        expected_base_sha: '222222222222',
        target_ref_or_sha: 'origin/main',
        strategy: 'fast_forward',
      },
      {
        repo_id: 'r3',
        label: 'conflict-repo',
        selected: true,
        branch: 'main',
        expected_base_sha: '   ', // blank pin (e.g. refs failed to load)
        target_ref_or_sha: 'origin/main',
        strategy: 'fast_forward',
      },
    ];

    const v = validateMultiRepoBatchItems(items);
    assert.equal(v.ok, false);
    assert.equal(v.incompleteRows.length, 1);
    assert.equal(v.incompleteRows[0].label, 'conflict-repo');
    assert.deepEqual(v.incompleteRows[0].missingFields, ['pinned base SHA']);
    assert.match(v.error ?? '', /conflict-repo/i);
    assert.match(v.error ?? '', /pinned base SHA/i);
  });

  it('invalidates the rehearsal fingerprint whenever any checked selection or input changes', () => {
    const before: MultiRepoBatchDraftItem[] = [
      {
        repo_id: 'r1',
        label: 'api',
        selected: true,
        branch: 'main',
        expected_base_sha: '1111111',
        target_ref_or_sha: 'origin/main',
        strategy: 'fast_forward',
      },
      {
        repo_id: 'r2',
        label: 'web',
        selected: false,
        branch: 'main',
        expected_base_sha: '2222222',
        target_ref_or_sha: 'origin/main',
        strategy: 'fast_forward',
      },
    ];
    const fp1 = computeMultiRepoBatchFingerprint(before);
    const edited = before.map((it) => (it.repo_id === 'r2' ? { ...it, selected: true } : it));
    const fp2 = computeMultiRepoBatchFingerprint(edited);
    assert.notEqual(fp1, fp2);

    const strategyChanged = before.map((it) =>
      it.repo_id === 'r1' ? { ...it, strategy: 'rebase' as const } : it,
    );
    assert.notEqual(fp1, computeMultiRepoBatchFingerprint(strategyChanged));
  });

  it('reads actual MultiRepoApplyReport and retains failed/partial outcomes without announcing success', () => {
    const failedApply: MultiRepoApplyReportResp = {
      entries: [
        {
          label: 'api',
          repo_path: '/ws/api',
          branch: 'main',
          strategy: 'fast_forward',
          outcome: { kind: 'updated', before_sha: '11111111', after_sha: 'aaaaaaaa' },
        },
        {
          label: 'web',
          repo_path: '/ws/web',
          branch: 'main',
          strategy: 'fast_forward',
          outcome: { kind: 'failed', error: 'non-fast-forward update rejected' },
        },
      ],
      applied_count: 1,
      already_up_to_date_count: 0,
      skipped_count: 0,
      failed_count: 1,
      all_succeeded: false,
    };

    const res = interpretMultiRepoApplyReport(failedApply);
    assert.equal(res.ok, false);
    assert.equal(res.partial, true);
    assert.equal(res.toastTone, 'error');
    assert.equal(res.shouldClearRehearsal, false);
    assert.match(res.summary, /1 updated/);
    assert.match(res.summary, /1 failed/);
    assert.match(res.summary, /non-fast-forward update rejected/);
  });
});

// ── OT-13.05: Paginated file-history rename map across page 2+ ──────────────

describe('OT-13.05 paginated file-history rename trace', () => {
  it('merges page 2 rename steps so a pre-move commit on page 2 resolves to its historical path', () => {
    assert.equal(
      fileRenamesPageUrl('r1', 'new/file.ts', 200, 200),
      '/repos/r1/file-history/renames?path=new%2Ffile.ts&limit=200&skip=200',
    );

    const page1: DaemonRenameTrace = {
      current_path: 'new/file.ts',
      steps: [
        {
          sha: 'c201',
          short_sha: 'c201',
          timestamp: 201,
          author: 'Dev',
          subject: 'latest edit',
          status: 'modified',
          previous_path: null,
          path: 'new/file.ts',
          similarity_pct: null,
          folder_moved: false,
        },
      ],
      distinct_paths: ['new/file.ts'],
      rename_count: 0,
      folder_move_count: 0,
      summary: '1 commit',
    };

    const page2: DaemonRenameTrace = {
      current_path: 'new/file.ts',
      steps: [
        {
          sha: 'c_move',
          short_sha: 'c_move',
          timestamp: 100,
          author: 'Dev',
          subject: 'move file',
          status: 'renamed',
          previous_path: 'old/file.ts',
          path: 'new/file.ts',
          similarity_pct: 95,
          folder_moved: true,
        },
        {
          sha: 'c_pre',
          short_sha: 'c_pre',
          timestamp: 50,
          author: 'Dev',
          subject: 'pre-move edit',
          status: 'modified',
          previous_path: null,
          path: 'old/file.ts',
          similarity_pct: null,
          folder_moved: false,
        },
      ],
      distinct_paths: ['new/file.ts', 'old/file.ts'],
      rename_count: 1,
      folder_move_count: 1,
      summary: 'moved once',
    };

    const merged = mergeDaemonRenameTraces(page1, page2);
    assert.ok(merged);
    assert.equal(merged.steps.length, 3);
    assert.equal(merged.rename_count, 1);
    assert.equal(merged.folder_move_count, 1);

    const preStep = merged.steps.find((s) => s.sha === 'c_pre')!;
    const preReq = buildHistoricalCommitDiffUrl('r1', 'new/file.ts', 'c_pre', {
      path: preStep.path,
      previousPath: preStep.previous_path ?? null,
    });
    assert.equal(preReq.isRename, false);
    assert.equal(preReq.historicalPath, 'old/file.ts');
    assert.match(preReq.url, /path=old%2Ffile\.ts/);

    const moveStep = merged.steps.find((s) => s.sha === 'c_move')!;
    const moveReq = buildHistoricalCommitDiffUrl('r1', 'new/file.ts', 'c_move', {
      path: moveStep.path,
      previousPath: moveStep.previous_path ?? null,
    });
    assert.equal(moveReq.isRename, true);
    assert.doesNotMatch(moveReq.url, /&path=/);
  });
});

// ── OT-13.08: Common nested-submodule checkout preflight (PR + graph) ───────

describe('OT-13.08 shared submodule checkout preflight for PR and graph checkouts', () => {
  it('warns and aborts checkout on untracked file inside submodule at unchanged gitlink when user declines', async () => {
    const calls: string[] = [];
    const confirmMessages: string[] = [];
    const report: DaemonSubmoduleCheckoutReport = {
      target_ref: 'feat/pr-branch',
      has_dirty_submodules: true,
      blocking_paths: ['vendor/sub'],
      submodules: [
        {
          path: 'vendor/sub',
          recorded_sha: 'aaaa1111',
          pointer_changed: false,
          staged_count: 0,
          unstaged_count: 0,
          untracked_count: 1,
          dirty: true,
        },
      ],
      guidance: 'Dirty submodule',
    };

    const declined = await confirmSubmoduleCheckoutPreflight('repo-1', 'feat/pr-branch', {
      get: async <T>(url: string) => {
        calls.push(url);
        return report as unknown as T;
      },
      confirm: async (msg) => {
        confirmMessages.push(msg);
        return false;
      },
    });
    assert.equal(declined.proceed, false);
    assert.equal(declined.assessment.hasDirtySubmodules, true);
    assert.equal(calls.length, 1);
    assert.match(calls[0], /submodules\/checkout-preflight\?target=feat%2Fpr-branch/);
    assert.match(confirmMessages[0], /vendor\/sub/);

    const accepted = await confirmSubmoduleCheckoutPreflight('repo-1', 'feat/pr-branch', {
      get: async <T>() => report as unknown as T,
      confirm: async () => true,
    });
    assert.equal(accepted.proceed, true);
  });
});

// ── OT-13.10: Explicit lock owner ID beats newest-first same-dir session ────

describe('OT-13.10 worktree lock owner resolution with multiple sessions in same directory', () => {
  it('prioritizes explicit otto-agent:s1 over newer session s2 in the same directory', () => {
    const wt = {
      path: '/ws/wt-shared',
      branch: 'feat/x',
      locked: true,
      lock_reason: 'otto-agent:s1',
    };
    const sessions = [
      {
        sessionId: 's2',
        agentName: 'Newer Agent',
        provider: 'claude',
        status: 'running',
        worktreePath: '/ws/wt-shared',
      },
      {
        sessionId: 's1',
        agentName: 'Owner Agent',
        provider: 'codex',
        status: 'running',
        worktreePath: '/ws/wt-shared',
      },
    ];
    const link = correlateLockedWorktreeOwner(wt, sessions, true);
    assert.ok(link);
    assert.equal(link.owner?.sessionId, 's1');
    assert.equal(link.owner?.agentName, 'Owner Agent');
    assert.equal(link.ownershipStatus, 'active');

    // When explicit owner s1 is absent, do NOT misattribute lock to unrelated s2 in same dir.
    const orphaned = correlateLockedWorktreeOwner(wt, [sessions[0]], true);
    assert.ok(orphaned);
    assert.equal(orphaned.owner, null);
    assert.equal(orphaned.ownershipStatus, 'orphaned');
    assert.match(orphaned.badgeLabel, /s1/);
  });
});

// ── OT-13.11: First-push preview uses remote_sha, never destination_hash ────

describe('OT-13.11 pushFlow tracking mapping ignores destination_hash', () => {
  it('treats empty remote with truthy destination_hash as new or unknown, never existing', async () => {
    const target = {
      branch: 'feat/new',
      source_sha: '1234567890abcdef',
      remote: 'origin',
      destination_ref: 'refs/heads/feat/new',
      destination_hash: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
      remote_sha: null,
    };

    // Case 1: Empty remote confirmed via ls-remote (`remote_absent`).
    const ctxNew = resolvePushTrackingContext(target, { branch: 'feat/new', upstream: null }, {
      sha: null,
      source: 'remote_absent',
    });
    assert.equal(ctxNew.remoteBranchExists, false);
    const previewNew = buildFirstPushTrackingPreview({
      localBranch: ctxNew.localBranch,
      existingUpstream: ctxNew.existingUpstream,
      targetRemote: target.remote,
      targetRemoteBranch: ctxNew.targetRemoteBranch,
      remoteBranchExists: ctxNew.remoteBranchExists,
      commitsAhead: 2,
    });
    assert.equal(previewNew.remoteBranchState, 'new');
    assert.match(previewNew.summary, /will create origin\/feat\/new/);
    assert.doesNotMatch(previewNew.summary, /existing remote branch/i);

    // Case 2: Remote ref probe unavailable -> unknown destination (NOT existing!).
    const ctxUnknown = resolvePushTrackingContext(target, { branch: 'feat/new', upstream: null }, null);
    assert.equal(ctxUnknown.remoteBranchExists, null);
    const previewUnknown = buildFirstPushTrackingPreview({
      localBranch: ctxUnknown.localBranch,
      existingUpstream: ctxUnknown.existingUpstream,
      targetRemote: target.remote,
      targetRemoteBranch: ctxUnknown.targetRemoteBranch,
      remoteBranchExists: ctxUnknown.remoteBranchExists,
      commitsAhead: 2,
    });
    assert.equal(previewUnknown.remoteBranchState, 'unknown');
    assert.match(previewUnknown.summary, /unknown/i);
    assert.doesNotMatch(previewUnknown.summary, /links to existing/i);

    // Verify runPushPreflight message for unknown destination also avoids promising existing link.
    let preflightMessage = '';
    await runPushPreflight(
      'r1',
      { remote: 'origin', branch: 'feat/new' },
      {
        post: async () => ({ ok: true, commits_ahead: 2 }),
        tracking: ctxUnknown,
        confirm: async (msg) => {
          preflightMessage = msg;
          return false;
        },
      },
    );
    assert.match(preflightMessage, /unknown/i);
    assert.doesNotMatch(preflightMessage, /existing remote branch/i);

    // Case 3: Known remote_sha -> existing remote branch.
    const ctxExists = resolvePushTrackingContext(
      { ...target, remote_sha: 'abcdef1234567890' },
      { branch: 'feat/new', upstream: null },
      null,
    );
    assert.equal(ctxExists.remoteBranchExists, true);
  });
});

// ── OT-13.18: Absent stage 1 takes precedence over branch merge-base SHA ────

describe('OT-13.18 add/add conflict with branch merge-base SHA', () => {
  it('reports no common ancestor when hasBaseStage is false even if ancestorSha is populated', () => {
    const note = explainConflictAncestor({
      operation: 'merge',
      oursLabel: 'HEAD',
      theirsLabel: 'feat/add',
      baseLines: [],
      hasBaseStage: false,
      ancestorSha: 'deadbeef1234567890',
      ancestorSubject: 'branch merge-base commit',
      isCrissCross: false,
    });
    assert.equal(note.hasCommonAncestor, false);
    assert.equal(note.title, 'No common ancestor');
    assert.match(note.explanation, /add\/add/i);
  });
});

// ── OT-13.25: Unknown reflog reachability when walk is incomplete ───────────

describe('OT-13.25 reflog reachability unknown state', () => {
  it('marks unverified commits unknown instead of unreachable when reachability walk is incomplete', () => {
    const entries = [
      { selector: 'HEAD@{0}', sha: 'aaaa1111', subject: 'head', author: 'Dev', date: '2026-12-01' },
      { selector: 'HEAD@{1}', sha: 'deep9999', subject: 'deep ancestor', author: 'Dev', date: '2026-12-01' },
    ];
    const annotated = annotateReflogReachability(entries, new Set(['aaaa1111']), {
      complete: false,
      unknownShas: new Set(['deep9999']),
    });
    assert.equal(annotated.unreachableCount, 0);
    assert.equal(annotated.unknownCount, 1);
    assert.equal(annotated.items[1].reachabilityState, 'unknown');
  });
});

// ── OT-14.05: Map /refs local branch SHAs into inherited commit analysis ────

describe('OT-14.05 sibling branch tips mapped from /refs', () => {
  it('detects unlabelled commit inherited from feat/a using real /refs response shape across H2', () => {
    const refsResp = {
      local: [
        { name: 'main', sha: '0000aaaa', is_current: false, upstream: null, ahead: 0, behind: 0 },
        { name: 'feat/a', sha: '1111bbbb', is_current: false, upstream: null, ahead: 1, behind: 0 },
        { name: 'feat/b', sha: '2222cccc', is_current: true, upstream: null, ahead: 2, behind: 0 },
      ],
      remote: [],
      tags: [],
    };
    const logCommits = [
      { sha: '3333dddd', parents: ['2222cccc'] }, // H2 commit on feat/b
      { sha: '2222cccc', parents: ['1111bbbb'] }, // H1 own commit on feat/b
      { sha: '1111bbbb', parents: ['0000aaaa'] }, // unlabelled commit from feat/a
      { sha: '0000aaaa', parents: [] }, // main
    ];

    const branchTips = mapRefsToBranchTips(refsResp);
    assert.equal(branchTips.find((b) => b.name === 'feat/a')?.commit_sha, '1111bbbb');

    const siblingMap = buildSiblingBranchCommitsFromLog({
      sourceBranch: 'feat/b',
      targetBranch: 'main',
      branches: branchTips,
      logCommits,
    });
    assert.deepEqual(siblingMap['feat/a'], ['1111bbbb']);

    const prCommitsH2: PrCommit[] = [
      { sha: '1111bbbb', short_sha: '1111bbb', subject: 'refactor helper', author: 'A', date: '2026-12-01T10:00:00Z' },
      { sha: '2222cccc', short_sha: '2222ccc', subject: 'feat b part 1', author: 'B', date: '2026-12-01T11:00:00Z' },
      { sha: '3333dddd', short_sha: '3333ddd', subject: 'feat b part 2', author: 'B', date: '2026-12-01T12:00:00Z' },
    ];
    const assessed = detectInheritedFeatureCommits({
      headSha: prCommitsH2[prCommitsH2.length - 1].sha,
      sourceBranch: 'feat/b',
      targetBranch: 'main',
      commits: prCommitsH2,
      siblingBranchCommits: siblingMap,
    });
    assert.equal(assessed.hasInheritedCommits, true);
    assert.equal(assessed.revisionPin.expectedHeadSha, '3333dddd');
    assert.equal(assessed.findings[0].sha, '1111bbbb');
    assert.equal(assessed.findings[0].suspectedBranch, 'feat/a');
  });
});

// ── OT-14.14: Insights & Conversation share thread-ID fallback on removed path ─

describe('OT-14.14 unified unanswered-question navigation across removed paths and single-commit filter', () => {
  it('routes a removed-at-H2 inline question to conversation thread ID and clears single-commit selection', () => {
    const inlineComments: PrComment[] = [
      {
        id: 'c-removed',
        thread_id: 'th-removed',
        author: 'bob',
        body: 'Why was this helper here?',
        created_at: '2026-12-01T10:00:00Z',
        path: 'src/deleted_at_h2.ts',
        line: 14,
        side: 'new',
        resolved: false,
        outdated: false,
        replies: [],
      },
    ];
    const h2DiffPaths = new Set(['src/kept.ts']);

    const navRemoved = resolveUnansweredQuestionNavigation(
      { threadId: 'th-removed', path: 'src/deleted_at_h2.ts', line: 14, side: 'new' },
      { inlineComments, diffPaths: h2DiffPaths, activeCommitSha: 'commit-1' },
    );
    assert.equal(navRemoved.kind, 'jump_conversation_thread');
    assert.equal(navRemoved.clearCommitFilter, true);
    assert.equal(navRemoved.threadId, 'th-removed');
    assert.equal(navRemoved.expandInline, true);

    const navPresent = resolveUnansweredQuestionNavigation(
      { threadId: 'th-kept', path: 'src/kept.ts', line: 22, side: 'new' },
      { inlineComments, diffPaths: h2DiffPaths, activeCommitSha: 'commit-1' },
    );
    assert.equal(navPresent.kind, 'jump_file');
    assert.equal(navPresent.clearCommitFilter, true);
    if (navPresent.kind === 'jump_file') {
      assert.equal(navPresent.path, 'src/kept.ts');
    }
  });
});

// ── OT-14.15 & OT-14.25: Delayed polling never corrupts replies or wait split ─

describe('OT-14.15 & OT-14.25 delayed polling push timing and per-reply post-push IDs', () => {
  it('reports unavailable on delayed poll_observed push and marks only individual post-push reply IDs when push time is recorded', () => {
    const thread: PrComment = {
      id: 'c-root',
      thread_id: 'th-1',
      author: 'reviewer',
      body: 'Please check edge case?',
      created_at: '2026-12-01T12:50:00Z',
      path: 'src/app.ts',
      line: 10,
      side: 'new',
      resolved: false,
      replies: [
        {
          id: 'r-before',
          author: 'author',
          body: 'Fixing now',
          created_at: '2026-12-01T12:55:00Z',
          path: null,
          line: null,
          side: null,
          resolved: false,
          replies: [],
        },
        {
          id: 'r-after',
          author: 'reviewer',
          body: 'Looks good after push!',
          created_at: '2026-12-01T13:01:00Z',
          path: null,
          line: null,
          side: null,
          resolved: false,
          replies: [],
        },
      ],
    };

    // Delayed poll resumes at 13:05 after a 13:00 push: poll_observed MUST NOT exclude 13:01 reply!
    const pollOnly = [{ at: '2026-12-01T13:05:00Z', headSha: 'h2', actor: 'author', source: 'poll_observed' as const }];
    assert.equal(resolveRecordedPushTimestamp(pollOnly), null);
    const unavailableReport = findPostPushReplies([thread], null, {
      headSha: 'h2',
      prAuthor: 'author',
      observedPushEvents: pollOnly,
    });
    assert.equal(unavailableReport.pushBoundaryAvailable, false);
    assert.equal(unavailableReport.pushBoundarySource, 'unavailable');
    assert.match(unavailableReport.pushBoundaryNote ?? '', /polling|unavailable/i);

    // Recorded push at 13:00 marks ONLY individual reply ID `r-after` (NOT `c-root` or `r-before`).
    const recorded = [{ at: '2026-12-01T13:00:00Z', headSha: 'h2', actor: 'author', source: 'recorded_push' as const }];
    const recordedReport = findPostPushReplies([thread], null, {
      headSha: 'h2',
      prAuthor: 'author',
      observedPushEvents: recorded,
    });
    assert.equal(recordedReport.pushBoundaryAvailable, true);
    assert.equal(recordedReport.postPushCommentIds.has('r-after'), true);
    assert.equal(recordedReport.postPushCommentIds.has('r-before'), false);
    assert.equal(recordedReport.postPushCommentIds.has('c-root'), false);
  });

  it('does not charge the author 2 hours when a 13:30 push is observed by delayed polling at 14:00', () => {
    const pr = {
      number: 99,
      title: 'Fix race',
      state: 'open',
      author: 'alice',
      source_branch: 'fix/race',
      target_branch: 'main',
      head_sha: 'h2222222',
      created_at: '2026-12-01T10:00:00Z',
      updated_at: '2026-12-01T14:00:00Z',
      url: 'https://example/pr/99',
      draft: false,
      description_md: '',
      comments: [],
      approved_by: [],
      reviewers: [
        {
          name: 'bob',
          approved: false,
          changes_requested: true,
          avatar_url: null,
          reviewed_at: '2026-12-01T12:00:00Z',
        },
      ],
      mergeable: true,
    } as unknown as PrDetail;

    const delayedPollEvents = [
      { at: '2026-12-01T14:00:00Z', headSha: 'h2222222', actor: 'alice', source: 'poll_observed' as const },
    ];
    const eventsFromPoll = buildWaitEventsFromPr(pr, null, { pushEvents: delayedPollEvents });
    assert.equal(
      eventsFromPoll.some((e) => e.kind === 'author_push'),
      false,
      'delayed poll_observed timestamp MUST NOT be injected as an author_push event',
    );
    const timing = assessWaitPushTiming(null, delayedPollEvents);
    assert.equal(timing.missingPushTiming, true);
    assert.match(timing.reason ?? '', /poll|timestamp/i);

    // With an actual recorded push at 13:30, author wait is exactly 90 minutes (not 120 minutes).
    const recordedEvents = buildWaitEventsFromPr(pr, null, {
      pushEvents: [{ at: '2026-12-01T13:30:00Z', headSha: 'h2222222', actor: 'alice', source: 'recorded_push' }],
    });
    const breakdown = computePrWaitTimes(recordedEvents, '2026-12-01T14:30:00Z', 'h2222222');
    assert.equal(breakdown.waitingForAuthorMs, 90 * 60_000);
  });
});

// ── OT-14.20: Clear commit count on head change & fail closed on H2 error ───

describe('OT-14.20 merge commit count resets on head change and rejects stale H1 commits', () => {
  it('clears H1 count on 409/H2 probe and renders unknown when H2 commit fetches fail', () => {
    const h1Commits: PrCommit[] = [
      { sha: '1111001', short_sha: '1111001', subject: 'c1', author: 'A', date: '2026-12-01T10:00:00Z' },
      { sha: '1111002', short_sha: '1111002', subject: 'c2', author: 'A', date: '2026-12-01T10:01:00Z' },
      { sha: '1111003', short_sha: '1111003', subject: 'c3', author: 'A', date: '2026-12-01T10:02:00Z' },
      { sha: '1111004', short_sha: '1111004', subject: 'c4', author: 'A', date: '2026-12-01T10:03:00Z' },
    ];
    let state: PinnedPrCommitsState = acceptPinnedPrCommits('1111004', h1Commits);
    assert.equal(resolvePinnedPrCommitCount(state, '1111004'), 4);

    // 409 -> re-probe H2 (`2222005`): clear immediately!
    state = clearPinnedPrCommitsForHead(state, '2222005');
    assert.equal(resolvePinnedPrCommitCount(state, '2222005'), null);

    // A stale H1 response arriving late MUST be rejected for H2.
    const rejected = acceptPinnedPrCommits('2222005', h1Commits);
    assert.equal(rejected.commits, null);
    assert.equal(resolvePinnedPrCommitCount(rejected, '2222005'), null);

    // Strategy matrix with failed H2 commit fetch renders unknown (not 5 added commits from H1!).
    const matrix = describeMergeStrategyEffects({
      provider: 'github',
      sourceBranch: 'feat/x',
      targetBranch: 'main',
      headSha: '2222005',
      commitCount: resolvePinnedPrCommitCount(state, '2222005'),
    });
    assert.equal(matrix.commitCountKnown, false);
    const mergeEffect = matrix.effects.find((e) => e.strategy === 'merge')!;
    assert.equal(mergeEffect.resultingCommitsOnTarget, null);
    assert.match(mergeEffect.summary, /unknown number of commits/i);
  });
});

// ── OT-14.21: Summary-loading path loads pinned full patch for duplicate check ─

describe('OT-14.21 duplicate merged patch detection through summary-loading path', () => {
  it('loads pinned full patch on H1 (exact_duplicate) and transitions to partial_duplicate on H2', async () => {
    const fileAHunk: FileDiff = {
      path: 'src/dup.ts',
      old_path: null,
      status: 'modified',
      is_binary: false,
      added: 1,
      deleted: 0,
      hunks: [
        {
          header: '@@ -1,1 +1,2 @@',
          lines: [
            { origin: 'context', content: 'export const x = 1;', old_line: 1, new_line: 1 },
            { origin: 'add', content: 'export const y = 2;', old_line: null, new_line: 2 },
          ],
        },
      ],
    };
    const fileBNovel: FileDiff = {
      path: 'src/novel.ts',
      old_path: null,
      status: 'added',
      is_binary: false,
      added: 1,
      deleted: 0,
      hunks: [
        {
          header: '@@ -0,0 +1,1 @@',
          lines: [{ origin: 'add', content: 'export const z = 3;', old_line: null, new_line: 1 }],
        },
      ],
    };

    const mergedCandidates = [
      {
        id: 'pr-10',
        label: 'PR #10 (“Already landed”)',
        prNumber: 10,
        mergeCommitSha: '9999aaaa',
        files: [fileAHunk],
      },
    ];

    // Summary-only Files payload at H1 (no hunks, no fingerprint).
    const h1Summary: FileDiff[] = [{ ...fileAHunk, hunks: [] }];
    const fetchedUrls: string[] = [];
    const h1Comparable = await loadComparablePrPatchFiles({
      repoId: 'r1',
      prNumber: 20,
      headSha: 'h1111111',
      summaryFiles: h1Summary,
      fetchFullDiff: async (url) => {
        fetchedUrls.push(url);
        return { files: [fileAHunk] };
      },
    });
    assert.equal(fetchedUrls[0], '/repos/r1/prs/20/diff?rev=h1111111');
    const h1Report = detectDuplicateMergedPatch({
      headSha: 'h1111111',
      files: h1Comparable,
      mergedCandidates,
    });
    assert.equal(h1Report.status, 'exact_duplicate');

    // H2 adds a novel file (summary-only again) -> transitions to partial_duplicate.
    const h2Summary: FileDiff[] = [{ ...fileAHunk, hunks: [] }, { ...fileBNovel, hunks: [] }];
    const h2Comparable = await loadComparablePrPatchFiles({
      repoId: 'r1',
      prNumber: 20,
      headSha: 'h2222222',
      summaryFiles: h2Summary,
      fetchFullDiff: async (url) => {
        fetchedUrls.push(url);
        return { files: [fileAHunk, fileBNovel] };
      },
    });
    assert.equal(fetchedUrls[1], '/repos/r1/prs/20/diff?rev=h2222222');
    const h2Report = detectDuplicateMergedPatch({
      headSha: 'h2222222',
      files: h2Comparable,
      mergedCandidates,
    });
    assert.equal(h2Report.status, 'partial_duplicate');
    assert.deepEqual(h2Report.matches[0].duplicatedPaths, ['src/dup.ts']);
    assert.deepEqual(h2Report.matches[0].novelPaths, ['src/novel.ts']);
  });
});

// ── OT-14.22: Resolve SHA-only reverts & verify merge commit before checks ──

describe('OT-14.22 revert evidence resolution for SHA-only and PR-number forms', () => {
  it('resolves standard SHA-only revert (`This reverts commit <sha>.`) and verifies original merge commit', async () => {
    const probe = linkRevertedPrEvidence({
      headSha: 'revhead1',
      title: 'Revert broken change',
      description: 'This reverts commit 7777aaaa8888.',
      knownEvidence: [],
    });
    assert.equal(probe.isRevertPr, true);
    assert.equal(probe.revertedPrNumber, null);
    assert.equal(probe.revertedCommitSha, '7777aaaa8888');

    const resolved = await resolveRevertedPrEvidence(probe, {
      getLocalLog: async () => [{ sha: '7777aaaa8888', subject: 'feat: cache (#55)' }],
      listMergedPrs: async () => [],
      getPr: async (n) =>
        n === 55
          ? {
              number: 55,
              title: 'OT-99 Add cache',
              head_sha: '1111head',
              approved_by: ['carol'],
              updated_at: '2026-11-30T10:00:00Z',
            }
          : null,
      getChecks: async () => ({
        ci: { state: 'success' },
        head_sha: '1111head',
        merge_commit_sha: '7777aaaa8888',
        tested_sha: '7777aaaa8888',
      }),
    });
    assert.ok(resolved.evidence);
    assert.equal(resolved.evidence.prNumber, 55);
    assert.equal(resolved.evidence.mergeCommitSha, '7777aaaa8888');
    assert.equal(resolved.evidence.ciVerdict, 'success');
    assert.equal(resolved.evidence.mergeCommitVerified, true);
  });

  it('refuses to substitute head_sha as merge_commit_sha and reports unavailable for unverified squash checks', async () => {
    const probe = linkRevertedPrEvidence({
      headSha: 'revhead2',
      title: 'Revert "Add billing" (#88)',
      description: '',
      knownEvidence: [],
    });
    assert.equal(probe.revertedPrNumber, 88);

    // Case 1: Forge does not report merge_commit_sha -> unavailable (NEVER substitute head_sha!).
    const missingMerge = await resolveRevertedPrEvidence(probe, {
      listMergedPrs: async () => [],
      getPr: async () => ({
        number: 88,
        title: 'Add billing',
        head_sha: 'head8888888',
        approved_by: ['dana'],
      }),
      getChecks: async () => ({
        ci: { state: 'success' },
        head_sha: 'head8888888',
        tested_sha: 'head8888888',
        merge_commit_sha: null,
      }),
    });
    assert.equal(missingMerge.evidence, null);
    assert.match(missingMerge.unavailableReason ?? '', /refusing to substitute pre-merge head/i);

    const linkedMissing = linkRevertedPrEvidence({
      headSha: 'revhead2',
      title: 'Revert "Add billing" (#88)',
      description: '',
      knownEvidence: [],
      unavailableReason: missingMerge.unavailableReason,
    });
    assert.equal(linkedMissing.evidenceStatus, 'unavailable');

    // Case 2: Squash merge has distinct merge_commit_sha vs tested head_sha -> do NOT claim green merge CI.
    const squashMismatch = await resolveRevertedPrEvidence(probe, {
      listMergedPrs: async () => [],
      getPr: async () => ({
        number: 88,
        title: 'Add billing',
        head_sha: 'head8888888',
        approved_by: ['dana'],
      }),
      getChecks: async () => ({
        ci: { state: 'success' },
        head_sha: 'head8888888',
        tested_sha: 'head8888888',
        merge_commit_sha: 'squash9999999',
      }),
    });
    assert.ok(squashMismatch.evidence);
    assert.equal(squashMismatch.evidence.mergeCommitSha, 'squash9999999');
    assert.match(squashMismatch.evidence.ciVerdict, /unavailable/i);
  });
});
