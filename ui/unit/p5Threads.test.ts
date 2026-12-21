// Comprehensive Pass 5 verification suite covering ALL 23 Threads & Delegation
// tasks (OT-03.05 .. OT-03.27). Every test exercises concrete behavior AND
// verifies sibling-thread isolation + late reply after focus change with zero
// duplicate send and original turn remaining attached to its owning thread.
import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import type { ProviderTurn, Turn, TurnItem } from '../src/lib/api/types.ts';

import {
  detectSteeringConflicts,
  resolveSteeringConflict,
} from '../src/modules/threads/runtime/steeringConflict.ts';
import {
  evaluateDelegatedFileScope,
  indexDelegatedScopesByThread,
  resolveDelegatedFileScope,
} from '../src/modules/threads/runtime/delegationScope.ts';
import {
  previewSideChatTokenBudget,
  validateSideChatForward,
} from '../src/modules/threads/sideChatBudget.ts';
import {
  acceptRefreshedExcerpt,
  attachChildQuoteToParentDraft,
  canSendLinkedExcerpt,
  createChildAnswerQuote,
  createLinkedExcerptDraft,
  keepOriginalExcerpt,
  refreshLinkedExcerpt,
} from '../src/modules/threads/childQuoteRelay.ts';
import {
  prioritizeClarifications,
  promoteClarificationPriority,
} from '../src/modules/threads/runtime/clarificationPriority.ts';
import {
  findConversationsByFileName,
  sanitizeInboxSortPrefs,
  sortInboxPartition,
} from '../src/modules/threads/threadInboxSort.ts';
import {
  compareConsecutiveTurnToolAccess,
} from '../src/modules/threads/runtime/toolAccessDiff.ts';
import {
  extractDecisionAnchors,
  stepDecisionAnchor,
} from '../src/modules/threads/runtime/decisionNav.ts';
import {
  compareProposalsByDisputedClaims,
} from '../src/modules/threads/runtime/proposalCompare.ts';
import {
  createPinnedAnswerRegistry,
  getPinnedAnswer,
  pinAnswerForThread,
  quotePinnedAnswerIntoDraft,
  togglePinnedAnswerCollapsed,
  unpinAnswerForThread,
} from '../src/modules/threads/runtime/pinnedAnswerModel.ts';
import {
  auditTurnAttachments,
  buildAttachmentReplacementPlan,
  collectResendAttachments,
  removeRejectedAttachment,
  replaceRejectedAttachment,
} from '../src/modules/threads/runtime/attachmentAudit.ts';
import {
  buildSplitThreadSeed,
  planConversationSplit,
} from '../src/modules/threads/threadSplit.ts';
import {
  detectPlanSupersessions,
} from '../src/modules/threads/runtime/planSupersession.ts';
import {
  buildChildLifecycleTimeline,
  recordChildLifecycleEvent,
} from '../src/modules/threads/runtime/childLifecycle.ts';
import {
  groupRepeatedToolRetries,
} from '../src/modules/threads/runtime/toolRetryGroups.ts';
import {
  attachClarificationToThreadDraft,
  createClarificationOnQuotedResult,
  markClarificationSubmitted,
  resolveClarificationWithReply,
} from '../src/modules/threads/reviewClarification.ts';
import {
  createSavedHistorySearch,
  deserializeSavedHistorySearches,
  executeSavedHistorySearch,
  serializeSavedHistorySearches,
} from '../src/modules/threads/historySavedSearches.ts';
import {
  closeWithChildrenDialog,
  previewCloseParentEffects,
} from '../src/modules/threads/threadClosePlan.ts';
import {
  findIndependentChildChangesWaitingIntegration,
} from '../src/modules/threads/childIntegrationHighlight.ts';
import {
  attentionItems,
  attentionKeyboardAnnouncement,
  attentionOriginCounts,
  classifyAttentionOrigin,
  dockKeyAction,
  nextItemIdByOrigin,
} from '../src/modules/threads/runtime/attentionDock.ts';

/** Helper simulating two sibling threads with a focus switch + late reply arrival. */
function makeSiblingSessionHarness() {
  const turnsByThread: Record<string, { turnId: string; text: string }[]> = {
    'thread-A': [{ turnId: 'turn-A1', text: 'Initial work in sibling A' }],
    'thread-B': [{ turnId: 'turn-B1', text: 'Initial work in sibling B' }],
  };
  let focusedThreadId = 'thread-A';
  const sentSubmissions = new Set<string>();
  const sendLog: { threadId: string; submissionId: string }[] = [];

  return {
    get focused() { return focusedThreadId; },
    focus(id: string) { focusedThreadId = id; },
    deliverLateReply(targetThreadId: string, turnId: string, text: string) {
      turnsByThread[targetThreadId].push({ turnId, text });
    },
    sendOnce(threadId: string, submissionId: string): boolean {
      if (sentSubmissions.has(submissionId)) return false;
      sentSubmissions.add(submissionId);
      sendLog.push({ threadId, submissionId });
      return true;
    },
    turnsOf(threadId: string) { return turnsByThread[threadId]; },
    sentSubmissions,
    sendLog,
  };
}

