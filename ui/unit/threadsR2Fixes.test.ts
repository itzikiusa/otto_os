import type { Session } from '../src/lib/api/types.ts';
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';

import { loadSource } from './sourceHarness.ts';
import { isInternalThreadHref, urlOk } from '../src/lib/sanitize.ts';
import {
  canReuseFailedSubmissionId,
  submissionPayloadFingerprint,
} from '../src/modules/threads/runtime/failedSendFingerprint.ts';
import {
  createEmptyLedger,
  directiveTag,
  hasPositiveAcknowledgement,
  issueDescendantDirective,
  reconcileDirectiveWithSnapshots,
  reconcileSelectedTargetIds,
} from '../src/modules/threads/descendantDirectives.ts';
import {
  planQueueRows,
  resumeAllServerQueuedPrompts,
  resumeServerQueuedPrompt,
} from '../src/modules/threads/runtime/queueRows.ts';
import { splitBanners } from '../src/modules/threads/runtime/banners.ts';
import {
  evaluateDelegatedFileScope,
  resolveDelegatedFileScope,
} from '../src/modules/threads/runtime/delegationScope.ts';
import {
  prepareSideChatContext,
  prepareSideChatPrompt,
} from '../src/modules/threads/sideChatBudget.ts';
import {
  activateThreadSourceLink,
  buildThreadSourceLink,
  parseThreadSourceLink,
} from '../src/modules/threads/childQuoteRelay.ts';
import {
  composeRelayMessage,
  extractAuthorNoteFromRelay,
  mergeAuthorEditsWithRefreshedRelay,
  runGuardedMessageRelay,
} from '../src/modules/threads/relayContext.ts';
import {
  attentionItems,
  dockKeyAction,
  nextItemIdByOrigin,
} from '../src/modules/threads/runtime/attentionDock.ts';
import {
  collectChildAttention,
  parseChildAttentionId,
} from '../src/modules/threads/runtime/childAttention.ts';
import { promoteClarificationPriority } from '../src/modules/threads/runtime/clarificationPriority.ts';
import {
  buildSidebarRenameIndex,
  matchingRenamedThreadIds,
  orderFamilyRowsByPartition,
} from '../src/modules/threads/threadSidebarSortAndRename.ts';
import {
  buildRuntimeSplitPlan,
  deriveAttachmentAuditByItemId,
  deriveToolAccessDiffByTurnId,
} from '../src/modules/threads/runtime/timelineInsights.ts';
import {
  applyAttachmentRemovalToPlan,
  applyAttachmentReplacementToPlan,
  buildRefusalPlanForSend,
  planToComposerFiles,
} from '../src/modules/threads/runtime/attachmentRefusal.ts';
import { derivePlanSupersessionMap } from '../src/modules/threads/runtime/planSupersession.ts';
import {
  buildChildLifecycleTimeline,
  recordChildLifecycleEvent,
} from '../src/modules/threads/runtime/childLifecycle.ts';
import { groupRepeatedToolRetries } from '../src/modules/threads/runtime/toolRetryGroups.ts';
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
  filterHistoryPage,
  serializeSavedHistorySearches,
} from '../src/modules/threads/historySavedSearches.ts';
import { closeWithChildrenDialog, openDescendants, previewCloseParentEffects } from '../src/modules/threads/threadClosePlan.ts';
import { findIndependentChildChangesWaitingIntegration } from '../src/modules/threads/childIntegrationHighlight.ts';
import { extractDecisionAnchors, stepDecisionAnchor } from '../src/modules/threads/runtime/minimap.ts';
import { compareProposalsByDisputedClaims } from '../src/modules/threads/runtime/proposalCompare.ts';
import {
  createPinnedAnswerRegistry,
  getPinnedAnswer,
  pinAnswerForThread,
} from '../src/modules/threads/runtime/pinnedAnswerModel.ts';

describe('OT-03.01: payload-bound submission IDs & attachment changes', () => {
  it('reuses submissionId only when complete payload (including attachments) matches after not_found', () => {
    const baseSent = {
      text: 'Inspect trace',
      images: [{ name: 'a.png', mime: 'image/png', data_base64: 'AAAA' }],
      context: [],
      model: 'sonnet',
      effort: null,
      access_mode: 'approval-required' as const,
      plan: false,
      fresh_context: false,
      provider: null,
      account_id: null,
    };
    const fp = submissionPayloadFingerprint(baseSent, 'Inspect trace');
    const failed = {
      outcome: 'unknown' as const,
      reconciled: 'not_found' as const,
      payloadFingerprint: fp,
      finalPrompt: 'Inspect trace',
      sent: baseSent,
    };

    assert.equal(canReuseFailedSubmissionId(failed, baseSent, 'Inspect trace'), true);

    // Adding attachment B changes the fingerprint so a fresh submissionId is allocated
    // and attachment B is never masked or dropped by the original cached receipt.
    const withAttachmentB = {
      ...baseSent,
      images: [...baseSent.images, { name: 'b.png', mime: 'image/png', data_base64: 'BBBB' }],
    };
    assert.equal(canReuseFailedSubmissionId(failed, withAttachmentB, 'Inspect trace'), false);

    // While still pending (not_found not confirmed), reuse is always false.
    assert.equal(
      canReuseFailedSubmissionId({ ...failed, reconciled: 'pending' }, baseSent, 'Inspect trace'),
      false,
    );
  });
});

