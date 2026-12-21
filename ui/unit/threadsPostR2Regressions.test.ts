// Post-Round-2 regression tests for all 13 OT-03 Codex findings:
// OT-03.07, OT-03.08, OT-03.11, OT-03.12, OT-03.13, OT-03.16, OT-03.17,
// OT-03.19, OT-03.20, OT-03.21, OT-03.22, OT-03.23, OT-03.25.

import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import type { RuntimeSession, Session, TurnItem } from '../src/lib/api/types.ts';
import { clearAllTurnFocus, peekTurnFocus, requestTurnFocus } from '../src/lib/turnFocus.ts';
import { buildLiveChildChangeContributions, findIndependentChildChangesWaitingIntegration } from '../src/modules/threads/childIntegrationHighlight.ts';
import { createSavedHistorySearch, filterHistoryPage, type HistoryBrowseRow } from '../src/modules/threads/historySavedSearches.ts';
import {
  attachClarificationToThreadDraft,
  bindClarificationTurn,
  createClarificationOnQuotedResult,
  markClarificationSubmitted,
  resolveClarificationWithReply,
} from '../src/modules/threads/reviewClarification.ts';
import {
  captureSideChatSubmission,
  evaluateSideChatRefresh,
  prepareSideChatContext,
  previewSideChatTokenBudget,
  type SideChatContextSnapshot,
} from '../src/modules/threads/sideChatBudget.ts';
import { buildSidebarRenameIndex, matchingRenamedThreadIds } from '../src/modules/threads/threadSidebarSortAndRename.ts';
import { auditTurnAttachments } from '../src/modules/threads/runtime/attachmentAudit.ts';
import { buildRefusalPlanForSend, createAttachmentRefusalHandlers } from '../src/modules/threads/runtime/attachmentRefusal.ts';
import { extractDecisionAnchors } from '../src/modules/threads/runtime/decisionNav.ts';
import { derivePlanSupersessionMap } from '../src/modules/threads/runtime/planSupersession.ts';
import { applyRuntimeRowReveal, focusRuntimeTurnElement, resolveRuntimeTurnFocusTarget } from '../src/modules/threads/runtime/runtimeTurnFocus.ts';
import { timelineRows } from '../src/modules/threads/runtime/timeline.ts';
import { deriveAttachmentAuditByItemId, deriveToolAccessDiffByTurnId } from '../src/modules/threads/runtime/timelineInsights.ts';
import { groupRepeatedToolRetries, toolRetrySignature } from '../src/modules/threads/runtime/toolRetryGroups.ts';
import { loadSource } from './sourceHarness.ts';