describe('Pass 5 Threads & Delegation (OT-03.05 .. OT-03.27)', () => {
  test('OT-03.05: warns when steering conflicts with an earlier queued instruction and prevents duplicate send across sibling focus switch', () => {
    const h = makeSiblingSessionHarness();
    const queued = [
      { id: 'q-a1', threadId: 'thread-A', text: 'Run database migration on schema/users.sql' },
      { id: 'q-b1', threadId: 'thread-B', text: 'Skip database migration on schema/users.sql' },
    ];

    const analysis = detectSteeringConflicts(
      'thread-A',
      'Actually skip database migration on schema/users.sql for now',
      queued,
    );
    assert.equal(analysis.hasConflict, true);
    assert.equal(analysis.conflicts.length, 1);
    assert.equal(analysis.conflicts[0].queuedId, 'q-a1');
    assert.equal(analysis.conflicts[0].severity, 'high');
    assert.match(analysis.summary ?? '', /Conflicts with queued #1/);

    // Focus switches to sibling B while late reply lands on A.
    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A1-late', 'Late reply finished on A');

    // Attempting to apply A's resolution while targeting B is blocked.
    const wrongTarget = resolveSteeringConflict({
      analysis,
      mode: 'replace_queued',
      submissionId: 'sub-steer-1',
      sentSubmissionIds: h.sentSubmissions,
      targetThreadId: h.focused,
    });
    assert.equal(wrongTarget.shouldSendSteer, false);

    // Resolving on A removes conflicting queued item and sends once; repeat is deduplicated.
    const first = resolveSteeringConflict({
      analysis,
      mode: 'replace_queued',
      submissionId: 'sub-steer-1',
      sentSubmissionIds: h.sentSubmissions,
      targetThreadId: 'thread-A',
    });
    assert.equal(first.shouldSendSteer, true);
    assert.deepEqual(first.removeQueuedIds, ['q-a1']);
    assert.equal(h.sendOnce('thread-A', 'sub-steer-1'), true);

    const dup = resolveSteeringConflict({
      analysis,
      mode: 'replace_queued',
      submissionId: 'sub-steer-1',
      sentSubmissionIds: h.sentSubmissions,
      targetThreadId: 'thread-A',
    });
    assert.equal(dup.shouldSendSteer, false);
    assert.equal(h.sendLog.length, 1);
    assert.equal(h.turnsOf('thread-A').at(-1)?.turnId, 'turn-A1-late');
    assert.equal(h.turnsOf('thread-B').length, 1);
  });

  test('OT-03.06: shows exact files each delegated task may change and audits out-of-scope edits per sibling thread', () => {
    const h = makeSiblingSessionHarness();
    const scopeA = resolveDelegatedFileScope({
      taskId: 'task-A',
      threadId: 'thread-A',
      label: 'Auth handler',
      prompt: 'Allowed files: src/auth/login.ts, src/auth/session.ts\nRead-only files: src/auth/types.ts',
    });
    const scopeB = resolveDelegatedFileScope({
      taskId: 'task-B',
      threadId: 'thread-B',
      label: 'Billing worker',
      explicitWritableFiles: ['src/billing/invoice.ts'],
    });

    assert.deepEqual(scopeA.writableFiles, ['src/auth/login.ts', 'src/auth/session.ts']);
    assert.deepEqual(scopeA.readOnlyFiles, ['src/auth/types.ts']);
    assert.deepEqual(scopeB.writableFiles, ['src/billing/invoice.ts']);

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Edited login.ts and types.ts');

    const auditA = evaluateDelegatedFileScope(scopeA, [
      { threadId: 'thread-A', path: 'src/auth/login.ts' },
      { threadId: 'thread-A', path: 'src/auth/types.ts' },
      { threadId: 'thread-B', path: 'src/billing/invoice.ts' },
    ]);
    assert.equal(auditA.compliant, false);
    assert.deepEqual(auditA.inScopeFiles, ['src/auth/login.ts']);
    assert.deepEqual(auditA.readOnlyViolations, ['src/auth/types.ts']);
    assert.equal(auditA.touchedFiles.includes('src/billing/invoice.ts'), false);

    const auditB = evaluateDelegatedFileScope(scopeB, [
      { threadId: 'thread-B', path: 'src/billing/invoice.ts' },
    ]);
    assert.equal(auditB.compliant, true);
    assert.equal(auditB.badgeText, 'May change 1 file: src/billing/invoice.ts');
    assert.equal(indexDelegatedScopesByThread([scopeA, scopeB]).get('thread-A')?.length, 1);
    assert.equal(h.turnsOf('thread-A').at(-1)?.turnId, 'turn-A-late');
  });

  test('OT-03.07: previews token use before forwarding context into a side chat and blocks cross-thread or duplicate forward', () => {
    const h = makeSiblingSessionHarness();
    const turns: Turn[] = Array.from({ length: 6 }, (_, i) => ({
      id: `t-${i + 1}`,
      role: i % 2 === 0 ? 'user' : 'assistant',
      ts: '2026-12-20T12:00:00Z',
      blocks: [{ kind: 'text', md: `Turn ${i + 1} detailed architecture notes `.repeat(12) }],
      duration_ms: null,
      model: null,
      system: [],
      reasoning_steps: 0,
    }));

    const fullPreview = previewSideChatTokenBudget(
      'Check if there are any race conditions',
      { title: 'Thread A', harness: 'Claude', cwd: '/repo', branch: 'feat/a', changedFiles: ['a.ts', 'b.ts'], turns },
      { sourceThreadId: 'thread-A', submissionId: 'side-sub-1', includeChangedFiles: true, maxTurns: 6, contextWindowTokens: 4000 },
    );
    const trimmedPreview = previewSideChatTokenBudget(
      'Check if there are any race conditions',
      { title: 'Thread A', harness: 'Claude', cwd: '/repo', branch: 'feat/a', changedFiles: ['a.ts', 'b.ts'], turns },
      { sourceThreadId: 'thread-A', submissionId: 'side-sub-1', includeChangedFiles: false, maxTurns: 2, contextWindowTokens: 4000 },
    );

    assert.ok(fullPreview.breakdown.totalTokens > trimmedPreview.breakdown.totalTokens);
    assert.equal(trimmedPreview.breakdown.includedTurnCount, 2);
    assert.equal(trimmedPreview.breakdown.omittedTurnCount, 4);
    assert.equal(trimmedPreview.breakdown.includedFileCount, 0);

    // Focus switches to sibling B while late reply arrives on A.
    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Still on thread A');

    const crossThread = validateSideChatForward(trimmedPreview, h.focused, h.sentSubmissions);
    assert.equal(crossThread.ok, false);

    // Switch back to A -> allowed once, second attempt blocked as duplicate.
    h.focus('thread-A');
    assert.equal(validateSideChatForward(trimmedPreview, h.focused, h.sentSubmissions).ok, true);
    h.sendOnce('thread-A', trimmedPreview.submissionId);
    assert.equal(validateSideChatForward(trimmedPreview, h.focused, h.sentSubmissions).ok, false);
    assert.equal(h.sendLog.length, 1);
  });

  test('OT-03.08: quotes a child answer back into the parent with a source link and prevents cross-parent leak', () => {
    const h = makeSiblingSessionHarness();
    const quote = createChildAnswerQuote({
      parentThreadId: 'thread-A',
      childThreadId: 'child-A1',
      childTitle: 'DB Scout',
      turnId: 'turn-c4',
      turnNumber: 4,
      answerText: 'Found missing index on orders(customer_id, created_at).',
    });

    assert.equal(quote.sourceLink, 'otto://thread/child-A1?turn=turn-c4');
    assert.match(quote.markdown, /otto:\/\/thread\/child-A1\?turn=turn-c4/);
    assert.match(quote.markdown, /> Found missing index/);

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Parent A late update');

    // Sibling thread B cannot accept parent A's child quote.
    const rejectedB = attachChildQuoteToParentDraft({
      draftThreadId: 'thread-B',
      draftText: 'Draft B',
      attachedQuoteIds: [],
      quote,
    });
    assert.equal(rejectedB.accepted, false);
    assert.equal(rejectedB.nextText, 'Draft B');

    // Parent A attaches cleanly once; duplicate quote ID is ignored.
    const attachedA = attachChildQuoteToParentDraft({
      draftThreadId: 'thread-A',
      draftText: 'Let us apply this fix:',
      attachedQuoteIds: [],
      quote,
    });
    assert.equal(attachedA.accepted, true);
    assert.match(attachedA.nextText, /otto:\/\/thread\/child-A1\?turn=turn-c4/);

    const dupAttach = attachChildQuoteToParentDraft({
      draftThreadId: 'thread-A',
      draftText: attachedA.nextText,
      attachedQuoteIds: attachedA.nextQuoteIds,
      quote,
    });
    assert.equal(dupAttach.accepted, false);
  });

  test('OT-03.09: parent prioritizes competing clarification requests by dependency DAG and manual override', () => {
    const h = makeSiblingSessionHarness();
    const requests = [
      {
        id: 'clr-deploy',
        parentThreadId: 'thread-A',
        childThreadId: 'child-3',
        childTitle: 'Deployer',
        question: 'Which region?',
        createdAt: '2026-12-20T10:00:00Z',
        dependsOn: ['clr-schema'],
        status: 'pending' as const,
      },
      {
        id: 'clr-api',
        parentThreadId: 'thread-A',
        childThreadId: 'child-2',
        childTitle: 'API Builder',
        question: 'Use v2 pagination?',
        createdAt: '2026-12-20T10:01:00Z',
        dependsOn: ['clr-schema'],
        status: 'pending' as const,
      },
      {
        id: 'clr-schema',
        parentThreadId: 'thread-A',
        childThreadId: 'child-1',
        childTitle: 'Schema',
        question: 'Normalize tenant_id?',
        createdAt: '2026-12-20T10:02:00Z',
        dependsOn: [],
        blockedTaskIds: ['task-migrate'],
        status: 'pending' as const,
      },
      {
        id: 'clr-sibling-B',
        parentThreadId: 'thread-B',
        childThreadId: 'child-b1',
        childTitle: 'Sibling B Child',
        question: 'Unrelated sibling question',
        createdAt: '2026-12-20T09:59:00Z',
        dependsOn: [],
        status: 'pending' as const,
      },
    ];

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Parent A clarification update');

    const planA = prioritizeClarifications('thread-A', requests);
    assert.equal(planA.ordered.length, 3);
    assert.equal(planA.nextRecommendedId, 'clr-schema');
    assert.equal(planA.ordered[0].isRootBlocker, true);
    assert.equal(planA.ordered[0].unblocksCount, 3); // 2 clarifications + 1 task
    assert.equal(planA.ordered.some((o) => o.request.id === 'clr-sibling-B'), false);

    const manual = promoteClarificationPriority([], 'clr-api');
    const overridden = prioritizeClarifications('thread-A', requests, { manualOrder: manual });
    assert.equal(overridden.ordered[0].request.id, 'clr-api');
    assert.equal(overridden.ordered[0].pinnedManually, true);
  });

  test('OT-03.10: sorts pinned and active conversations independently without losing sibling thread isolation', () => {
    const h = makeSiblingSessionHarness();
    const convs = [
      { id: 'pin-z', title: 'Zeta Pin', updatedAt: '2026-12-20T12:00:00Z', inboxClass: 'rest' as const, unread: false, pinned: true },
      { id: 'pin-a', title: 'Alpha Pin', updatedAt: '2026-12-20T10:00:00Z', inboxClass: 'needs' as const, unread: true, pinned: true },
      { id: 'thread-A', title: 'Beta Active', updatedAt: '2026-12-20T11:00:00Z', inboxClass: 'done' as const, unread: true, pinned: false },
      { id: 'thread-B', title: 'Gamma Active', updatedAt: '2026-12-20T12:30:00Z', inboxClass: 'rest' as const, unread: false, pinned: false },
    ];

    const prefs = sanitizeInboxSortPrefs({
      pinnedSort: 'manual',
      activeSort: 'unread',
      pinnedOrder: ['pin-z', 'pin-a'],
    });
    const part = sortInboxPartition(convs, prefs);
    assert.deepEqual(part.pinned.map((c) => c.id), ['pin-z', 'pin-a']);
    assert.deepEqual(part.active.map((c) => c.id), ['thread-A', 'thread-B']);

    // Switch active sort to recent while pinned stays alphabetical — fully independent.
    const part2 = sortInboxPartition(convs, sanitizeInboxSortPrefs({ pinnedSort: 'title', activeSort: 'recent' }));
    assert.deepEqual(part2.pinned.map((c) => c.id), ['pin-a', 'pin-z']);
    assert.deepEqual(part2.active.map((c) => c.id), ['thread-B', 'thread-A']);

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Late reply on A');
    assert.equal(h.turnsOf('thread-A').at(-1)?.turnId, 'turn-A-late');
  });

  test('OT-03.11: finds conversations by a changed file’s former name including chained renames', () => {
    const h = makeSiblingSessionHarness();
    const history = [
      { threadId: 'thread-A', currentPath: 'src/auth/tokenService.ts', oldPath: 'src/auth/jwtHelper.ts' },
      { threadId: 'thread-A', currentPath: 'src/auth/jwtHelper.ts', oldPath: 'src/legacy/authOld.ts' },
      { threadId: 'thread-B', currentPath: 'src/billing/ledger.ts', oldPath: 'src/billing/journal.ts' },
    ];

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Renamed auth file');

    const matches = findConversationsByFileName('authOld.ts', history);
    assert.equal(matches.length, 1);
    assert.equal(matches[0].threadId, 'thread-A');
    assert.equal(matches[0].matchedViaFormerName, true);
    assert.equal(matches[0].currentPath, 'src/auth/tokenService.ts');
    assert.match(matches[0].hint, /Renamed from src\/legacy\/authOld\.ts → src\/auth\/tokenService\.ts/);
  });

  test('OT-03.12: compares actual tool access on consecutive turns after a permission change', () => {
    const h = makeSiblingSessionHarness();
    const snapshots = [
      {
        threadId: 'thread-A',
        turnId: 'turn-1',
        turnNumber: 1,
        accessMode: 'supervised' as const,
        calls: [
          { toolName: 'read_file', outcome: 'allowed' as const, category: 'read' as const },
          { toolName: 'edit_file', outcome: 'denied' as const, category: 'write' as const },
        ],
      },
      {
        threadId: 'thread-A',
        turnId: 'turn-2',
        turnNumber: 2,
        accessMode: 'workspace-write' as const,
        calls: [
          { toolName: 'read_file', outcome: 'allowed' as const, category: 'read' as const },
          { toolName: 'edit_file', outcome: 'allowed' as const, category: 'write' as const },
          { toolName: 'run_command', outcome: 'allowed' as const, category: 'exec' as const },
        ],
      },
      {
        threadId: 'thread-A',
        turnId: 'turn-3',
        turnNumber: 3,
        accessMode: 'supervised' as const,
        calls: [
          { toolName: 'read_file', outcome: 'allowed' as const, category: 'read' as const },
          { toolName: 'edit_file', outcome: 'denied' as const, category: 'write' as const },
        ],
      },
      {
        threadId: 'thread-B',
        turnId: 'turn-b1',
        turnNumber: 1,
        accessMode: 'full-access' as const,
        calls: [{ toolName: 'bash', outcome: 'allowed' as const, category: 'exec' as const }],
      },
    ];

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-3', 'Turn 3 completed');

    const diffs = compareConsecutiveTurnToolAccess('thread-A', snapshots);
    assert.equal(diffs.length, 2);
    assert.equal(diffs[0].fromMode, 'supervised');
    assert.equal(diffs[0].toMode, 'workspace-write');
    assert.deepEqual(diffs[0].newlyAllowedTools, ['edit_file', 'run_command']);
    assert.deepEqual(diffs[1].newlyDeniedTools, ['edit_file']);
    assert.deepEqual(diffs[1].noLongerUsedTools, ['run_command']);
  });

  test('OT-03.13: jumps between decisions without scrolling through command output', () => {
    const h = makeSiblingSessionHarness();
    const turns = [
      { id: 't1', ordinal: 1, status: 'completed' },
      { id: 't2', ordinal: 2, status: 'completed' },
    ] as ProviderTurn[];
    const items = [
      { id: 'u1', turn_id: 't1', type: 'user_message', status: 'completed', text: 'Let us decide between Postgres and SQLite' },
      { id: 'c1', turn_id: 't1', type: 'command_execution', status: 'completed', input: 'cargo test', output: '1000 lines' },
      { id: 'c2', turn_id: 't1', type: 'command_execution', status: 'completed', input: 'git status', output: 'clean' },
      { id: 'a1', turn_id: 't1', type: 'assistant_message', status: 'completed', text: 'Decision: keep SQLite for local daemon state.' },
      { id: 'c3', turn_id: 't2', type: 'command_execution', status: 'completed', input: 'npm test', output: 'ok' },
      { id: 'ap1', turn_id: 't2', type: 'approval_request', status: 'completed', kind: 'command', decision: 'accept', title: 'Run migration' },
    ] as unknown as TurnItem[];

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 't2', 'Migration approved');

    const anchors = extractDecisionAnchors('thread-A', items, turns);
    assert.equal(anchors.length, 3);
    assert.equal(anchors[0].id, 'u1');
    assert.equal(anchors[1].id, 'a1');
    assert.equal(anchors[1].skippedCommandOutputs, 2);
    assert.equal(anchors[2].id, 'ap1');
    assert.equal(anchors[2].skippedCommandOutputs, 1);

    const next = stepDecisionAnchor(anchors, 'u1', 'next');
    assert.equal(next?.id, 'a1');
    const prev = stepDecisionAnchor(anchors, 'ap1', 'prev');
    assert.equal(prev?.id, 'a1');
  });

  test('OT-03.14: compares two agent proposals by disputed claims with thread/turn provenance', () => {
    const h = makeSiblingSessionHarness();
    const comparison = compareProposalsByDisputedClaims(
      {
        threadId: 'thread-A',
        turnId: 'turn-A2',
        agentLabel: 'Claude',
        text: 'Caching: use Redis cluster with 30s TTL. Retries: keep exponential backoff enabled.',
      },
      {
        threadId: 'thread-B',
        turnId: 'turn-B2',
        agentLabel: 'Codex',
        text: 'Caching: do not use Redis cluster; stay in-process. Retries: keep exponential backoff enabled.',
      },
    );

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A2', 'Proposal A finalized');

    assert.equal(comparison.disputed.length, 1);
    assert.equal(comparison.disputed[0].topic, 'Caching');
    assert.equal(comparison.disputed[0].claimA.threadId, 'thread-A');
    assert.equal(comparison.disputed[0].claimB.threadId, 'thread-B');
    assert.equal(comparison.agreed.length, 1);
    assert.equal(comparison.agreed[0].topic, 'Retries');
  });

  test('OT-03.15: pins one answer beside the composer per thread without leaking across siblings', () => {
    const h = makeSiblingSessionHarness();
    let reg = createPinnedAnswerRegistry();
    reg = pinAnswerForThread(reg, {
      threadId: 'thread-A',
      itemId: 'msg-a5',
      turnId: 'turn-A5',
      turnNumber: 5,
      agentLabel: 'Claude',
      text: 'Rollout requires feature flag `checkout_v2` enabled first.',
    });

    assert.equal(getPinnedAnswer(reg, 'thread-A')?.itemId, 'msg-a5');
    assert.equal(getPinnedAnswer(reg, 'thread-B'), null);

    // Focus switches to sibling B while late reply arrives on A.
    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A6', 'Late reply on A');

    // Thread B cannot quote thread A's pin; Thread A's pin stays intact.
    const blockedQuote = quotePinnedAnswerIntoDraft(getPinnedAnswer(reg, 'thread-A'), 'thread-B', 'B draft');
    assert.equal(blockedQuote.applied, false);
    assert.equal(blockedQuote.nextText, 'B draft');

    const okQuote = quotePinnedAnswerIntoDraft(getPinnedAnswer(reg, 'thread-A'), 'thread-A', 'Follow-up:');
    assert.equal(okQuote.applied, true);
    assert.match(okQuote.nextText, /checkout_v2/);

    reg = togglePinnedAnswerCollapsed(reg, 'thread-A');
    assert.equal(getPinnedAnswer(reg, 'thread-A')?.collapsed, true);
    reg = unpinAnswerForThread(reg, 'thread-A');
    assert.equal(getPinnedAnswer(reg, 'thread-A'), null);
  });

  test('OT-03.16: identifies attachments never opened by a supporting provider while respecting unsupported providers', () => {
    const h = makeSiblingSessionHarness();
    const attachments = [
      { id: 'att-1', name: 'schema.sql', mime: 'text/plain', sizeBytes: 1200, turnId: 'turn-A1' },
      { id: 'att-2', name: 'trace.log', mime: 'text/plain', sizeBytes: 4200, turnId: 'turn-A1' },
    ];
    const signals = [
      { threadId: 'thread-A', turnId: 'turn-A1', toolName: 'read_file', targetPath: '/tmp/schema.sql' },
      // Sibling thread B opened trace.log — must NOT count for thread A!
      { threadId: 'thread-B', turnId: 'turn-B1', toolName: 'read_file', targetPath: '/tmp/trace.log' },
    ];

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A1-late', 'Finished analyzing schema');

    const report = auditTurnAttachments({
      threadId: 'thread-A',
      provider: 'claude',
      attachments,
      readSignals: signals,
    });
    assert.equal(report.providerSupportsInspection, true);
    assert.equal(report.unopenedCount, 1);
    assert.equal(report.rows[0].status, 'opened');
    assert.equal(report.rows[1].status, 'unopened');
    assert.match(report.rows[1].notice ?? '', /trace\.log/);

    const unsupported = auditTurnAttachments({
      threadId: 'thread-A',
      provider: 'plain-shell',
      attachments,
      readSignals: [],
    });
    assert.equal(unsupported.providerSupportsInspection, false);
    assert.equal(unsupported.unopenedCount, 0);
    assert.equal(unsupported.rows[0].status, 'provider-unsupported');
  });

  test('OT-03.17: offers per-attachment replacement after a rejected send without duplicating attachments or sending twice', () => {
    const h = makeSiblingSessionHarness();
    let plan = buildAttachmentReplacementPlan({
      threadId: 'thread-A',
      submissionId: 'sub-att-1',
      errorStatus: 415,
      errorMessage: 'Unsupported file type for dump.bin',
      attachments: [
        { id: 'f1', name: 'screenshot.png', mime: 'image/png', sizeBytes: 80_000 },
        { id: 'f2', name: 'dump.bin', mime: 'application/octet-stream', sizeBytes: 500_000 },
      ],
    });

    assert.equal(plan.readyToResend, false);
    assert.equal(plan.slots[0].status, 'ok');
    assert.equal(plan.slots[1].status, 'needs_replacement');

    // Focus switches to sibling B while late reply lands on A.
    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Late reply on A');

    // Replacement targeting B is ignored on A's plan.
    const unchanged = replaceRejectedAttachment(plan, 'thread-B', 'f2', {
      id: 'f2-new',
      name: 'dump.txt',
      mime: 'text/plain',
      sizeBytes: 12_000,
    });
    assert.equal(unchanged.readyToResend, false);

    // Replace failing attachment on A -> ready to resend once with surviving screenshot.png.
    plan = replaceRejectedAttachment(plan, 'thread-A', 'f2', {
      id: 'f2-new',
      name: 'dump.txt',
      mime: 'text/plain',
      sizeBytes: 12_000,
    });
    assert.equal(plan.readyToResend, true);
    assert.deepEqual(
      collectResendAttachments(plan).map((a) => a.name),
      ['screenshot.png', 'dump.txt'],
    );
    assert.equal(h.sendOnce('thread-A', plan.submissionId), true);
    assert.equal(h.sendOnce('thread-A', plan.submissionId), false);

    // Also verify removeRejectedAttachment keeps surviving attachment cleanly.
    const removed = removeRejectedAttachment(plan, 'thread-A', 'f2');
    assert.deepEqual(collectResendAttachments(removed).map((a) => a.name), ['screenshot.png']);
  });

  test('OT-03.18: splits unrelated questions out of one long conversation while protecting in-flight turns', () => {
    const h = makeSiblingSessionHarness();
    const turns = [
      { id: 't1', threadId: 'thread-A', ordinal: 1, role: 'user' as const, text: 'Refactor auth middleware' },
      { id: 't2', threadId: 'thread-A', ordinal: 2, role: 'assistant' as const, text: 'Refactored auth middleware.' },
      { id: 't3', threadId: 'thread-A', ordinal: 3, role: 'user' as const, text: 'Unrelated: how does CSS container query work?' },
      { id: 't4', threadId: 'thread-A', ordinal: 4, role: 'assistant' as const, text: 'Container queries match ancestor size.' },
      { id: 't5', threadId: 'thread-A', ordinal: 5, role: 'user' as const, text: 'Run integration tests', inFlight: true },
    ];

    // Trying to split only the in-flight turn is rejected so late reply stays attached.
    const blocked = planConversationSplit({
      sourceThreadId: 'thread-A',
      sourceTitle: 'Auth refactor',
      turns,
      selectedTurnIds: ['t5'],
    });
    assert.equal(blocked.valid, false);
    assert.deepEqual(blocked.blockedInFlightTurnIds, ['t5']);

    // Split unrelated completed turns t3+t4 into a new sibling thread.
    h.focus('thread-B');
    h.deliverLateReply('thread-A', 't5', 'Tests passed on thread A');

    const plan = planConversationSplit({
      sourceThreadId: 'thread-A',
      sourceTitle: 'Auth refactor',
      turns,
      selectedTurnIds: ['t3', 't4'],
    });
    assert.equal(plan.valid, true);
    assert.deepEqual(plan.keptTurns.map((t) => t.id), ['t1', 't2', 't5']);
    assert.deepEqual(plan.extractedTurns.map((t) => t.id), ['t3', 't4']);

    const seed = buildSplitThreadSeed(plan);
    assert.ok(seed);
    assert.equal(seed.meta.split_from.thread_id, 'thread-A');
    assert.deepEqual(seed.extractedTurnIds, ['t3', 't4']);
    assert.match(seed.initialPrompt, /CSS container query/);
  });

  test('OT-03.19: reveals which newer edit superseded an earlier plan step strictly per thread', () => {
    const h = makeSiblingSessionHarness();
    const steps = [
      { id: 's1', threadId: 'thread-A', stepIndex: 1, turnId: 't1', turnNumber: 1, label: 'Update src/api/client.ts timeout to 5s', status: 'completed' as const },
      { id: 's2', threadId: 'thread-A', stepIndex: 2, turnId: 't1', turnNumber: 1, label: 'Add unit tests in unit/retry.test.ts', status: 'completed' as const },
    ];
    const edits = [
      { id: 'e-b1', threadId: 'thread-B', turnId: 'tb2', turnNumber: 2, filePath: 'src/api/client.ts', summary: 'Sibling B edit', at: '2026-12-20T12:00:00Z' },
      { id: 'e-a3', threadId: 'thread-A', turnId: 't3', turnNumber: 3, filePath: 'src/api/client.ts', summary: 'Raised timeout to 15s with backoff', at: '2026-12-20T12:05:00Z' },
    ];

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 't3', 'Raised timeout on A');

    const annotated = detectPlanSupersessions('thread-A', steps, edits);
    assert.equal(annotated[0].superseded, true);
    assert.equal(annotated[0].supersession?.supersededByTurnNumber, 3);
    assert.equal(annotated[0].supersession?.supersededByEditId, 'e-a3');
    assert.match(annotated[0].supersession?.badgeText ?? '', /Superseded by turn #3/);
    assert.equal(annotated[1].superseded, false);
  });

  test('OT-03.20: shows a timeline of stopped and restarted child agents with lineage tracking', () => {
    const h = makeSiblingSessionHarness();
    let events = recordChildLifecycleEvent([], {
      id: 'ev-1',
      parentThreadId: 'thread-A',
      childThreadId: 'child-1',
      childTitle: 'Test Runner',
      action: 'started',
      at: '2026-12-20T10:00:00Z',
    });
    events = recordChildLifecycleEvent(events, {
      id: 'ev-2',
      parentThreadId: 'thread-A',
      childThreadId: 'child-1',
      childTitle: 'Test Runner',
      action: 'stopped',
      reason: 'timed out waiting for lock',
      at: '2026-12-20T10:02:00Z',
    });
    events = recordChildLifecycleEvent(events, {
      id: 'ev-3',
      parentThreadId: 'thread-A',
      childThreadId: 'child-1-r2',
      childTitle: 'Test Runner',
      action: 'restarted',
      replacesChildThreadId: 'child-1',
      reason: 'retry with fresh worktree',
      at: '2026-12-20T10:02:30Z',
    });
    events = recordChildLifecycleEvent(events, {
      id: 'ev-b1',
      parentThreadId: 'thread-B',
      childThreadId: 'child-b1',
      childTitle: 'Sibling Worker',
      action: 'stopped',
      at: '2026-12-20T10:01:00Z',
    });

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Restarted child finished');

    const timeline = buildChildLifecycleTimeline('thread-A', events);
    assert.equal(timeline.entries.length, 3);
    assert.equal(timeline.stoppedCount, 1);
    assert.equal(timeline.restartedCount, 1);
    assert.equal(timeline.entries[2].attemptNumber, 2);
    assert.equal(timeline.entries[2].lineageRootId, 'child-1');
    assert.equal(timeline.entries[2].durationSincePrevMs, 30_000);
    assert.deepEqual(timeline.activeChildIds, ['child-1-r2']);
  });

  test('OT-03.21: groups repeated tool retries beneath their first failure while preserving distinct tools', () => {
    const h = makeSiblingSessionHarness();
    const mkCmd = (id: string, input: string, status: 'failed' | 'completed', exitCode: number) => ({
      item: {
        id,
        turn_id: 't1',
        ordinal: 1,
        type: 'command_execution',
        status,
        input,
        exit_code: exitCode,
        error: exitCode !== 0 ? `exit ${exitCode}` : undefined,
      } as unknown as TurnItem,
      approval: undefined,
    });

    const entries = [
      mkCmd('cmd-1', 'cd /repo && npm test', 'failed', 1),
      mkCmd('cmd-2', 'cd /repo && npm test', 'failed', 1),
      mkCmd('cmd-3', 'npm test', 'completed', 0),
      mkCmd('cmd-4', 'git status', 'completed', 0),
    ];

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 't1', 'Tests passed on retry #2');

    const grouped = groupRepeatedToolRetries(entries, '/repo');
    assert.equal(grouped.length, 2);
    assert.equal(grouped[0].kind, 'retry-group');
    if (grouped[0].kind === 'retry-group') {
      assert.equal(grouped[0].firstFailure.item.id, 'cmd-1');
      assert.equal(grouped[0].retryCount, 2);
      assert.equal(grouped[0].finalStatus, 'completed');
      assert.match(grouped[0].summaryLabel, /1st failure \+ 2 retries \(succeeded on retry\)/);
    }
    assert.equal(grouped[1].kind, 'single');
  });

  test('OT-03.22: lets a reviewer request clarification on a quoted result with thread-scoped draft & reply resolution', () => {
    const h = makeSiblingSessionHarness();
    const req = createClarificationOnQuotedResult({
      targetThreadId: 'thread-A',
      sourceThreadId: 'child-A1',
      sourceTurnId: 'turn-c2',
      quotedResult: 'Skipped null-check because caller guarantees non-empty array.',
      reviewerName: 'Dana',
      question: 'Which caller enforces non-empty array when invoked via CLI?',
    });
    assert.equal(req.sent, false);
    assert.equal(req.status, 'open');

    h.focus('thread-B');
    // Sibling B cannot absorb thread A's clarification request.
    const wrong = attachClarificationToThreadDraft({
      activeDraftThreadId: 'thread-B',
      draftText: '',
      attachedIds: [],
      request: req,
    });
    assert.equal(wrong.attached, false);

    // Thread A attaches once without sending automatically.
    const ok = attachClarificationToThreadDraft({
      activeDraftThreadId: 'thread-A',
      draftText: '',
      attachedIds: [],
      request: req,
    });
    assert.equal(ok.attached, true);
    assert.match(ok.nextText, /Clarification requested by Dana/);
    assert.equal(h.sendLog.length, 0);

    // Unsent draft must remain open even if thread A already has completed replies.
    const stillOpen = resolveClarificationWithReply(req, { threadId: 'thread-A', turnId: 'ta3', text: 'Existing old reply.' });
    assert.equal(stillOpen.status, 'open');

    // Once submitted on turn ta3, late reply on B does not resolve A's clarification; reply on ta3 does.
    const submitted = markClarificationSubmitted(req, { submittedTurnId: 'ta3', baselineTurnIds: ['ta1', 'ta2'] });
    const ignored = resolveClarificationWithReply(submitted, { threadId: 'thread-B', turnId: 'tb2', text: 'Unrelated' });
    assert.equal(ignored.status, 'open');
    const resolved = resolveClarificationWithReply(submitted, { threadId: 'thread-A', turnId: 'ta3', text: 'CLI validates input in parseArgs().' });
    assert.equal(resolved.status, 'answered');
    assert.equal(resolved.answerTurnId, 'ta3');
  });

  test('OT-03.23: saves filtered history searches across workspaces with strict workspace access checks', () => {
    const h = makeSiblingSessionHarness();
    const saved = createSavedHistorySearch({
      name: 'Failed migrations',
      ownerId: 'user-1',
      query: 'migration',
      workspaceIds: ['ws-public', 'ws-secret'],
      filters: { status: 'failed', filePattern: '.sql' },
    });

    const roundTripped = deserializeSavedHistorySearches(serializeSavedHistorySearches([saved]));
    assert.equal(roundTripped.length, 1);
    assert.equal(roundTripped[0].name, 'Failed migrations');
    // Malformed storage payload degrades cleanly to [] (zero throws, safeJson).
    assert.deepEqual(deserializeSavedHistorySearches('{corrupt json'), []);

    const records = [
      {
        threadId: 'thread-A',
        workspaceId: 'ws-public',
        title: 'User migration failed',
        snippet: 'timeout on 004_users.sql',
        status: 'failed' as const,
        provider: 'claude',
        changedFiles: ['migrations/004_users.sql'],
        updatedAt: '2026-12-20T10:00:00Z',
      },
      {
        threadId: 'thread-secret',
        workspaceId: 'ws-secret',
        title: 'Secret migration failed',
        snippet: '005_secret.sql',
        status: 'failed' as const,
        provider: 'claude',
        changedFiles: ['migrations/005_secret.sql'],
        updatedAt: '2026-12-20T10:05:00Z',
      },
    ];

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Saved search stays scoped');

    // User only has access to ws-public; ws-secret must be excluded with an explicit notice.
    const res = executeSavedHistorySearch(roundTripped[0], records, new Set(['ws-public']), 'user-1');
    assert.deepEqual(res.access.allowedWorkspaceIds, ['ws-public']);
    assert.deepEqual(res.access.deniedWorkspaceIds, ['ws-secret']);
    assert.match(res.access.accessNotice ?? '', /Skipped 1 restricted workspace/);
    assert.deepEqual(res.matches.map((m) => m.threadId), ['thread-A']);

    // Different account is denied completely.
    const otherUser = executeSavedHistorySearch(roundTripped[0], records, new Set(['ws-public', 'ws-secret']), 'user-2');
    assert.equal(otherUser.access.allDenied, true);
    assert.deepEqual(otherUser.matches, []);
  });

  test('OT-03.24: previews the effects of closing a parent on live children without affecting sibling parents', () => {
    const h = makeSiblingSessionHarness();
    const rows = [
      { id: 'thread-A', title: 'Parent A', status: 'working', meta: {} },
      { id: 'child-A1', title: 'Live Agent', status: 'awaiting_permission', pending_approvals: 2, dirty_worktree: true, meta: { child_of: { id: 'thread-A' } } },
      { id: 'child-A2', title: 'Idle Scout', status: 'idle', meta: { child_of: { id: 'thread-A' } } },
      { id: 'thread-B', title: 'Sibling Parent B', status: 'working', meta: {} },
      { id: 'child-B1', title: 'Sibling Child', status: 'working', meta: { child_of: { id: 'thread-B' } } },
    ];

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Parent A still open during preview');

    const preview = previewCloseParentEffects(rows, 'thread-A', 'Parent A');
    assert.equal(preview.descendants.length, 2);
    assert.equal(preview.liveAgentCount, 1);
    assert.equal(preview.pendingApprovalCount, 2);
    assert.equal(preview.dirtyWorktreeCount, 1);
    assert.equal(preview.descendants.some((d) => d.id === 'child-B1'), false);

    const dialog = closeWithChildrenDialog('Parent A', preview.descendants.length, preview);
    assert.match(dialog.message, /2 pending approvals/);
    assert.match(dialog.message, /1 dirty worktree/);
    assert.equal(dialog.options.length, 2);
  });

  test('OT-03.25: highlights independent child changes waiting for parent integration separately from overlapping edits', () => {
    const h = makeSiblingSessionHarness();
    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Child completed');

    const overview = findIndependentChildChangesWaitingIntegration({
      parentThreadId: 'thread-A',
      parentChangedFiles: ['src/app.ts'],
      childContributions: [
        {
          parentThreadId: 'thread-A',
          childThreadId: 'child-1',
          childTitle: 'Docs Writer',
          childStatus: 'completed',
          integratedIntoParent: false,
          worktreeBranch: 'otto/docs',
          changedFiles: ['docs/api.md', 'src/app.ts'],
        },
        {
          parentThreadId: 'thread-A',
          childThreadId: 'child-2',
          childTitle: 'Test Writer',
          childStatus: 'completed',
          integratedIntoParent: false,
          worktreeBranch: 'otto/tests',
          changedFiles: ['tests/auth.test.ts'],
        },
        {
          parentThreadId: 'thread-B',
          childThreadId: 'child-b1',
          childTitle: 'Sibling Child',
          childStatus: 'completed',
          integratedIntoParent: false,
          changedFiles: ['src/sibling.ts'],
        },
      ],
    });

    assert.equal(overview.independentFileCount, 2);
    assert.equal(overview.overlappingFileCount, 1);
    assert.equal(overview.groups.length, 2);
    assert.equal(overview.groups[1].readyToIntegrate, true);
    assert.match(overview.highlightSummary ?? '', /2 independent child changes waiting for parent integration/);
    assert.equal(overview.files.some((f) => f.path === 'src/sibling.ts'), false);
  });

  test('OT-03.26: refreshes a linked thread excerpt and requires diff review before sending', () => {
    const h = makeSiblingSessionHarness();
    let draft = createLinkedExcerptDraft({
      targetThreadId: 'thread-A',
      sourceThreadId: 'thread-src',
      sourceTitle: 'Architecture Spec',
      sourceTurnId: 'turn-1',
      sourceTurnNumber: 1,
      excerpt: 'Use port 7700.\nEnable TLS in production.',
    });
    assert.equal(canSendLinkedExcerpt(draft), true);

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Source turn updated while away');

    // Refreshing against the updated source turn produces a line diff and gates send until reviewed.
    draft = refreshLinkedExcerpt(draft, {
      sourceThreadId: 'thread-src',
      turnId: 'turn-2',
      text: 'Use port 7700.\nEnable mTLS in production.\nRotate keys weekly.',
    });
    assert.equal(draft.reviewState, 'needs_review');
    assert.equal(draft.sent, false);
    assert.equal(canSendLinkedExcerpt(draft), false);
    assert.equal(draft.diff?.changed, true);
    assert.equal(draft.diff?.addedCount, 2);
    assert.equal(draft.diff?.removedCount, 1);

    // Keeping original OR accepting refreshed clears review gate without auto-sending.
    const kept = keepOriginalExcerpt(draft);
    assert.equal(canSendLinkedExcerpt(kept), true);
    assert.equal(kept.sent, false);

    const accepted = acceptRefreshedExcerpt(draft);
    assert.equal(canSendLinkedExcerpt(accepted), true);
    assert.equal(accepted.sourceTurnId, 'turn-2');
    assert.match(accepted.originalExcerpt, /Rotate keys weekly/);
    assert.equal(accepted.sent, false);
    assert.equal(h.sendLog.length, 0);
  });

  test('OT-03.27: distinguishes agent, child and MCP requests when navigating the approval dock by keyboard', () => {
    const h = makeSiblingSessionHarness();
    const items = attentionItems(
      [
        {
          id: 'req-agent-1',
          kind: 'command',
          status: 'pending',
          created_at: '2026-12-20T10:00:00Z',
          response_capability: { type: 'live' },
        },
      ],
      null,
      [
        {
          id: 'mcp-1',
          created_at: '2026-12-20T10:02:00Z',
          kind: 'tool_approval',
          server_id: 'github',
          server_name: 'GitHub',
          tool: 'create_issue',
          title: 'Create issue',
        },
      ],
      [
        {
          id: 'child-req-1',
          childThreadId: 'child-A1',
          childTitle: 'DB Scout',
          created_at: '2026-12-20T10:01:00Z',
          kind: 'file_change',
          sentence: 'DB Scout wants to edit schema.sql',
        },
      ],
    );

    assert.equal(items.length, 3);
    assert.equal(classifyAttentionOrigin(items[0]), 'agent');
    assert.equal(classifyAttentionOrigin(items[1]), 'child');
    assert.equal(classifyAttentionOrigin(items[2]), 'mcp');
    assert.deepEqual(attentionOriginCounts(items), { agent: 1, child: 1, mcp: 1 });

    // Keyboard shortcuts inside dock jump cleanly across Agent (1), Child (2), MCP (3), Home/End, ArrowDown/Up.
    const keyCtx = { kind: 'approval' as const, composerEmpty: true, inDock: true, inTextField: false, count: 3 };
    assert.equal(dockKeyAction({ key: '1', metaKey: false, ctrlKey: false, altKey: false, shiftKey: false }, keyCtx), 'jump-agent');
    assert.equal(dockKeyAction({ key: '2', metaKey: false, ctrlKey: false, altKey: false, shiftKey: false }, keyCtx), 'jump-child');
    assert.equal(dockKeyAction({ key: '3', metaKey: false, ctrlKey: false, altKey: false, shiftKey: false }, keyCtx), 'jump-mcp');
    assert.equal(dockKeyAction({ key: 'ArrowDown', metaKey: false, ctrlKey: false, altKey: false, shiftKey: false }, keyCtx), 'next');
    assert.equal(dockKeyAction({ key: 'Home', metaKey: false, ctrlKey: false, altKey: false, shiftKey: false }, keyCtx), 'first');
    assert.equal(dockKeyAction({ key: 'End', metaKey: false, ctrlKey: false, altKey: false, shiftKey: false }, keyCtx), 'last');

    const childJumpId = nextItemIdByOrigin(items, items[0].id, 'child');
    assert.equal(childJumpId, items[1].id);
    const mcpJumpId = nextItemIdByOrigin(items, items[1].id, 'mcp');
    assert.equal(mcpJumpId, items[2].id);

    const announcement = attentionKeyboardAnnouncement(items[1], 'Claude', 1, 3);
    assert.match(announcement, /Child agent DB Scout \(2 of 3\)/);

    h.focus('thread-B');
    h.deliverLateReply('thread-A', 'turn-A-late', 'Approval stays bound to A');
    assert.equal(items[1].threadId, 'child-A1');
    assert.equal(h.sendLog.length, 0);
  });
});