describe('OT-03.02: directive selection settlement & reply-bound adoption', () => {
  it('reconcileSelectedTargetIds settles with null when membership is unchanged (no effect loop)', () => {
    const live = ['a1', 'a2', 'a3', 'a4'];
    // Initial untouched selects all.
    const init = reconcileSelectedTargetIds(live, [], false);
    assert.deepEqual(init, live);
    assert.equal(reconcileSelectedTargetIds(live, init!, false), null);

    // Deselect a2 (selectionTouched = true): next pass returns null so $effect terminates immediately.
    const afterDeselect = ['a1', 'a3', 'a4'];
    assert.equal(reconcileSelectedTargetIds(live, afterDeselect, true), null);

    // Removing a3 from live updates once, then settles.
    const afterLiveDrop = reconcileSelectedTargetIds(['a1', 'a2', 'a4'], afterDeselect, true);
    assert.deepEqual(afterLiveDrop, ['a1', 'a4']);
    assert.equal(reconcileSelectedTargetIds(['a1', 'a2', 'a4'], afterLiveDrop!, true), null);
  });

  it('rejects ambiguous "Confirmed document rev 2." and preserves refusal across intervening user turns', () => {
    assert.equal(hasPositiveAcknowledgement('Confirmed document rev 2.', 2, 'dir-r2'), false);
    assert.equal(hasPositiveAcknowledgement('Adopted rev 2 and updated pagination.', 2, 'dir-r2'), true);
    assert.equal(hasPositiveAcknowledgement('Applied directive rev 2.', 2, 'dir-r2'), true);

    let ledger = createEmptyLedger();
    const issued = issueDescendantDirective(ledger, {
      parentThreadId: 'parent',
      instruction: 'Switch to cursor pagination.',
      descendants: [
        { id: 'w1', title: 'Worker 1', status: 'working', latestTurnId: 't0', latestOutputText: 'Adopted rev 2 earlier baseline' },
      ],
      selectedIds: ['w1'],
      directiveId: 'dir-r2',
      issuedAt: '2026-12-20T15:00:00.000Z',
    });
    ledger = issued.ledger;
    // Set revision to 2 explicitly by issuing a second revision.
    const r2 = issueDescendantDirective(ledger, {
      parentThreadId: 'parent',
      instruction: 'Switch to cursor pagination.',
      descendants: [
        { id: 'w1', title: 'Worker 1', status: 'working', latestTurnId: 't0', latestOutputText: 'Adopted rev 2 earlier baseline' },
      ],
      selectedIds: ['w1'],
      directiveId: 'dir-r2',
      issuedAt: '2026-12-20T15:05:00.000Z',
    });
    ledger = r2.ledger;
    const tag2 = directiveTag(r2.directive);

    // 1. Pre-directive baseline mention with same baselineTurnId & no injected turn MUST NOT be credited!
    ledger = reconcileDirectiveWithSnapshots(ledger, 'parent', 'dir-r2', [
      { id: 'w1', title: 'Worker 1', status: 'working', latestTurnId: 't0', latestOutputText: 'Adopted rev 2 earlier baseline' },
    ]);
    assert.equal(ledger.byParent.parent[1].entries.w1.state, 'pending');

    // 2. Worker refuses rev 2, then answers an unrelated user question with "Confirmed document rev 2."
    ledger = reconcileDirectiveWithSnapshots(ledger, 'parent', 'dir-r2', [
      {
        id: 'w1',
        title: 'Worker 1',
        status: 'idle',
        turns: [
          { turnId: 'u-dir', role: 'user', text: `${tag2} Switch to cursor pagination.` },
          { turnId: 'a-refuse', role: 'assistant', text: 'I cannot adopt rev 2 because the schema is frozen.' },
          { turnId: 'u-other', role: 'user', text: 'Did you check the design doc?' },
          { turnId: 'a-other', role: 'assistant', text: 'Confirmed document rev 2.' },
        ],
      },
    ]);
    const entry = ledger.byParent.parent[1].entries.w1;
    assert.equal(entry.state, 'incompatible');
    assert.equal(entry.heldForReview, true);
  });
});