describe('OT-03 post-R2 regressions (all 13 findings)', () => {
  it('OT-03.07: captures A budget/context before awaiting refresh and requires confirmation when a new turn arrives or focus switches to B', () => {
    const snapA1: SideChatContextSnapshot = {
      title: 'Thread A',
      harness: 'claude',
      cwd: '/repo',
      branch: 'feat/auth',
      changedFiles: ['src/auth.ts'],
      turns: [
        { id: 't1', role: 'user', ts: '2026-12-20T00:00:00Z', blocks: [{ kind: 'text', md: 'Check auth token flow' }], duration_ms: null, model: null, system: [], reasoning_steps: 0 },
      ],
    };
    const displayedPreview = previewSideChatTokenBudget(
      'Any risks?',
      prepareSideChatContext(snapA1, { includeChangedFiles: true, maxTurns: 4 }),
      { sourceThreadId: 'thread-A', includeChangedFiles: true, maxTurns: 4 },
    );

    // Capture A's displayed context and budget BEFORE awaiting refresh.
    const captured = captureSideChatSubmission({
      sourceThreadId: 'thread-A',
      question: 'Any risks?',
      includeChangedFiles: true,
      maxTurns: 4,
      displayedPreview,
    });

    // While awaiting, A receives a new turn AND the user switches focus to thread B.
    const snapA2: SideChatContextSnapshot = {
      ...snapA1,
      turns: [
        ...snapA1.turns,
        { id: 't2', role: 'assistant', ts: '2026-12-20T00:01:00Z', blocks: [{ kind: 'text', md: 'Refactored JWT signing and rotated keys in src/auth.ts with extra validation logic.' }], duration_ms: null, model: null, system: [], reasoning_steps: 0 },
      ],
    };

    const evalRes = evaluateSideChatRefresh(captured, snapA2, 'thread-B');
    assert.equal(evalRes.action, 'confirm');
    assert.equal(evalRes.promptChanged, true);
    assert.equal(evalRes.threadSwitched, true);
    assert.equal(evalRes.refreshedPreview.breakdown.includedFileCount, 1); // A's captured budget preserved!
    assert.equal(evalRes.refreshedPreview.breakdown.includedTurnCount, 2);
    assert.ok(evalRes.refreshedPreview.breakdown.totalTokens > displayedPreview.breakdown.totalTokens);
    assert.match(evalRes.notice ?? '', /Context changed|Thread context changed/i);

    // If A stayed active and context did NOT change, dispatch proceeds immediately.
    const unchanged = evaluateSideChatRefresh(captured, snapA1, 'thread-A');
    assert.equal(unchanged.action, 'dispatch');
    assert.equal(unchanged.promptChanged, false);
  });

  it('OT-03.08: following a child source link from a sibling queues thread-bound turn focus so older unmounted turns load history, reveal, and scroll', () => {
    clearAllTurnFocus();
    const selected: string[] = [];
    const actionsMod = loadSource(new URL('../src/modules/threads/runtime/runtimeMessageActions.ts', import.meta.url), {
      '../../../lib/confirm.svelte': { confirmer: {} },
      '../../../lib/stores/auth.svelte': { auth: {} },
      '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: {} },
      '../../../lib/toast.svelte': { toasts: {} },
      '../../../lib/toastError': { toastError: () => {} },
      '../../../lib/turnFocus': { requestTurnFocus },
      '../childQuoteRelay': {
        parseThreadSourceLink: (h: string | null) => {
          const m = /^otto:\/\/thread\/([^?]+)(?:\?turn=([^&]+))?/.exec(h ?? '');
          return m ? { threadId: m[1], turnId: m[2] ?? null } : null;
        },
        activateThreadSourceLink: (h: string, deps: { selectThread: (id: string) => void }) => {
          const m = /^otto:\/\/thread\/([^?]+)/.exec(h);
          if (!m) return false;
          deps.selectThread(m[1]);
          return true;
        },
      },
      '../threadsStore.svelte': { threads: { selectThread: (id: string) => selected.push(id) } },
      './reviewClarificationStore.svelte': { reviewClarifications: {} },
      './runtimeThreads.svelte': { runtimeThreads: {} },
      './timelineInsights': { buildRuntimeSplitPlan: () => ({ plan: { valid: false }, seed: null }) },
    });

    const ok = actionsMod.navigateThreadSourceLink('otto://thread/child-older?turn=turn-3', {
      selectThread: (id: string) => selected.push(id),
      queueTurnFocus: (tid: string, turnId: string) => requestTurnFocus(tid, turnId),
    });
    assert.equal(ok, true);
    assert.deepEqual(selected, ['child-older']);
    // Turn focus is queued on child-older even before child-older mounts or loads older pages.
    const pending = peekTurnFocus('child-older');
    assert.equal(pending?.sessionId, 'child-older');
    assert.equal(pending?.turnId, 'turn-3');

    // Once child-older loads its older page, resolveRuntimeTurnFocusTarget resolves turn-3.
    const loadedRows = timelineRows([
      { id: 'u3', type: 'user_message', turn_id: 'turn-3', ordinal: 1, status: 'completed', text: 'Older question' } as TurnItem,
      { id: 'a3', type: 'assistant_message', turn_id: 'turn-3', ordinal: 2, status: 'completed', text: 'Older answer', streaming: false } as TurnItem,
    ], []);
    const resolved = resolveRuntimeTurnFocusTarget(loadedRows, pending!.turnId);
    assert.ok(resolved);
    assert.equal(resolved!.rowKind, 'message');
    assert.equal(resolved!.rowKey, 'u3');
    clearAllTurnFocus();
  });

  it('OT-03.11: siblings sharing one checkout do not inherit another thread repository rename without thread-specific change evidence', () => {
    const mk = (id: string): Session => ({
      id, title: id, provider: 'claude', cwd: '/shared-checkout', created_at: '2026-12-20T00:00:00Z',
      last_active_at: '2026-12-20T00:00:00Z', workspace_id: 'ws-1', kind: 'agent', status: 'idle',
      created_by: 'u1', archived: false, provider_session_id: null, connection_id: null, meta: {},
    });
    const records = buildSidebarRenameIndex(
      [mk('thread-A'), mk('thread-B')],
      () => ({ id: 'repo-shared' }),
      {
        'repo-shared': {
          branch: 'main', upstream: null, ahead: 0, behind: 0,
          changes: [{ kind: 'renamed', staged: true, unstaged: false, path: 'src/sessionAuth.ts', orig_path: 'src/legacyLogin.ts' }],
        },
      },
      {
        'thread-A': {
          items: [{ id: 'fc-1', type: 'file_change', file_name: 'src/sessionAuth.ts', status: 'completed' }],
        } as never,
        'thread-B': {
          items: [{ id: 'fc-2', type: 'file_change', file_name: 'src/unrelated.ts', status: 'completed' }],
        } as never,
      },
    );
    const hits = matchingRenamedThreadIds(records, 'legacyLogin');
    assert.equal(hits?.has('thread-A'), true);
    assert.equal(hits?.has('thread-B'), false);
  });

  it('OT-03.12: authorized command exiting nonzero is not counted as a permission denial or permission loss', () => {
    const turns = [
      { id: 't1', ordinal: 1, input: { access_mode: 'approval-required' } },
      { id: 't2', ordinal: 2, input: { access_mode: 'auto-accept-edits' } },
    ] as never;
    const items = [
      { id: 'c1', type: 'command_execution', turn_id: 't1', status: 'completed', input: 'cargo test', exit_code: 0 },
      // Failing test exit code 1 after mode switch — allowed to execute, NOT denied!
      { id: 'c2', type: 'command_execution', turn_id: 't2', status: 'failed', input: 'cargo test', exit_code: 1, error: 'test auth_passes failed (exit 1)' },
    ] as never;
    const diffs = deriveToolAccessDiffByTurnId('th-1', 'approval-required', items, turns, []);
    const diff = diffs.get('t2');
    assert.ok(diff);
    assert.deepEqual(diff!.newlyDeniedTools, []);
    assert.deepEqual(diff!.unchangedAllowedTools, ['command']);

    // Contrast: an actual declined approval IS reported in newlyDeniedTools.
    const declinedDiffs = deriveToolAccessDiffByTurnId(
      'th-1',
      'auto-accept-edits',
      [
        { id: 'c1', type: 'command_execution', turn_id: 't1', status: 'completed', input: 'cargo test', exit_code: 0 },
        { id: 'ap1', type: 'approval_request', turn_id: 't2', request_id: 'req-1', request_kind: 'command', status: 'completed', prompt: 'rm -rf build' },
      ] as never,
      [
        { id: 't1', ordinal: 1, input: { access_mode: 'full-access' } },
        { id: 't2', ordinal: 2, input: { access_mode: 'approval-required' } },
      ] as never,
      [{ id: 'req-1', decision: 'decline', status: 'resolved' }] as never,
    );
    assert.deepEqual(declinedDiffs.get('t2')?.newlyDeniedTools, ['command']);
  });

  it('OT-03.13: decision navigation resolves completed approval item IDs inside folded work rows, expands folds, and scrolls to target', () => {
    const items: TurnItem[] = [
      { id: 'u1', type: 'user_message', turn_id: 't1', ordinal: 1, status: 'completed', text: 'Run deploy' } as TurnItem,
      { id: 'ap-1', type: 'approval_request', turn_id: 't1', ordinal: 2, request_id: 'req-deploy', request_kind: 'command', status: 'completed', title: 'deploy.sh' } as TurnItem,
      { id: 'cmd-1', type: 'command_execution', turn_id: 't1', ordinal: 3, status: 'completed', input: './deploy.sh', exit_code: 0 } as TurnItem,
    ];
    const anchors = extractDecisionAnchors('th-1', items, []);
    const approvalAnchor = anchors.find((a) => a.kind === 'approval_decision');
    assert.ok(approvalAnchor);
    assert.equal(approvalAnchor!.id, 'ap-1');

    const rows = timelineRows(items, []);
    const choices = new Map<string, boolean>();
    let centeredIdx = -1;
    const target = applyRuntimeRowReveal({
      rows,
      targetId: approvalAnchor!.id,
      rowChoices: choices,
      center: (i) => { centeredIdx = i; },
    });
    assert.ok(target);
    assert.equal(target!.rowKind, 'work');
    assert.ok(centeredIdx >= 0);
    assert.equal(choices.get(target!.workFoldKey!), true);

    // Simulate folded DOM and verify focusRuntimeTurnElement opens <details.rf> and scrolls the target.
    let scrolled = false;
    let focused = false;
    const detailsEl = { open: false };
    const approvalNode = {
      dataset: {} as Record<string, string>,
      scrollIntoView: () => { scrolled = true; },
      hasAttribute: () => false,
      setAttribute: () => {},
      focus: () => { focused = true; },
    };
    const workRowEl = {
      querySelectorAll: () => [detailsEl],
      querySelector: (sel: string) => (sel.includes('ap-1') ? approvalNode : null),
    };
    const streamEl = {
      querySelectorAll: () => [],
      querySelector: (sel: string) => (sel.includes(target!.rowKey) ? workRowEl : null),
    } as unknown as HTMLElement;

    const hit = focusRuntimeTurnElement(streamEl, target!);
    assert.equal(hit, approvalNode);
    assert.equal(detailsEl.open, true);
    assert.equal(scrolled, true);
    assert.equal(focused, true);
  });

  it('OT-03.16: turn-1 read of trace.log or command-input mention never marks a turn-2 trace.log attachment as opened', () => {
    const items: TurnItem[] = [
      { id: 'u1', type: 'user_message', turn_id: 't1', ordinal: 1, status: 'completed', text: 'Inspect trace 1', attachments: [{ id: 'att-t1', name: 'trace.log', mime: 'text/plain', kind: 'file' }] } as TurnItem,
      { id: 'r1', type: 'dynamic_tool', turn_id: 't1', ordinal: 2, status: 'completed', tool_name: 'read_file', input: { path: 'trace.log' } } as TurnItem,
      { id: 'u2', type: 'user_message', turn_id: 't2', ordinal: 3, status: 'completed', text: 'Inspect trace 2', attachments: [{ id: 'att-t2', name: 'trace.log', mime: 'text/plain', kind: 'file' }] } as TurnItem,
      // Command input merely mentions trace.log — MUST NOT count as opening att-t2!
      { id: 'cmd2', type: 'command_execution', turn_id: 't2', ordinal: 4, status: 'completed', input: 'echo "ignoring trace.log"', exit_code: 0 } as TurnItem,
    ];
    const audits = deriveAttachmentAuditByItemId('th-1', 'claude', items);
    assert.equal(audits.get('u1')?.rows[0].status, 'opened');
    assert.equal(audits.get('u2')?.rows[0].status, 'unopened');
    assert.equal(audits.get('u2')?.unopenedCount, 1);

    // Direct auditTurnAttachments also enforces attachmentId exclusivity & turn correlation.
    const direct = auditTurnAttachments({
      threadId: 'th-1',
      provider: 'claude',
      attachments: [
        { id: 'att-1', name: 'trace.log', mime: 'text/plain', turnId: 't1', turnOrdinal: 1 },
        { id: 'att-2', name: 'trace.log', mime: 'text/plain', turnId: 't2', turnOrdinal: 2 },
      ],
      readSignals: [
        { threadId: 'th-1', turnId: 't1', turnOrdinal: 1, toolName: 'read_file', targetPath: 'trace.log', openedAttachmentId: 'att-1' },
      ],
    });
    assert.equal(direct.rows[0].status, 'opened');
    assert.equal(direct.rows[1].status, 'unopened');
  });

  it('OT-03.17: concurrent replacements finishing in reverse order merge into the latest plan and trigger one corrected resend', async () => {
    const sentDraft = {
      text: 'See files',
      context: [],
      fresh_context: false,
      plan: false,
      images: [
        { name: 'keep.png', mime: 'image/png', data_base64: 'AAAA' },
        { name: 'bad1.bin', mime: 'application/octet-stream', data_base64: 'BBBB' },
        { name: 'bad2.bin', mime: 'application/octet-stream', data_base64: 'CCCC' },
      ],
    };
    const plan = buildRefusalPlanForSend({
      threadId: 'th-1',
      submissionId: 'sub-42',
      sent: sentDraft,
      errorStatus: 415,
      errorMessage: 'bad1.bin and bad2.bin unsupported mime',
    })!;
    assert.equal(plan.slots.filter((s) => s.rejected).length, 2);

    let state: Record<string, unknown> | null = {
      submissionId: 'sub-42',
      text: 'See files',
      finalPrompt: 'See files',
      source: 'composer',
      sent: sentDraft,
      replacementPlan: plan,
    };
    const resends: { submissionId: string; names: string[] }[] = [];

    // Controlled deferred file reads so replacement #2 finishes BEFORE replacement #1.
    const resolvers = new Map<string, (b64: string) => void>();
    const handlers = createAttachmentRefusalHandlers({
      ownerId: 'th-1',
      getFailed: () => state as never,
      setFailed: (next) => { state = next as never; },
      setDraftImages: () => {},
      isSending: () => false,
      acknowledgeComposerDraft: () => {},
      resend: (f, sent) => {
        resends.push({ submissionId: f.submissionId, names: sent.images.map((i) => i.name ?? '') });
      },
      readFile: (file) => new Promise<string>((resolve) => { resolvers.set(file.name, resolve); }),
    });

    const slot1 = plan.slots.find((s) => s.attachment.name === 'bad1.bin')!;
    const slot2 = plan.slots.find((s) => s.attachment.name === 'bad2.bin')!;
    const p1 = handlers.replace(slot1.originalId, { name: 'fixed1.txt', type: 'text/plain', size: 10 } as File);
    const p2 = handlers.replace(slot2.originalId, { name: 'fixed2.txt', type: 'text/plain', size: 12 } as File);

    // Resolve #2 first, then #1 (reverse order).
    resolvers.get('fixed2.txt')!('RklYMg==');
    await p2;
    resolvers.get('fixed1.txt')!('RklYMQ==');
    await p1;

    const mergedPlan = (state as { replacementPlan: typeof plan }).replacementPlan;
    assert.equal(mergedPlan.readyToResend, true);
    assert.deepEqual(
      mergedPlan.slots.map((s) => s.attachment.name),
      ['keep.png', 'fixed1.txt', 'fixed2.txt'],
    );

    // One corrected resend with original submissionId; second click is a no-op.
    handlers.resendPlan();
    handlers.resendPlan();
    assert.equal(resends.length, 1);
    assert.equal(resends[0].submissionId, 'sub-42');
    assert.deepEqual(resends[0].names, ['keep.png', 'fixed1.txt', 'fixed2.txt']);
  });

  it('OT-03.19: real two-turn projection keeps historical plan visible, annotates superseded step, and jumps to work edit row', () => {
    const turns = [
      { id: 't1', ordinal: 1, status: 'completed' },
      { id: 't2', ordinal: 2, status: 'completed' },
    ] as never;
    const plan1 = {
      id: 'pl-1',
      turn_id: 't1',
      steps: [
        { id: 's1', text: 'Refactor src/auth.ts middleware', status: 'completed' },
        { id: 's2', text: 'Add integration tests', status: 'completed' },
      ],
    };
    const items: TurnItem[] = [
      { id: 'u1', type: 'user_message', turn_id: 't1', ordinal: 1, status: 'completed', text: 'Plan auth' } as TurnItem,
      { id: 'u2', type: 'user_message', turn_id: 't2', ordinal: 2, status: 'completed', text: 'Now rewrite auth' } as TurnItem,
      { id: 'edit-2', type: 'file_change', turn_id: 't2', ordinal: 3, status: 'completed', file_name: 'src/auth.ts', title: 'Updated src/auth.ts', updated_at: '2026-12-20T01:00:00Z' } as TurnItem,
    ];
    const proj = { plans: [plan1], turns, items } as never;

    // Even though latest turn is t2, deriveActivePlan surfaces t1's plan because t2 edited its file!
    const composerMod = loadSource(new URL('../src/modules/threads/runtime/runtimeComposer.ts', import.meta.url), {
      '../../../lib/providerRegistry': { sessionProviderSlug: () => 'claude' },
      '../../../lib/api/types': {},
      '../../../lib/keys': { isMacPlatform: () => true },
      '../../../lib/slashActions': {},
      '../../../lib/telemetry': { startMeasurement: () => ({ end: () => {} }) },
      '../../../lib/toastError': { toastError: () => {} },
      '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: {} },
      './hostCommands': { runHostSlash: () => false },
      './timeline': { errorText: (s: string) => s },
      './composerTarget': {},
    });
    const displayedPlan = composerMod.deriveActivePlan(proj, (turns as unknown[])[1] as never);
    assert.equal(displayedPlan?.id, 'pl-1');

    const supMap = derivePlanSupersessionMap('th-1', displayedPlan, items, turns);
    const sup = supMap.get('s1');
    assert.ok(sup);
    assert.equal(sup!.supersededByEditId, 'edit-2');
    assert.equal(sup!.supersededByTurnNumber, 2);

    // Jump callback resolves edit-2 to the actual work row and expands it.
    const rows = timelineRows(items, turns);
    const target = resolveRuntimeTurnFocusTarget(rows, sup!.supersededByEditId);
    assert.ok(target);
    assert.equal(target!.rowKind, 'work');
    assert.ok(target!.itemSelector?.includes('edit-2'));
  });

  it('OT-03.20: tracks working -> idle(interrupted) -> working child transitions under parent even when parent strip is not mounted', () => {
    const rowListeners = new Set<(r: RuntimeSession, pid: string | null) => void>();
    const fakeRuntimeThreads = {
      onRowChange: (fn: (r: RuntimeSession, pid: string | null) => void) => {
        rowListeners.add(fn);
        return () => { rowListeners.delete(fn); };
      },
      live: () => [] as RuntimeSession[],
    };
    const lcMod = loadSource(new URL('../src/modules/threads/runtime/childLifecycleStore.svelte.ts', import.meta.url), {
      './childLifecycle.ts': loadSource(new URL('../src/modules/threads/runtime/childLifecycle.ts', import.meta.url), {}),
    });
    const store = lcMod.childLifecycle;
    store.clear();
    const detach = store.attachRuntimeThreads(fakeRuntimeThreads);

    const emit = (patch: Partial<RuntimeSession>) => {
      const row = {
        id: 'child-1',
        parent_id: 'parent-A',
        title: 'Worker 1',
        status: 'working',
        last_turn_status: null,
        created_at: '2026-12-20T00:00:00Z',
        last_active_at: '2026-12-20T00:00:00Z',
        meta: {},
        ...patch,
      } as RuntimeSession;
      for (const fn of rowListeners) fn(row, 'parent-A');
    };

    emit({ status: 'working', last_turn_status: null, last_active_at: '2026-12-20T00:00:01Z' });
    emit({ status: 'idle', last_turn_status: 'interrupted', last_active_at: '2026-12-20T00:00:10Z' });
    emit({ status: 'working', last_turn_status: null, last_active_at: '2026-12-20T00:00:20Z' });
    detach();

    const tlA = store.timelineFor('parent-A');
    const tlB = store.timelineFor('parent-B');
    assert.deepEqual(Array.from(tlA.entries, (e: { action: string }) => e.action), ['started', 'stopped', 'restarted']);
    assert.equal(tlA.entries[1].reason, 'Interrupted');
    assert.equal(tlB.entries.length, 0);
  });

  it('OT-03.21: dynamic tool retry signature includes invocation arguments so a.txt failure and b.txt success never group', () => {
    const readAFail = {
      id: 'd1', type: 'dynamic_tool', status: 'failed', tool_name: 'read_file',
      title: 'Read file', input: { path: 'src/a.txt' }, error: 'ENOENT',
    } as TurnItem;
    const readBSucceed = {
      id: 'd2', type: 'dynamic_tool', status: 'completed', tool_name: 'read_file',
      title: 'Read file', input: { path: 'src/b.txt' },
    } as TurnItem;
    const readASucceed = {
      id: 'd3', type: 'dynamic_tool', status: 'completed', tool_name: 'read_file',
      title: 'Read file', input: { path: 'src/a.txt' },
    } as TurnItem;

    assert.notEqual(toolRetrySignature(readAFail), toolRetrySignature(readBSucceed));
    assert.equal(toolRetrySignature(readAFail), toolRetrySignature(readASucceed));

    // Distinct targets stay separate standalone entries!
    const distinct = groupRepeatedToolRetries([{ item: readAFail }, { item: readBSucceed }]);
    assert.equal(distinct.length, 2);
    assert.equal(distinct[0].kind, 'single');
    assert.equal(distinct[1].kind, 'single');

    // Identical target retries group cleanly!
    const identical = groupRepeatedToolRetries([{ item: readAFail }, { item: readASucceed }]);
    assert.equal(identical.length, 1);
    assert.equal(identical[0].kind, 'retry-group');
    if (identical[0].kind === 'retry-group') {
      assert.equal(identical[0].finalStatus, 'completed');
    }
  });

  it('OT-03.22: unsent clarification draft is never answered by pre-existing replies; only its bound submitted turn answers it', () => {
    const req = createClarificationOnQuotedResult({
      targetThreadId: 'src-1',
      sourceThreadId: 'src-1',
      sourceTurnId: 't1',
      quotedResult: 'Cache TTL is 60s.',
      reviewerName: 'Dana',
      question: 'Why 60s?',
    });
    const draftRes = attachClarificationToThreadDraft({
      activeDraftThreadId: 'src-1',
      draftText: '',
      attachedIds: [],
      request: req,
    });
    assert.equal(draftRes.attached, true);

    // Unsent draft must stay open even when src-1 already has a completed assistant message on t1 or t2.
    assert.equal(resolveClarificationWithReply(req, { threadId: 'src-1', turnId: 't1', text: 'Old answer' }).status, 'open');
    assert.equal(resolveClarificationWithReply(req, { threadId: 'src-1', turnId: 't2', text: 'Pre-existing turn' }).status, 'open');

    // Submit the draft with baseline turns [t1, t2]; bind to newly created turn t3.
    const submitted = markClarificationSubmitted(req, { baselineTurnIds: ['t1', 't2'] });
    // Cannot bind to a baseline turn.
    assert.equal(bindClarificationTurn(submitted, 't2').submittedTurnId, null);
    const bound = bindClarificationTurn(submitted, 't3');
    assert.equal(bound.submittedTurnId, 't3');

    // Unrelated late turn t4 on the same thread does NOT resolve t3's clarification.
    assert.equal(
      resolveClarificationWithReply(bound, { threadId: 'src-1', turnId: 't4', text: 'Unrelated late reply', requireBoundTurn: true }).status,
      'open',
    );
    // Reply on the actual bound turn t3 DOES resolve it.
    const answered = resolveClarificationWithReply(bound, { threadId: 'src-1', turnId: 't3', text: 'Matches CDN max-age.', requireBoundTurn: true });
    assert.equal(answered.status, 'answered');
    assert.equal(answered.answerTurnId, 't3');
  });

  it('OT-03.23: saved workspace-filtered search matches authorized off-inbox threads via authoritative row metadata and blocks revoked workspaces', () => {
    const saved = createSavedHistorySearch({
      name: 'Dev failed threads',
      ownerId: 'owner-1',
      query: 'migration',
      workspaceIds: ['ws-dev', 'ws-revoked'],
      filters: { status: 'failed' },
    });
    const daemonRows: HistoryBrowseRow[] = [
      {
        id: 'old-off-inbox-1',
        title: 'Migration retry',
        provider: 'codex',
        cwd: '/repo',
        last_active_at: '2026-11-01T00:00:00Z',
        workspace_id: 'ws-dev',
        status: 'closed',
        last_turn_status: 'failed',
      },
      {
        id: 'revoked-1',
        title: 'Migration secret',
        provider: 'codex',
        cwd: '/secret',
        last_active_at: '2026-11-02T00:00:00Z',
        workspace_id: 'ws-revoked',
        status: 'closed',
        last_turn_status: 'failed',
      },
    ];

    // Local inbox cache returns null for BOTH rows (off-inbox historical threads!).
    const res = filterHistoryPage(daemonRows, saved, new Set(['ws-dev']), 'owner-1', () => null);
    assert.deepEqual(res.rows.map((r) => r.id), ['old-off-inbox-1']);
    assert.match(res.notice ?? '', /ws-revoked/);
    assert.doesNotMatch(res.notice ?? '', /lack filter details/);
  });

  it('OT-03.25: merged child whose worktree is now clean reports zero pending integration changes even with retained file_change history', () => {
    const contributions = buildLiveChildChangeContributions({
      parentThreadId: 'parent-1',
      parentCwd: '/repo',
      parentRepoId: 'repo-parent',
      parentWorkingFiles: [],
      children: [
        {
          id: 'child-merged',
          title: 'Merged Worker',
          cwd: '/repo-wt-1',
          status: 'idle',
          last_turn_status: 'completed',
          meta: {}, // Note: NO integrated_into_parent flag set!
          historicalEditedFiles: ['src/merged.ts'],
          childRepoId: 'repo-wt-1',
          childRepoStatus: { branch: 'wt-1', ahead: 0, changes: [] },
        },
        {
          id: 'child-pending',
          title: 'Pending Worker',
          cwd: '/repo-wt-2',
          status: 'idle',
          last_turn_status: 'completed',
          meta: {},
          historicalEditedFiles: ['src/pending.ts'],
          childRepoId: 'repo-wt-2',
          childRepoStatus: { branch: 'wt-2', ahead: 0, changes: [{ path: 'src/pending.ts' }] },
        },
      ],
    });

    const overview = findIndependentChildChangesWaitingIntegration({
      parentThreadId: 'parent-1',
      parentChangedFiles: [],
      childContributions: contributions,
    });
    assert.equal(overview.independentFileCount, 1);
    assert.deepEqual(overview.files.map((f) => f.path), ['src/pending.ts']);
  });
});