describe('OT-03.04: independent queue deps & server-first resume', () => {
  it('preserves independent prompt when serverDependenciesLoaded is true and server omits empty dep arrays', () => {
    const queued = [
      { id: 'create', text: 'Create table', error: 'syntax error' },
      { id: 'verify', text: 'Verify table' },
      { id: 'question', text: 'Unrelated question?' },
    ];
    // Daemon reported dependencies for verify only (omitting empty list for question).
    const plan = planQueueRows(queued, {
      running: true,
      canSteer: true,
      dependenciesById: { verify: ['create'] },
      serverDependenciesLoaded: true,
    });
    assert.deepEqual(plan.pausedIds, ['verify']);
    assert.equal(plan.rows[1].paused, true);
    assert.equal(plan.rows[2].paused, false);
    assert.equal(plan.rows[2].independent, true);
  });

  it('server-first resume updates server dependencies before deliver and keeps rejected rows held locally', async () => {
    const ops: string[] = [];
    const committed: string[] = [];

    // Successful resume: clearDeps -> deliver -> commitLocal
    await resumeServerQueuedPrompt({
      sessionId: 's1',
      queuedId: 'q2',
      clearServerDependencies: async () => { ops.push('clear:q2'); },
      deliverQueued: async () => { ops.push('deliver:q2'); },
      commitLocalResume: (_sid, qid) => { committed.push(qid); ops.push('local:q2'); },
    });
    assert.deepEqual(ops, ['clear:q2', 'deliver:q2', 'local:q2']);
    assert.deepEqual(committed, ['q2']);

    // Rejected bulk resume: q3 fails on deliver -> local state NOT mutated for q3!
    const bulkCommitted: string[] = [];
    const bulkRes = await resumeAllServerQueuedPrompts({
      sessionId: 's1',
      queuedIds: ['q2', 'q3'],
      clearServerDependencies: async (_sid, qid) => { ops.push(`bulk-clear:${qid}`); },
      deliverQueued: async (_sid, qid) => {
        if (qid === 'q3') throw new Error('409 dependency still blocked');
      },
      commitLocalResume: (_sid, qid) => { bulkCommitted.push(qid); },
    });
    assert.deepEqual(bulkRes.resumedIds, ['q2']);
    assert.equal(bulkRes.failedId, 'q3');
    assert.deepEqual(bulkCommitted, ['q2']);
  });
});

describe('OT-03.05: steering conflict banner stays visible above plan and keyboard fold', () => {
  it('emits urgent steering-conflict block before plan/queue so splitBanners never folds it', () => {
    const { buildRuntimeBanners } = loadSource(
      new URL('../src/modules/threads/runtime/runtimeComposer.ts', import.meta.url),
      {
        '../../../lib/toastError': { toastError: () => {} },
        '../../../lib/telemetry': { startMeasurement: () => null },
        './hostCommands': { runHostSlash: () => false },
        './timeline': { errorText: (s: string) => s },
        '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: {} },
        '../../../lib/providerRegistry': { sessionProviderSlug: () => 'claude' },
      },
    ) as { buildRuntimeBanners: (opts: Record<string, unknown>) => ReturnType<typeof splitBanners>['shown'] };
    const blocks = buildRuntimeBanners({
      sessionError: null,
      uiAsk: false,
      hasQuestions: false,
      hasPlan: true,
      queueShown: true,
      needsRevive: false,
      freshContext: false,
      hasSteeringConflict: true,
    });
    // Default split (1 quiet slot -> plan occupies quiet slot, queue folds)
    const desktop = splitBanners(blocks);
    assert.ok(desktop.shown.some((b) => b.key === 'steering-conflict'));
    assert.ok(desktop.folded.some((b) => b.key === 'queue'));

    // Keyboard open (0 quiet slots -> both plan and queue fold, steering-conflict stays visible!)
    const withKeyboard = splitBanners(blocks, 0);
    assert.ok(withKeyboard.shown.some((b) => b.key === 'steering-conflict'));
    assert.ok(withKeyboard.folded.some((b) => b.key === 'plan'));
    assert.ok(withKeyboard.folded.some((b) => b.key === 'queue'));
  });
});

describe('OT-03.07: side-chat No turns (0) excludes all turns and shares snapshot', () => {
  it('handles maxTurns: 0 as [] (never slice(-0)) and preserves real changedFiles/branch', () => {
    const rawCtx = {
      title: 'Auth refactor',
      harness: 'Claude',
      cwd: '/repo',
      branch: 'feat/auth',
      changedFiles: ['src/auth.ts', 'src/token.ts'],
      turns: [
        { id: 't1', role: 'user' as const, ts: '2026-12-20T00:00:00Z', blocks: [{ kind: 'text' as const, md: 'PRIOR_TURN_SECRET_ONE' }], duration_ms: null, model: null, system: [], reasoning_steps: 0 },
        { id: 't2', role: 'assistant' as const, ts: '2026-12-20T00:01:00Z', blocks: [{ kind: 'text' as const, md: 'PRIOR_TURN_SECRET_TWO' }], duration_ms: null, model: null, system: [], reasoning_steps: 0 },
      ],
    };

    const zeroCtx = prepareSideChatContext(rawCtx, { includeChangedFiles: true, maxTurns: 0 });
    assert.equal(zeroCtx.turns.length, 0);
    assert.deepEqual(zeroCtx.changedFiles, ['src/auth.ts', 'src/token.ts']);
    assert.equal(zeroCtx.branch, 'feat/auth');

    const { prompt } = prepareSideChatPrompt('Check auth files only', rawCtx, { includeChangedFiles: true, maxTurns: 0 });
    assert.equal(prompt.includes('PRIOR_TURN_SECRET_ONE'), false);
    assert.equal(prompt.includes('PRIOR_TURN_SECRET_TWO'), false);
    assert.equal(prompt.includes('src/auth.ts'), true);
    assert.equal(prompt.includes('feat/auth'), true);
  });
});

describe('OT-03.08 & OT-03.29 & OT-03.26: internal otto://thread links, unavailable source guard, multiline relay diff', () => {
  it('sanitize.ts allows strictly validated otto://thread links on <a> and rejects unsafe variants', () => {
    const link = buildThreadSourceLink('child-1', 'turn-42');
    assert.equal(isInternalThreadHref(link), true);
    assert.equal(urlOk(link, 'a'), true);
    assert.equal(urlOk(link, 'img'), false);
    assert.equal(urlOk('otto://thread/child-1', 'a'), true);
    assert.equal(urlOk('otto://evil/host', 'a'), false);
    assert.equal(urlOk('otto://thread/child-1?turn=t1&extra=bad', 'a'), false);
    assert.equal(urlOk('javascript:alert(1)', 'a'), false);

    const parsed = parseThreadSourceLink(link);
    assert.deepEqual(parsed, { threadId: 'child-1', turnId: 'turn-42' });

    const nav: string[] = [];
    const ok = activateThreadSourceLink(link, {
      selectThread: (tid) => nav.push(`select:${tid}`),
      focusTurn: (tid, turnId) => nav.push(`focus:${tid}:${turnId}`),
    });
    assert.equal(ok, true);
    assert.deepEqual(nav, ['select:child-1', 'focus:child-1:turn-42']);
  });

  it('runGuardedMessageRelay treats readCurrent() === null as unverified and cancels with zero dispatch', async () => {
    let dispatched = 0;
    const choices: string[] = [];
    const sent = await runGuardedMessageRelay(
      'Decision from A:\n> Line 1\n> Line 2\n',
      {
        sourceThreadId: 'thread-a',
        sourceTurnId: 't1',
        sourceTurnNumber: 1,
        contentVersion: 'v1',
        readCurrent: () => null,
      },
      {
        fromTitle: 'Thread A',
        toLabel: 'Thread B',
        all: false,
        broadcastCount: 0,
        promptText: async (_msg, opts) => opts.initial,
        choose: async (_msg, opts) => {
          choices.push(opts.title);
          return { value: null, remember: false }; // user cancels!
        },
        dispatch: async () => { dispatched++; return true; },
      },
    );
    assert.equal(sent, false);
    assert.equal(dispatched, 0);
    assert.equal(choices[0], 'Source turn unavailable before send');
  });

  it('OT-03.26 preserves multiline excerpt + separate author note, shows diff on refresh, and sends once without stale quote', async () => {
    let sourceChanged = false;
    let callCount = 0;
    let observedDiffChanged = false;
    const dispatched: string[] = [];

    const oldExcerpt = 'Decision from A:\n> Old line 1\n> Old line 2';
    const newExcerpt = 'Decision from A:\n> New line 1\n> New line 2';

    const ok = await runGuardedMessageRelay(
      oldExcerpt,
      {
        sourceThreadId: 'a',
        sourceTurnId: 't1',
        sourceTurnNumber: 1,
        contentVersion: 'v1',
        readCurrent: () =>
          sourceChanged
            ? { turnId: 't2', turnNumber: 2, contentVersion: 'v2', rebuiltInitial: newExcerpt }
            : { turnId: 't1', turnNumber: 1, contentVersion: 'v1', rebuiltInitial: oldExcerpt },
      },
      {
        fromTitle: 'A',
        toLabel: 'B',
        all: false,
        broadcastCount: 0,
        reviewRelay: async (input) => {
          callCount++;
          if (callCount === 1) {
            sourceChanged = true; // source updates while user types note
            return {
              authorNote: 'Please verify retry backoff.',
              composedText: composeRelayMessage(input.excerpt, 'Please verify retry backoff.'),
            };
          }
          observedDiffChanged = Boolean(input.diff?.changed);
          return {
            authorNote: input.authorNote,
            composedText: composeRelayMessage(input.excerpt, input.authorNote),
          };
        },
        promptText: async () => null,
        choose: async () => ({ value: 'refresh', remember: false }),
        dispatch: async (text) => { dispatched.push(text); return true; },
      },
    );

    assert.equal(ok, true);
    assert.equal(observedDiffChanged, true);
    assert.equal(dispatched.length, 1);
    assert.equal(dispatched[0].includes('New line 1'), true);
    assert.equal(dispatched[0].includes('Please verify retry backoff.'), true);
    assert.equal(dispatched[0].includes('Old line 1'), false, 'stale quote must not be duplicated');

    // Even if a single-line input flattened newlines, extractAuthorNoteFromRelay recovers only the note!
    const flattened = `${oldExcerpt.replace(/\n/g, ' ')} My note here`;
    assert.equal(extractAuthorNoteFromRelay(oldExcerpt, flattened), 'My note here');
    const merged = mergeAuthorEditsWithRefreshedRelay(oldExcerpt, flattened, newExcerpt);
    assert.equal(merged.includes('Old line 1'), false);
    assert.equal(merged.includes('New line 2'), true);
    assert.equal(merged.includes('My note here'), true);
  });
});

describe('OT-03.09 & OT-03.27: unified attention dock with child items & clarification priority', () => {
  it('merges pending child approvals and prioritized questions into attentionItems and supports 1/2/3 keyboard jumps', () => {
    const collected = collectChildAttention({
      parentSessionId: 'parent-1',
      children: [
        { id: 'c-api', title: 'API Worker', status: 'awaiting_permission', meta: { depends_on: ['c-schema'] } },
        { id: 'c-schema', title: 'Schema Worker', status: 'awaiting_permission', meta: {} },
      ],
      projections: {
        'c-api': {
          session: null, lastSequence: 1, turns: [], items: [], plans: [], queued: [], commands: [], output: {},
          requests: [
            { id: 'q-api', kind: 'question', status: 'pending', created_at: '2026-12-20T00:00:01Z', response_capability: { type: 'live' }, question_title: 'Which API field?' } as never,
          ],
        } as never,
        'c-schema': {
          session: null, lastSequence: 1, turns: [], items: [], plans: [], queued: [], commands: [], output: {},
          requests: [
            { id: 'q-schema', kind: 'question', status: 'pending', created_at: '2026-12-20T00:00:02Z', response_capability: { type: 'live' }, question_title: 'Which DB column type?' } as never,
          ],
        } as never,
      },
      mcpRowsFor: () => [],
      escalated: true,
    });

    // Schema unblocks API -> Schema ranks #1 even though API asked earlier!
    assert.equal(collected.clarificationPlan.ordered[0].request.id, 'q-schema');
    assert.equal(collected.clarificationPlan.ordered[0].isRootBlocker, true);

    // Parent can manually promote API question to #1.
    const manual = promoteClarificationPriority([], 'q-api');
    const reprioritized = collectChildAttention({
      parentSessionId: 'parent-1',
      children: [
        { id: 'c-api', title: 'API Worker', status: 'awaiting_permission', meta: { depends_on: ['c-schema'] } },
        { id: 'c-schema', title: 'Schema Worker', status: 'awaiting_permission', meta: {} },
      ],
      projections: {
        'c-api': {
          session: null, lastSequence: 1, turns: [], items: [], plans: [], queued: [], commands: [], output: {},
          requests: [{ id: 'q-api', kind: 'question', status: 'pending', created_at: '2026-12-20T00:00:01Z', response_capability: { type: 'live' }, question_title: 'Which API field?' } as never],
        } as never,
        'c-schema': {
          session: null, lastSequence: 1, turns: [], items: [], plans: [], queued: [], commands: [], output: {},
          requests: [{ id: 'q-schema', kind: 'question', status: 'pending', created_at: '2026-12-20T00:00:02Z', response_capability: { type: 'live' }, question_title: 'Which DB column type?' } as never],
        } as never,
      },
      mcpRowsFor: () => [],
      escalated: true,
      manualClarificationOrder: manual,
    });
    assert.equal(reprioritized.clarificationPlan.ordered[0].request.id, 'q-api');

    // Unified attention dock includes parent agent, child, and MCP items with 1/2/3 keyboard jumps.
    const dockItems = attentionItems(
      [{ id: 'req-parent', kind: 'command', status: 'pending', created_at: '2026-12-20T00:00:00Z', response_capability: { type: 'live' } }],
      null,
      [{ id: 'mcp-1', created_at: '2026-12-20T00:00:03Z', kind: 'tool', server_id: 'gh', server_name: 'GitHub', tool: 'create_issue', title: 'Create issue' }],
      collected.inputs,
    );
    assert.equal(dockKeyAction({ key: '2', metaKey: false, ctrlKey: false, altKey: false, shiftKey: false }, { kind: 'approval', composerEmpty: true, inDock: true, inTextField: false, count: dockItems.length }), 'jump-child');
    const childTargetId = nextItemIdByOrigin(dockItems, 'req-parent', 'child');
    assert.ok(childTargetId?.startsWith('child:'));
    assert.equal(childTargetId, 'child:c-schema:q-schema');
    assert.equal(attentionItems([], null, [], reprioritized.inputs)[0].id, 'child:c-api:q-api');
    const parsed = parseChildAttentionId(childTargetId!);
    assert.ok(parsed?.childId === 'c-schema' || parsed?.childId === 'c-api');
    assert.equal(nextItemIdByOrigin(dockItems, childTargetId, 'mcp'), 'mcp:mcp-1');
    assert.equal(nextItemIdByOrigin(dockItems, 'mcp:mcp-1', 'agent'), 'req-parent');
  });
});

describe('OT-03.10 & OT-03.11: independent pinned/active sort & former-name search index', () => {
  it('sorts pinned and active lists independently while preserving child nesting, and matches renamed files', () => {
    const mkSession = (id: string, title: string, updated: string): Session => ({
      id, title, provider: 'claude', cwd: '/repo', created_at: updated, last_active_at: updated,
      workspace_id: 'dev', kind: 'agent', status: 'idle', created_by: 'owner', archived: false,
      provider_session_id: null, connection_id: null, meta: {},
    });
    const pinnedRows = [
      { session: mkSession('p-z', 'Zebra', '2026-12-20T12:00:00Z'), child: false, kids: [], detached: false },
      { session: mkSession('p-a', 'Alpha', '2026-12-20T10:00:00Z'), child: false, kids: ['p-a-kid'], detached: false },
      { session: mkSession('p-a-kid', 'Alpha Child', '2026-12-20T11:00:00Z'), child: true, kids: [], detached: false },
    ];
    const activeRows = [
      { session: mkSession('m-old', 'Alpha Active', '2026-12-20T09:00:00Z'), child: false, kids: [], detached: false },
      { session: mkSession('m-new', 'Zebra Active', '2026-12-20T13:00:00Z'), child: false, kids: [], detached: false },
    ];
    const prefs = { pinnedSort: 'title' as const, activeSort: 'recent' as const, pinnedOrder: [] };
    const sortedPinned = orderFamilyRowsByPartition(pinnedRows, true, prefs, () => 'rest', () => false, (s) => s.last_active_at);
    const sortedActive = orderFamilyRowsByPartition(activeRows, false, prefs, () => 'rest', () => false, (s) => s.last_active_at);
    assert.deepEqual(sortedPinned.map((r) => r.session.id), ['p-a', 'p-a-kid', 'p-z']);
    assert.deepEqual(sortedActive.map((r) => r.session.id), ['m-new', 'm-old']);

    // OT-03.11: rename index attributes a repo git rename ONLY to the thread with
    // concrete change/rename evidence, never to an unrelated sibling sharing the checkout.
    const idx = buildSidebarRenameIndex(
      [
        mkSession('t-rename', 'Unrelated Title', '2026-12-20T12:00:00Z'),
        mkSession('t-sibling', 'Sibling Same Checkout', '2026-12-20T12:01:00Z'),
      ],
      () => ({ id: 'repo-1' }),
      { 'repo-1': {
        branch: 'main', upstream: null, ahead: 0, behind: 0,
        changes: [{ kind: 'renamed', staged: true, unstaged: false, path: 'src/tokenService.ts', orig_path: 'src/authOld.ts' }],
      } },
      {
        't-rename': {
          items: [{ id: 'fc-1', type: 'file_change', file_name: 'src/tokenService.ts', status: 'completed' }],
        } as never,
      },
    );
    const matches = matchingRenamedThreadIds(idx, 'authOld');
    assert.equal(matches?.has('t-rename'), true);
    assert.equal(matches?.has('t-sibling'), false);
  });
});

describe('OT-03.06, OT-03.12–OT-03.25: live wired timeline, plan, close, integration, and saved searches', () => {
  it('OT-03.12 derives tool access diff from consecutive turns in selected thread', () => {
    const turns = [
      { id: 't1', ordinal: 1, input: { access_mode: 'approval-required' } },
      { id: 't2', ordinal: 2, input: { access_mode: 'auto-accept-edits' } },
    ] as never;
    const items = [
      { id: 'i1', type: 'file_change', turn_id: 't1', status: 'failed', error: 'Permission denied', file_name: 'a.ts' },
      { id: 'i2', type: 'file_change', turn_id: 't2', status: 'completed', file_name: 'a.ts' },
    ] as never;
    const map = deriveToolAccessDiffByTurnId('th-1', 'approval-required', items, turns);
    const diff = map.get('t2');
    assert.ok(diff);
    assert.equal(diff!.permissionChanged, true);
    assert.deepEqual(diff!.newlyAllowedTools, ['edit_file']);
  });

  it('OT-03.16 & OT-03.17 audits turn attachments and handles targeted 413 replacement', () => {
    const items = [
      {
        id: 'u1', type: 'user_message', turn_id: 't1', text: 'Check logs',
        attachments: [
          { id: 'att-1', name: 'config.json', mime: 'application/json', kind: 'file' },
          { id: 'att-2', name: 'trace.log', mime: 'text/plain', kind: 'file' },
        ],
      },
      { id: 'tc1', type: 'dynamic_tool', turn_id: 't1', tool_name: 'read_file', input: { path: 'config.json' } },
    ] as never;
    const audits = deriveAttachmentAuditByItemId('th-1', 'claude', items);
    const report = audits.get('u1');
    assert.equal(report?.unopenedCount, 1);
    assert.equal(report?.rows.find((r) => r.name === 'trace.log')?.status, 'unopened');

    const unsupported = deriveAttachmentAuditByItemId('th-1', 'unknown-cli', items).get('u1');
    assert.equal(unsupported?.providerSupportsInspection, false);

    // OT-03.17 targeted replacement preserves unaffected file
    const plan = buildRefusalPlanForSend({
      threadId: 'th-1',
      submissionId: 'sub-9',
      sent: {
        images: [
          { name: 'small.png', mime: 'image/png', data_base64: 'AAAA' },
          { name: 'huge.bin', mime: 'application/octet-stream', data_base64: 'B'.repeat(200) },
        ],
      },
      errorStatus: 413,
      errorMessage: 'huge.bin exceeds size limit',
    });
    assert.ok(plan);
    assert.equal(plan!.readyToResend, false);
    const hugeSlot = plan!.slots.find((s) => s.attachment.name === 'huge.bin')!;
    const replaced = applyAttachmentReplacementToPlan(plan!, 'th-1', hugeSlot.originalId, {
      name: 'trimmed.txt', mime: 'text/plain', sizeBytes: 12, dataBase64: 'Q0ND',
    });
    assert.equal(replaced.readyToResend, true);
    assert.deepEqual(planToComposerFiles(replaced).map((f) => f.name), ['small.png', 'trimmed.txt']);

    const removed = applyAttachmentRemovalToPlan(plan!, 'th-1', hugeSlot.originalId);
    assert.deepEqual(planToComposerFiles(removed).map((f) => f.name), ['small.png']);
  });

  it('OT-03.18 splits completed turn out while rejecting in-flight turn', () => {
    const turns = [
      { id: 't1', status: 'completed' },
      { id: 't2', status: 'running' },
    ] as never;
    const items = [
      { id: 'u1', type: 'user_message', turn_id: 't1', status: 'completed', text: 'Fix CSS alignment' },
      { id: 'a1', type: 'assistant_message', turn_id: 't1', status: 'completed', text: 'Use grid gap.' },
      { id: 'u2', type: 'user_message', turn_id: 't2', status: 'running', text: 'Refactor DB pool' },
    ] as never;

    const blocked = buildRuntimeSplitPlan({ sourceThreadId: 'th-1', sourceTitle: 'Main', items, turns, selectedItemId: 'u2' });
    assert.equal(blocked.plan.valid, false);
    assert.equal(blocked.seed, null);

    const ok = buildRuntimeSplitPlan({ sourceThreadId: 'th-1', sourceTitle: 'Main', items, turns, selectedItemId: 'u1' });
    assert.equal(ok.plan.valid, true);
    assert.ok(ok.seed?.initialPrompt.includes('Fix CSS alignment'));
    assert.equal(ok.plan.keptTurns.some((t) => t.id === 'u2'), true);
  });

  it('OT-03.19 derives plan supersessions from live plan + subsequent edits', () => {
    const map = derivePlanSupersessionMap(
      'th-1',
      { turn_id: 't1', steps: [{ id: 's1', text: 'Update src/auth.ts middleware', status: 'completed' }] },
      [{ id: 'e-a3', type: 'file_change', turn_id: 't2', file_name: 'src/auth.ts', status: 'completed', title: 'Rewrote auth middleware', updated_at: '2026-12-20T01:00:00Z' }],
      [{ id: 't1' }, { id: 't2' }],
    );
    assert.equal(map.get('s1')?.supersededByEditId, 'e-a3');
  });

  it('OT-03.06, OT-03.13, OT-03.14, OT-03.15, OT-03.20, OT-03.21, OT-03.22, OT-03.23, OT-03.24, OT-03.25 core wiring checks', () => {
    // OT-03.06
    const scope = resolveDelegatedFileScope({
      taskId: 'd1', threadId: 'child-1', label: 'Auth',
      explicitWritableFiles: ['src/auth.ts', 'src/jwt.ts'],
      explicitReadOnlyFiles: ['src/schema.sql'],
    });
    const audit = evaluateDelegatedFileScope(scope, [{ threadId: 'child-1', path: 'src/schema.sql' }]);
    assert.equal(audit.compliant, false);
    assert.deepEqual(audit.readOnlyViolations, ['src/schema.sql']);

    // OT-03.13
    const anchors = extractDecisionAnchors('th-1', [
      { id: 'c1', type: 'command_execution', status: 'completed', input: 'npm test' } as never,
      { id: 'a1', type: 'assistant_message', status: 'completed', text: 'Decision: use Redis cache.' } as never,
    ]);
    assert.equal(anchors.length, 1);
    assert.equal(anchors[0].skippedCommandOutputs, 1);
    assert.equal(stepDecisionAnchor(anchors, null, 'next')?.id, 'a1');

    // OT-03.14
    const cmp = compareProposalsByDisputedClaims(
      { threadId: 'a', turnId: 't1', agentLabel: 'Claude', text: 'Caching: Use Redis caching for sessions. Retries: Keep exponential backoff.' },
      { threadId: 'b', turnId: 't2', agentLabel: 'Codex', text: 'Caching: Avoid Redis caching for sessions. Retries: Keep exponential backoff.' },
    );
    assert.equal(cmp.disputed.length >= 1, true);
    assert.equal(cmp.agreed.length >= 1, true);

    // OT-03.15
    const reg = pinAnswerForThread(createPinnedAnswerRegistry(), {
      threadId: 'th-a', turnId: 't1', itemId: 'm1', agentLabel: 'Claude', text: 'Use cursor pagination.',
    });
    assert.equal(getPinnedAnswer(reg, 'th-a')?.itemId, 'm1');
    assert.equal(getPinnedAnswer(reg, 'th-b'), null);

    // OT-03.20
    let lc = recordChildLifecycleEvent([], { id: 'e1', parentThreadId: 'p1', childThreadId: 'c1', childTitle: 'Worker', action: 'stopped', at: '2026-12-20T00:00:00Z' });
    lc = recordChildLifecycleEvent(lc, { id: 'e2', parentThreadId: 'p1', childThreadId: 'c2', childTitle: 'Worker', action: 'restarted', replacesChildThreadId: 'c1', at: '2026-12-20T00:00:30Z' });
    const tl = buildChildLifecycleTimeline('p1', lc);
    assert.equal(tl.entries[1].attemptNumber, 2);
    assert.equal(tl.entries[1].durationSincePrevMs, 30000);

    // OT-03.21
    const grouped = groupRepeatedToolRetries([
      { item: { id: 'r1', type: 'command_execution', status: 'failed', input: 'cargo test', exit_code: 1 } as never },
      { item: { id: 'r2', type: 'command_execution', status: 'completed', input: 'cargo test', exit_code: 0 } as never },
      { item: { id: 'r3', type: 'command_execution', status: 'completed', input: 'git status', exit_code: 0 } as never },
    ]);
    assert.equal(grouped.length, 2);
    assert.equal(grouped[0].kind, 'retry-group');

    // OT-03.22
    const clar = createClarificationOnQuotedResult({
      targetThreadId: 'src-1', sourceThreadId: 'src-1', sourceTurnId: 't5',
      quotedResult: 'Timeout set to 5s.', reviewerName: 'Dana', question: 'Why 5s instead of 10s?',
    });
    const att = attachClarificationToThreadDraft({ activeDraftThreadId: 'src-1', draftText: '', attachedIds: [], request: clar });
    assert.equal(att.attached, true);
    const submittedClar = markClarificationSubmitted(clar, { submittedTurnId: 't6', baselineTurnIds: ['t5'] });
    const resolved = resolveClarificationWithReply(submittedClar, { threadId: 'src-1', turnId: 't6', text: 'Matches upstream SLA.' });
    assert.equal(resolved.status, 'answered');

    // OT-03.23
    const saved = createSavedHistorySearch({ name: 'Auth', ownerId: 'u1', query: 'auth', workspaceIds: ['ws-public', 'ws-secret'] });
    const roundTripped = deserializeSavedHistorySearches(serializeSavedHistorySearches([saved]))[0];
    const exec = executeSavedHistorySearch(
      roundTripped,
      [
        { threadId: 't1', workspaceId: 'ws-public', title: 'Auth fix', snippet: '', status: 'closed', provider: 'claude', changedFiles: [], updatedAt: '2026-12-20T00:00:00Z' },
        { threadId: 't2', workspaceId: 'ws-secret', title: 'Auth secret', snippet: '', status: 'closed', provider: 'claude', changedFiles: [], updatedAt: '2026-12-20T00:00:00Z' },
      ],
      new Set(['ws-public']), // ws-secret revoked!
      'u1',
    );
    assert.deepEqual(exec.matches.map((m) => m.threadId), ['t1']);
    assert.ok(exec.access.accessNotice?.includes('ws-secret'));

    // OT-03.24
    const rows = [
      { id: 'p1', title: 'Parent', status: 'working', meta: {} },
      { id: 'k1', title: 'Child A', status: 'awaiting_permission', pending_approvals: 2, dirty_worktree: true, meta: { child_of: { id: 'p1' } } },
      { id: 'k2', title: 'Child B', status: 'idle', meta: { child_of: { id: 'p1' } } },
      { id: 'sib-k', title: 'Other Child', status: 'awaiting_permission', pending_approvals: 5, meta: { child_of: { id: 'p2' } } },
    ];
    const preview = previewCloseParentEffects(rows, 'p1', 'Parent');
    const dialog = closeWithChildrenDialog('Parent', openDescendants(rows, 'p1').length, preview);
    assert.equal(preview.pendingApprovalCount, 2);
    assert.equal(preview.dirtyWorktreeCount, 1);
    assert.ok(dialog.message.includes('2 pending approvals'));

    // OT-03.25
    const overview = findIndependentChildChangesWaitingIntegration({
      parentThreadId: 'p1',
      parentChangedFiles: ['src/shared.ts'],
      childContributions: [
        { parentThreadId: 'p1', childThreadId: 'c1', childTitle: 'UI', childStatus: 'completed', integratedIntoParent: false, changedFiles: ['src/newButton.svelte', 'src/shared.ts'] },
        { parentThreadId: 'p1', childThreadId: 'c2', childTitle: 'Done', childStatus: 'completed', integratedIntoParent: true, changedFiles: ['src/merged.ts'] },
      ],
    });
    assert.equal(overview.independentFileCount, 1);
    assert.equal(overview.overlappingFileCount, 1);
  });
});

it('keeps authorized history outside the inbox visible without guessing its workspace or status', () => {
  const rows = ['recent', 'older'].map((id) => ({
    id, title: 'Library', provider: 'codex', cwd: '/repo', last_active_at: '2026-12-20T00:00:00Z',
  }));
  const all = createSavedHistorySearch({ name: 'Provider', ownerId: 'owner', query: 'codex', workspaceIds: [] });
  const visible = new Set(['dev']);
  const lookup = (id: string) => id === 'recent'
    ? { workspace_id: 'dev', status: 'idle' as const, last_turn_status: 'failed' as const } : null;
  assert.deepEqual(filterHistoryPage(rows, all, visible, 'owner', lookup).rows, rows);
  const selected = { ...all, workspaceIds: ['dev'], filters: { status: 'failed' as const } };
  const filtered = filterHistoryPage(rows, selected, visible, 'owner', lookup);
  assert.deepEqual(filtered.rows, [rows[0]]);
  assert.match(filtered.notice ?? '', /lack filter details/);
  assert.deepEqual(filterHistoryPage(rows, selected, new Set(['other']), 'owner', lookup).rows, []);
  assert.deepEqual(filterHistoryPage(rows, all, visible, 'other', lookup).rows, []);
});
