<script lang="ts">
  import type { RuntimeThreadProps } from './runtimeComposerProps';
  // Structured agent runtime thread view shared between Threads and IDE Agent dock.
  import { conversationScope } from '../../../lib/conversationPosition';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { backgroundTasks } from './backgroundTasks';
  import { setContext, tick, untrack } from 'svelte'; import { usePageActive } from '../../../lib/pageActive.svelte'; const isPageActive = usePageActive();
  import { CONV_CTX } from '../../agents/conversation/context'; // ui-guards: allow — shared conversation link context
  import { githubRepoUrl } from '../../agents/conversation/chatMarkdown'; // ui-guards: allow — shared conversation link resolver
  import { flowRunState } from '../flows/flowRunState.svelte';
  import { threadRepos } from '../threadRepos.svelte';
  import { threadsChrome } from '../threadsChrome.svelte';
  import RuntimeRecovery from './RuntimeRecovery.svelte';
  import RuntimePinnedRef from './RuntimePinnedRef.svelte';
  import RuntimeThreadBanners from './RuntimeThreadBanners.svelte';
  import RuntimeThreadStream from './RuntimeThreadStream.svelte';
  import RuntimeComposerBox from './RuntimeComposerBox.svelte';
  import type RuntimeComposerFooter from './RuntimeComposerFooter.svelte';
  import { ApiError, baseUrl } from '../../../lib/api/client';
  import type { ApprovalDecision, MessageAttachment, PromptDelivery, RuntimeAccessMode, RuntimeDraftContent } from '../../../lib/api/types';
  import { enterSends, isTouchFirst } from '../../../lib/enterSends';
  import { isMacPlatform } from '../../../lib/keys';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { PATH_LINK_CTX } from '../../../lib/pathLinks/open';
  import { personalAgentOf } from '../../../lib/personalAgentBadges';
  import { displayProvider, harnessLabel, sessionProviderSlug } from '../../../lib/providers';
  import { INTERACTIVE_SLASH_COMMANDS, isImmediateSlashCommand, parseInteractiveSlashInput, type ComposerSlashCommand } from '../../../lib/slashActions';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { now } from '../../../lib/stores/now.svelte';
  import { acknowledgeComposer, canRetryDraft, snapshotDraft } from '../../../lib/stores/runtimeDraftPersistence';
  import { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';
  import { ui } from '../../../lib/stores/ui.svelte';
  import { uiControl } from '../../../lib/stores/uiControl.svelte';
  import { toastError } from '../../../lib/toastError';
  import { loadErrorText } from '../../../lib/loadError';
  import { sharedAgentTasks } from './agentTasks';
  import { askFromComposer, askTargets } from './askTargets.svelte';
  import { runtimeModeCommands, sendBlock, targetCaps } from './composerTarget';
  import { assembleComposerMessage } from './composerContext';
  import { availableSlash, slashSuggestions } from './hostCommands';
  import { attentionItems, attentionPillText } from './attentionDock';
  import { collectChildAttention, parseChildAttentionId, waitingChildIdsKey } from './childAttention';
  import { waitingChildViews } from './childThreads';
  import { councilOf, linkedChildren } from './council';
  import { threads } from '../threadsStore.svelte';
  import { detectSteeringConflicts } from './steeringConflict';
  import { derivePlanSupersessionMap } from './planSupersession';
  import { buildRefusalPlanForSend, createAttachmentRefusalHandlers } from './attachmentRefusal';
  import { canReuseFailedSubmissionId, failedSendStore, reconcileStoredFailedSend, submissionPayloadFingerprint, type FailedSendState, type SendSource } from './failedSendStore.svelte';
  import RuntimeAttentionDock from './RuntimeAttentionDock.svelte';
  import RuntimeChildApprovals from './RuntimeChildApprovals.svelte';
  import { mcpAsks, RuntimeMcpChanged } from './mcpAsks.svelte';
  import { MinimapView, QuestionCardView, StageSlashView } from '../threadLazy.svelte';
  import { threadAccessDefault } from '../threadAccessDefault.svelte';
  import { canSteerTurn, isAltSend, midTurnDelivery, primaryAction } from './composerSend';
  import { threadPrefs } from './threadPrefs.svelte';
  import { recallPrompt, sentPrompts, type HistoryState } from './promptHistory';
  import { addFiles, fileDrop } from './composerDrop';
  import { OPEN_CHILD_CTX, READ_ONLY_CTX } from './childNav';
  import { armedSwitchLabel, armSwitch, hasArmedSwitch, switchPromptFields } from './providerSwitch';
  import RuntimeSwitchConfirmModal from './RuntimeSwitchConfirmModal.svelte'; import { collectSwitchableTurns, type PendingSwitchDispatch, type SwitchTransferPayload } from './switchPreviewFlow';
  import { providerAccounts } from '../../../lib/stores/providerAccounts.svelte';
  import { buildOptimisticUserMessage, buildRuntimeBanners, collectMessageIds, composerPlaceholderText, deriveActivePlan, deriveSessionError, handleSlashMenuKey, isPlanToggleKey, mapChildThreadSummaries, resolvePromptModelOverride, restoreOptimisticDraft, runViewSlash, withOptimisticItem, type OptimisticMessageState } from './runtimeComposer';
  import { buildFailedTurnResendDraft, restoreFailedTurnToDraft, restorePoppedQueuedMessageToDraft } from './runtimeRetryRestore';
  import type RuntimeContextChips from './RuntimeContextChips.svelte';
  import type RuntimeFollow from './RuntimeFollow.svelte';
  import RuntimeStreamTools from './RuntimeStreamTools.svelte';
  import { interruptTurn } from './taskStops.svelte';
  import { showRequest, inferMinimapClickTarget, inferMinimapKeyTarget } from './RuntimeHistoryBar.svelte';
  import RuntimeLinkedThreads from './RuntimeLinkedThreads.svelte';
  import RuntimeGoal from './RuntimeGoal.svelte';
  import { secretRequests } from '../../../lib/stores/secretRequests.svelte';
  import { confirmsEffort, runtimeThreads } from './runtimeThreads.svelte';
  import { reviewNotes } from './reviewNotes.svelte'; import { reviewClarifications } from './reviewClarificationStore.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { formatLiveElapsed } from './liveStatus';
  import { timelineWindow } from './timelineWindow.svelte'; import { runtimeTurnFocus } from './runtimeTurnFocus.svelte'; import { applyRuntimeRowReveal, focusRuntimeTurnElement } from './runtimeTurnFocus';
  import { firstFailedRequiredPrompt, isRequiredQueuedPrompt, sendRefusal } from './queueRows'; import { checkSubmissionStatus } from './queueApi'; import { pausedQueue } from './pausedQueue.svelte'; import { newId } from '../../../lib/id';
  import { classifySendFailure, evaluatePendingUnknownSubmit, reconcileUnknownSend, sendFailureMessage, type SendFailureKind } from '../../../lib/threadDelivery';
  import { isRunning, latestTurn, pendingApprovals, timelineRows, turnOutcome } from './timeline'; import { composerStopKey, isStopChord } from './stopKeys'; import { failureView, turnErrorItem } from './turnFailure';
  const FlowStoryView = lazyComponent(() => import('../flows/FlowStory.svelte')); const RuntimeQuestions = lazyComponent(() => import('./RuntimeQuestions.svelte'));
  let { sessionId, focused, onswitch, onopenchild, agentChat, hostCommands, compact = false, readOnly = false, accessModeOverride = null, onaccessmodechange, fallbackCwd = null, hasExternalContext = false, transformOutgoingText, transformRestoredQueuedText, onExternalContextConsumed, onopenpath, formatAssistantText, assistantFooter, composerTopSlot, composerFootLeadSlot, contextItems, testIds }: RuntimeThreadProps = $props();

  const ownerId = untrack(() => sessionId);
  const draft = untrack(() => runtimeDrafts.for(ownerId));
  $effect(() => { if (draft.recovered && !draft.sending && !draft.reopening) reviewNotes.reconcile(ownerId, draft.context); });
  const agentChatId = $derived(personalAgentOf(runtimeThreads.get(sessionId)?.meta));
  $effect(() => { const id = sessionId; return untrack(() => runtimeViews.open(id, { measure: true })); });
  $effect(() => { const id = sessionId; if (!isPageActive()) return untrack(() => runtimeViews.holdHidden(id)); });
  const session = $derived(runtimeThreads.get(sessionId));
  const effectiveCwd = $derived(session?.cwd ?? fallbackCwd ?? null);
  const issueBase = $derived(githubRepoUrl(threadRepos.repoFor(effectiveCwd, session?.workspace_id)?.remote_url));
  const issueUrl = (n: number, kind: 'pr' | 'issue' = 'pr'): string | null =>
    issueBase ? `${issueBase}/${kind === 'pr' ? 'pull' : 'issues'}/${n}` : null;
  setContext(CONV_CTX, { issueUrl });
  const flowRun = $derived(flowRunState.forSession(sessionId));
  const isFlowRoot = $derived(session?.meta?.flow_root === true || flowRun?.rootSessionId === sessionId);
  const isFlowSession = $derived(isFlowRoot || session?.meta?.source === 'thread_flow' || !!flowRun);
  setContext(PATH_LINK_CTX, () => ({ sessionId, cwd: effectiveCwd, workspaceId: session?.workspace_id }));
  setContext(READ_ONLY_CTX, () => readOnly);
  setContext(OPEN_CHILD_CTX, () => onopenchild);

  const p = $derived(runtimeViews.projections[sessionId] ?? null);
  const liveSeq = $derived(runtimeViews.liveSeq.get(sessionId) ?? 0);
  const loadError = $derived(runtimeViews.loadError[sessionId] ?? null);
  const staleError = $derived(runtimeViews.staleError[sessionId] ?? null);
  const loadingOlder = $derived(!!runtimeViews.loadingOlder[sessionId]);
  let optimisticMessage = $state.raw<OptimisticMessageState | null>(null);
  const effectiveItems = $derived(p ? withOptimisticItem(p.items, optimisticMessage) : optimisticMessage ? [optimisticMessage.item] : []);
  const rows = $derived(p || optimisticMessage ? timelineRows(effectiveItems, p?.turns ?? []) : []);
  let scroller = $state<HTMLDivElement | null>(null);
  let paneEl = $state<HTMLElement | null>(null);
  let streamEl = $state<HTMLDivElement | null>(null);
  let followRef = $state<ReturnType<typeof RuntimeFollow> | null>(null);
  const readingScope = $derived(conversationScope([baseUrl(), auth.me?.id, session?.workspace_id], paneEl, onswitch ? 'embed' : compact ? 'child' : 'threads'));
  const positionScope = $derived(threadsChrome.reading && focused && paneEl?.closest('.tc-canvas') ? readingScope + ':reading' : readingScope);
  let pendingMinimapTargetId: string | null = null;
  const reading = timelineWindow({
    get sessionId() { return sessionId; },
    get scope() { return positionScope; },
    get rows() { return rows; },
    get scroller() { return scroller; },
    get follow() { return followRef; },
    trim() {
      const task = threadsChrome.subagentTask;
      runtimeViews.trimHistoryToLiveTail(sessionId, task?.sessionId === sessionId ? task.itemId : undefined, positionScope);
    },
  });
  const visibleRows = $derived(reading.visible); runtimeTurnFocus({ get sessionId() { return sessionId; }, get projection() { return p; }, get rows() { return rows; }, get loadingOlder() { return loadingOlder; }, get streamEl() { return streamEl; }, rowChoices: () => runtimeViews.rowChoices(sessionId, readingScope), reveal: (idx) => { followRef?.releaseBottom(); reading.center(idx); }, loadOlder: () => void runtimeViews.loadOlder(sessionId) });
  function expandForMinimap(explicitTargetId?: string): void {
    const targetId = explicitTargetId ?? pendingMinimapTargetId;
    pendingMinimapTargetId = null;
    const target = applyRuntimeRowReveal({ rows, targetId, rowChoices: runtimeViews.rowChoices(sessionId, readingScope), center: (i) => reading.center(i), releaseBottom: () => followRef?.releaseBottom() });
    if (target) void tick().then(() => focusRuntimeTurnElement(streamEl, target));
  }
  const captureMinimapTarget = (e: MouseEvent): void => {
    const id = inferMinimapClickTarget(e.target, p?.items ?? [], p?.turns ?? []);
    if (id) pendingMinimapTargetId = id;
  };
  let prevMsgIds: string[] = [];
  const messageIds = $derived.by(() => (prevMsgIds = collectMessageIds(rows, prevMsgIds)));
  // A run update must not drag the operator to the end of the root chat.
  const showInlineFlow = $derived(isFlowRoot && flowRunState.viewFor(flowRun?.runId) !== 'chat');
  const turn = $derived(p ? latestTurn(p) : null);
  const closed = $derived(session?.status === 'closed');
  const dormant = $derived(session?.status === 'dormant');
  const needsRevive = $derived(closed || (dormant && !isFlowRoot));
  const childThreads = $derived(mapChildThreadSummaries(linkedChildren(runtimeThreads.allChildrenOf(sessionId), sessionId)));
  const waitingChildIds = $derived(waitingChildIdsKey({
    sessionId, session, children: runtimeThreads.childrenOf(sessionId), paneIds: threads.paneIds,
    getSession: (id) => runtimeThreads.get(id), councilOf, hasMcpWaiting: (id) => mcpAsks.waiting(id),
  }));
  const waitingChildren = $derived(waitingChildIds ? waitingChildIds.split(',').flatMap((id) => runtimeThreads.get(id) ?? []) : []);
  const openWaitingChildren = waitingChildViews((id) => runtimeViews.open(id));
  $effect(() => { const ids = waitingChildIds ? waitingChildIds.split(',') : []; untrack(() => openWaitingChildren(ids)); });
  $effect(() => () => openWaitingChildren([]));
  let manualClarificationOrder = $state.raw<string[]>([]);
  const childAttention = $derived(collectChildAttention({
    parentSessionId: sessionId, children: waitingChildren, projections: runtimeViews.projections,
    mcpRowsFor: (childId) => mcpAsks.rows(childId), escalated: session?.status !== 'working', manualClarificationOrder,
  }));
  const approvals = $derived(new Map([
    ...(p ? pendingApprovals(p) : []), ...mcpAsks.rows(sessionId), ...childAttention.approvalsByDockId.values(),
  ].map((a) => [a.requestId, a] as const)));
  // What the composer opens on demand (slash list, a question) loads while idle.
  $effect(() => { const t = setTimeout(() => { StageSlashView.prefetch(); QuestionCardView.prefetch(); }, 1200); return () => clearTimeout(t); });
  // Shared with the details card (sharedAgentTasks): computed once per change.
  const tasks = $derived(sharedAgentTasks(sessionId, p?.items ?? [], backgroundTasks(p, session), { output: p?.output, childThreads }));
  const background = $derived(tasks.running.filter((t) => t.background));
  const sessionError = $derived(deriveSessionError(draft.startError, p));
  const plan = $derived(deriveActivePlan(p, turn));
  const supersededByStep = $derived(derivePlanSupersessionMap(sessionId, plan, p?.items ?? [], p?.turns ?? []));
  const uiAsk = $derived(!!session && !closed && !auth.isImpersonating && session.created_by === auth.me?.id && !!uiControl.promptFor(sessionId));
  // The owner's own sign-in answers a private secret request.
  const secretAsk = $derived(session && !auth.isImpersonating && session.created_by === auth.me?.id ? (secretRequests.bySession[sessionId] ?? null) : null);
  $effect(() => void secretRequests.load());
  // What the agent waits on the person for: answered in the unified attention dock (Agent + Child + MCP).
  const attention = $derived(attentionItems(p?.requests ?? [], secretAsk, mcpAsks.pending(sessionId), childAttention.inputs));
  const composerFolded = $derived((attention.length > 0 || (showInlineFlow && !draft.context.length)) && !draft.text.trim() && !draft.images.length);

  let composerBoxEl = $state<HTMLDivElement | null>(null);
  let composerEl = $state<HTMLTextAreaElement | null>(null);
  let failedSend = $state.raw<FailedSendState | null>(untrack(() => failedSendStore.get(ownerId)));
  const setFailedSend = (next: FailedSendState | null): void => {
    failedSend = next;
    if (typeof failedSendStore !== 'undefined') failedSendStore.set(ownerId, next);
  };
  let queueIndependent = $state(false); let pendingSwitch = $state.raw<PendingSwitchDispatch | null>(null);

  const running = $derived((p ? isRunning(p) : false) || draft.sending || (draft.awaitSeq !== null && (p?.lastSequence ?? 0) < draft.awaitSeq));
  const outcome = $derived.by(() => {
    const o = p && !running ? turnOutcome(p, turn) : null;
    return o?.kind === 'partial' && agentChatId ? null : o;
  });
  const ownTurn = $derived(turn?.origin === 'agent');
  const workingFor = $derived.by(() => {
    if (!running || approvals.size > 0 || !turn?.started_at || (turn.status !== 'running' && turn.status !== 'pending')) return null;
    const start = Date.parse(turn.started_at);
    return Number.isFinite(start) ? formatLiveElapsed(Math.max(0, Math.floor((now() - start) / 1000))) : null;
  });

  const provider = $derived(session ? sessionProviderSlug(session) : '');
  const homeAccountId = $derived(typeof session?.meta?.account_id === 'string' ? session.meta.account_id : '');
  const switchArmed = $derived(hasArmedSwitch(draft, provider, homeAccountId));
  const switchInfo = $derived(switchArmed ? armedSwitchLabel(draft, provider, homeAccountId, (s) => displayProvider(s, auth.meta), (id) => providerAccounts().find((a) => a.id === id)?.label) : null);
  const agentName = $derived(harnessLabel(provider).replace(/ Code$/, ''));

  // A failed turn is ONE block (RuntimeTurnStatus): its error row and the dormant "Agent stopped" line would only repeat it.
  const failedError = $derived(outcome?.kind === 'failed' && p ? turnErrorItem(p.items, turn?.id) : null);
  const lastError = $derived(p?.session?.last_error ? { class: '', message: p.session.last_error } : null);
  const failure = $derived(outcome?.kind === 'failed' ? failureView(failedError?.failure ?? lastError, harnessLabel(provider)) : null);
  const failedQuiet = $derived(!!failure && dormant);
  const pausedLocal = $derived(pausedQueue.forSession(sessionId));
  const hasQueuedPrompts = $derived((p?.queued.length ?? 0) > 0 || pausedLocal.length > 0);
  const queueShown = $derived((background.length > 0 && !closed) || hasQueuedPrompts || (needsRevive && !failedQuiet));
  const accessMode = $derived(accessModeOverride ?? draft.pickedMode ?? session?.access_mode ?? 'approval-required');
  // The access chip hides only for a calm default (Supervised / Auto-accept edits); Full access always shows (threadAccessDefault).
  const defaultAccess = $derived(threadAccessDefault.skipPermissions ? 'full-access' : 'approval-required');
  $effect(() => threadAccessDefault.ensure());
  const pickAccess = (m: RuntimeAccessMode): void => { draft.pickedMode = m; onaccessmodechange?.(m); };
  const nextProvider = $derived(switchInfo?.targetProvider ?? provider);
  const nextAgent = $derived(harnessLabel(nextProvider));
  const caps = $derived(targetCaps(nextProvider, switchArmed, p?.session, session, auth.meta));
  $effect(() => { if (p?.session?.capabilities && confirmsEffort(session?.provider) && !switchArmed && !draft.sending && draft.effort && !caps.efforts?.includes(draft.effort)) draft.effort = null; });
  const canSteer = $derived(!switchArmed && canSteerTurn(!!caps.steer, session?.provider, ownTurn));
  const steeringConflict = $derived(
    running && canSteer && draft.text.trim() && (p?.queued.length ?? 0) > 0
      ? detectSteeringConflicts(sessionId, draft.text, (p?.queued ?? []).map((q) => ({ id: q.id, threadId: sessionId, text: q.text, error: q.error })))
      : null,
  );
  const banners = $derived(buildRuntimeBanners({
    sessionError, uiAsk, queueShown, needsRevive, freshContext: draft.freshContext, switchTo: switchInfo?.targetProvider ?? null, limited: failure?.cause === 'usage_limit' && !closed, readOnly,
    hasQuestions: Boolean(p?.requests.some((r) => r.kind === 'question' && r.status !== 'pending')),
    hasPlan: Boolean(plan), hasSteeringConflict: Boolean(steeringConflict?.hasConflict),
  }));
  const canImages = $derived(caps.images);
  const canFiles = $derived(caps.files);
  const planOn = $derived(draft.plan);
  const delegating = $derived(askTargets.for(ownerId).length > 0);
  const conflict = $derived(switchArmed && draft.freshContext);
  const blocked = $derived(conflict ? 'Switching agents shares recent messages. Cancel the switch to start fresh, or keep the history.'
    : delegating && (switchArmed || draft.freshContext) ? 'Remove the agent mentions or cancel the change to this thread before delegating.'
    : sendBlock(delegating ? 'Delegation' : nextAgent, delegating ? { ...caps, plan: false, files: false } : caps, planOn, draft.images));
  let recovery = $state<ReturnType<typeof RuntimeRecovery>>();
  const ready = $derived(!!p && !agentChat && !readOnly && !running && draft.recovered && !draft.restoringTurn && !draft.reopening && !delegating && !switchArmed && !draft.freshContext);
  const recover = $derived(ready ? () => recovery?.open() : undefined);
  const canPickAccess = $derived(!agentChat && !session?.meta?.read_only && (!accessModeOverride || !!onaccessmodechange));
  /** Only the next fresh send may stop background work, never an automatic retry. */
  let freshStopBg = $state<'' | 'next' | 'tried'>('');

  $effect(() => {
    if (optimisticMessage && p && effectiveItems === p.items) optimisticMessage = null;
  });

  // Auto-reconcile an unknown send outcome if a live event or background replay
  // proves the daemon actually received the prompt.
  $effect(() => {
    const f = failedSend;
    const proj = p;
    if (!f || f.outcome !== 'unknown' || f.reconciled !== 'pending' || !proj) return;
    const result = reconcileUnknownSend(f, proj);
    if (result.status === 'delivered') {
      untrack(() => applyReconciledDelivery(f, result.detail));
    }
  });

  function clearRestoredCopy(f: FailedSendState): void {
    if (f.source !== 'composer') return;
    const sent = { ...f.sent };
    acknowledgeComposer(draft, sent);
    if (sent.text && draft.text.startsWith(sent.text + '\n')) {
      draft.text = draft.text.slice(sent.text.length + 1);
    }
  }

  function applyReconciledDelivery(f: FailedSendState, detail: string): void {
    if (!runtimeDrafts.owns(ownerId, draft)) return;
    if (typeof failedSend !== 'undefined') failedSend = null;
    if (typeof failedSendStore !== 'undefined') failedSendStore.set(ownerId, null);
    clearRestoredCopy(f);
    if (f.usedExternal && typeof onExternalContextConsumed === 'function') {
      const assembled = assembleComposerMessage(f.text, f.sent.context);
      const currentPrompt = typeof transformOutgoingText === 'function' ? transformOutgoingText(assembled, f.sent.fresh_context) : assembled;
      if (currentPrompt === f.finalPrompt) onExternalContextConsumed();
    }
    draft.startError = null;
    draft.flushSave?.();
    if (typeof toasts !== 'undefined' && typeof toasts.info === 'function') {
      toasts.info('Message already delivered', detail);
    }
  }

  async function send(t: string, delivery?: PromptDelivery, sent = snapshotDraft(draft),
    usedExternal = false, source: SendSource = 'direct', originalPrompt?: string,
    submissionId?: string, dependsOn?: readonly string[], switchTransfer?: SwitchTransferPayload): Promise<void> {
    if (!runtimeDrafts.owns(ownerId, draft) || draft.recovered === false) return;
    draft.sending = true;
    const sid = submissionId || (typeof newId === 'function' ? newId() : `sub-${Date.now()}`);
    const pics = sent.images.filter((f) => f.mime.startsWith('image/'));
    const docs = sent.images.filter((f) => !f.mime.startsWith('image/'));
    const build = () => {
      const assembled = assembleComposerMessage(t, sent.context);
      return typeof transformOutgoingText === 'function' ? transformOutgoingText(assembled, sent.fresh_context) : assembled;
    };
    const finalPrompt = originalPrompt ?? (source === 'history' ? t : build());
    const effectiveAccess = (typeof accessModeOverride !== 'undefined' && accessModeOverride) || sent.access_mode;
    const sessionModel = typeof session !== 'undefined' ? session?.model : null;
    const modelOverride = typeof resolvePromptModelOverride === 'function'
      ? resolvePromptModelOverride(sent.model, sessionModel) : sent.model || undefined;
    const proj = typeof p !== 'undefined' ? p : null;
    const baselineUserIds = (proj?.items ?? []).filter((it) => it.type === 'user_message').map((it) => it.id);
    const baselineQueueIds = (proj?.queued ?? []).map((q) => q.id);
    const baselineSeq = proj?.lastSequence ?? 0;
    try {
      const resp = await runtimeThreads.prompt(ownerId, {
          text: finalPrompt,
          submission_id: sid,
          ...(dependsOn !== undefined ? { depends_on: [...dependsOn] } : {}),
          ...(sent.plan ? { plan: true } : {}),
          ...(modelOverride !== undefined ? { model: modelOverride } : {}),
          ...(sent.effort != null ? { effort: sent.effort } : {}),
          ...(pics.length ? { images: pics.map(({ name, mime, data_base64 }) => ({ ...(name ? { name } : {}), mime, data_base64 })) } : {}),
          ...(docs.length ? { files: docs } : {}),
          ...(effectiveAccess ? { access_mode: effectiveAccess } : {}),
          ...(sent.fresh_context ? { fresh_context: true, ...(typeof freshStopBg !== 'undefined' && freshStopBg === 'next' ? { stop_background: true } : {}) } : {}),
          ...(typeof switchPromptFields === 'function' ? switchPromptFields(sent, typeof provider === 'string' ? provider : '', typeof homeAccountId === 'string' ? homeAccountId : '') : {}),
          ...(switchTransfer ?? {}),
          ...(delivery ? { delivery } : {}),
      }, sent.images);
      if (resp.queued_id && dependsOn !== undefined && typeof pausedQueue !== 'undefined') pausedQueue.setDependencies(ownerId, resp.queued_id, dependsOn);
      draft.awaitSeq = resp.queued_id ? null : resp.sequence;
      if (delivery === 'steer' && resp.queued_id) toasts.info('Queued instead', 'The agent couldn’t take it mid-turn; it goes when this turn ends.');
      if (resp.queued_id && typeof optimisticMessage !== 'undefined') optimisticMessage = null;
      if (!runtimeDrafts.owns(ownerId, draft)) return;
      if (source !== 'history' && sent.context.some(c => c.id.startsWith('notes:'))) reviewNotes.accepted(ownerId, sent.context);
      if (typeof reviewClarifications !== 'undefined') reviewClarifications.markSubmittedFromPrompt(ownerId, { promptText: finalPrompt, baselineTurnIds: (proj?.turns ?? []).map((tr) => tr.id) });
      if (source !== 'history') acknowledgeComposer(draft, sent);
      // The session now owns these picks. Retaining them on the draft
      // masks a refusal or reset, and silently replays it on every turn.
      if (source !== 'history' && !draft.provider && draft.accountId == null) {
        if (draft.model === sent.model) draft.model = undefined;
        if (draft.effort === sent.effort) draft.effort = null;
        if (draft.pickedMode === sent.access_mode) draft.pickedMode = null;
      }
      if (usedExternal && typeof onExternalContextConsumed === 'function' && build() === finalPrompt) onExternalContextConsumed();
      draft.flushSave();
      draft.startError = null;
      const curFailed = typeof failedSendStore !== 'undefined' ? failedSendStore.get(ownerId) : (typeof failedSend !== 'undefined' ? failedSend : null);
      if (curFailed && (curFailed.outcome !== 'unknown' || curFailed.submissionId === sid)) {
        if (typeof failedSend !== 'undefined') failedSend = null;
        if (typeof failedSendStore !== 'undefined') failedSendStore.set(ownerId, null);
      }
      if (typeof freshStopBg !== 'undefined') freshStopBg = '';
    } catch (e) {
      if (typeof optimisticMessage !== 'undefined') optimisticMessage = null;
      if (!runtimeDrafts.owns(ownerId, draft)) return;
      if (source === 'composer' && typeof restoreOptimisticDraft === 'function') restoreOptimisticDraft(draft, sent);
      const isInlineRefusal = e instanceof ApiError && (e.status === 400 || e.status === 409 || e.status === 413 || e.status === 415 || e.status === 422);
      const reason = isInlineRefusal
        ? (typeof sendRefusal === 'function' ? sendRefusal(e.status, e.message) : e.message)
        : (typeof loadErrorText === 'function' ? loadErrorText(e) : String(e));
      const classified = typeof classifySendFailure === 'function'
        ? classifySendFailure(e, reason)
        : { kind: (isInlineRefusal || (typeof (e as { status?: unknown })?.status === 'number' && (e as { status: number }).status >= 400 && (e as { status: number }).status < 500 && (e as { status: number }).status !== 408) ? 'refused' : 'unknown') as SendFailureKind, reason };
      const replacementPlan = e instanceof ApiError && typeof buildRefusalPlanForSend === 'function'
        ? buildRefusalPlanForSend({ threadId: ownerId, submissionId: sid, sent, errorStatus: e.status, errorMessage: reason })
        : null;
      const nextFailed: FailedSendState = {
        submissionId: sid,
        payloadFingerprint: typeof submissionPayloadFingerprint === 'function' ? submissionPayloadFingerprint(sent, finalPrompt) : finalPrompt,
        text: t, delivery, sent, usedExternal, finalPrompt, source, restored: draft.text,
        outcome: classified.kind, reason: classified.reason, reconciled: 'pending',
        baselineUserIds, baselineQueueIds, baselineSeq, replacementPlan,
      };
      if (typeof failedSend !== 'undefined') failedSend = nextFailed;
      if (typeof failedSendStore !== 'undefined') failedSendStore.set(ownerId, nextFailed);
      draft.startError = typeof sendFailureMessage === 'function'
        ? sendFailureMessage(classified.kind, classified.reason, 'pending')
        : classified.reason;
      if (!isInlineRefusal) {
        toastError(classified.kind === 'unknown' ? 'Couldn’t confirm message delivery' : 'Couldn’t send message', e);
      }
    } finally {
      draft.sending = false;
      if (typeof freshStopBg !== 'undefined' && freshStopBg === 'next') freshStopBg = 'tried';
    }
  }

  async function resendHistory(t: string, atts?: readonly MessageAttachment[]): Promise<void> {
    if (draft.sending || draft.restoringTurn || draft.reopening || draft.recovered === false || !runtimeDrafts.owns(ownerId, draft)) return;
    draft.sending = true;
    try {
      const sent = await buildFailedTurnResendDraft({ sessionId, draft, text: t, attachments: atts, plan: turn?.input?.plan });
      if (!runtimeDrafts.owns(ownerId, draft) || !(await reopen())) return;
      await send(t, undefined, sent, false, 'history');
    } catch (e) { toastError('Couldn’t resend message', e); }
    finally { draft.sending = false; }
  }

  function canReconcile(f: FailedSendState | null): boolean { return !!f && f.outcome === 'unknown' && f.reconciled !== 'not_found'; }
  async function reconcileSend(): Promise<void> {
    if (typeof reconcileStoredFailedSend === 'function' && typeof failedSendStore !== 'undefined') {
      await reconcileStoredFailedSend({
        ownerId, stillOwned: () => runtimeDrafts.owns(ownerId, draft), setStartError: (msg) => { draft.startError = msg; },
        refreshProjection: () => runtimeViews.refreshNow(ownerId), checkReceipt: (sid) => checkSubmissionStatus(ownerId, sid),
        onDelivered: (f, detail) => applyReconciledDelivery(f, detail),
      });
      failedSend = failedSendStore.get(ownerId);
      return;
    }
    const f = typeof failedSend !== 'undefined' ? failedSend : null;
    if (!f || f.outcome !== 'unknown' || f.reconciled === 'checking' || !runtimeDrafts.owns(ownerId, draft)) return;
    failedSend = { ...f, reconciled: 'checking' };
    draft.startError = typeof sendFailureMessage === 'function' ? sendFailureMessage('unknown', f.reason, 'checking') : 'Checking whether your message reached the thread…';
    try {
      const [fresh, receipt] = await Promise.all([
        typeof runtimeViews !== 'undefined' && typeof runtimeViews.refreshNow === 'function' ? runtimeViews.refreshNow(ownerId).catch(() => null) : Promise.resolve(typeof p !== 'undefined' ? p : null),
        typeof checkSubmissionStatus === 'function' && f.submissionId ? checkSubmissionStatus(ownerId, f.submissionId).catch(() => null) : Promise.resolve(null),
      ]);
      if (!runtimeDrafts.owns(ownerId, draft) || failedSend?.submissionId !== f.submissionId) return;
      if (!fresh && !receipt) { failedSend = { ...f, reconciled: 'pending' }; draft.startError = 'Still couldn’t reach the daemon to confirm delivery. Try checking again once connected.'; return; }
      const res = typeof reconcileUnknownSend === 'function' ? reconcileUnknownSend(f, fresh, receipt) : { status: 'pending' as const, detail: 'Still awaiting authoritative confirmation.' };
      if (res.status === 'delivered') applyReconciledDelivery(f, res.detail);
      else if (res.status === 'not_found') { failedSend = { ...f, reconciled: 'not_found' }; draft.startError = typeof sendFailureMessage === 'function' ? sendFailureMessage('unknown', f.reason, 'not_found') : `Checked the thread — your message wasn’t delivered (${f.reason}). Safe to send again.`; }
      else { failedSend = { ...f, reconciled: 'pending' }; draft.startError = res.detail; }
    } catch {
      if (!runtimeDrafts.owns(ownerId, draft)) return;
      failedSend = { ...f, reconciled: 'pending' }; draft.startError = 'Still couldn’t reach the daemon to confirm delivery. Try checking again once connected.';
    }
  }
  const refusalHandlers = createAttachmentRefusalHandlers({
    ownerId, getFailed: () => failedSendStore.get(ownerId), setFailed: setFailedSend,
    setDraftImages: (files) => { draft.images = files; }, isSending: () => draft.sending,
    acknowledgeComposerDraft: (sent) => acknowledgeComposer(draft, sent),
    resend: (f, sent) => void send(f.text, f.delivery, sent, f.usedExternal, f.source, f.finalPrompt, f.submissionId),
  });

  function canResend(f: NonNullable<typeof failedSend>): boolean {
    if (f.outcome === 'unknown' && f.reconciled !== 'not_found') return false;
    if (!canRetryDraft(draft, f)) return false;
    if (f.source !== 'composer') return true;
    const text = assembleComposerMessage(f.text, f.sent.context);
    return (transformOutgoingText?.(text, f.sent.fresh_context) ?? text) === f.finalPrompt;
  }
  function resend(): void {
    const f = failedSend;
    if (!f || draft.sending || draft.pendingAttachments || draft.restoringTurn || draft.reopening ||
        !runtimeDrafts.owns(ownerId, draft) || draft.recovered === false || !canResend(f)) return;
    failedSend = null;
    if (typeof failedSendStore !== 'undefined') failedSendStore.set(ownerId, null);
    const sent = { ...f.sent }, source = f.source;
    if (source === 'composer') {
      acknowledgeComposer(draft, sent);
      if (sent.text && draft.text.startsWith(sent.text + '\n')) draft.text = draft.text.slice(sent.text.length + 1);
    }
    void send(f.text, f.delivery, sent, f.usedExternal, source, f.finalPrompt, f.submissionId);
  }

  async function reopen(): Promise<boolean> {
    if (!needsRevive || draft.reopening) return !needsRevive;
    draft.reopening = true;
    const ok = await runtimeThreads.reopen(ownerId).then(
      () => { draft.startError = null; return true; },
      (e: unknown) => { draft.startError = e instanceof Error ? e.message : 'Couldn’t revive the thread. Try again.'; return false; },
    );
    draft.reopening = false;
    return ok;
  }

  let footerRef = $state<ReturnType<typeof RuntimeComposerFooter>>();
  let workspacePicker = $state<ReturnType<typeof RuntimeContextChips>>();
  function submit(chosen?: PromptDelivery, opts?: { independent?: boolean }): void {
    let t = draft.text.trim();
    const extCtx = typeof hasExternalContext !== 'undefined' && Boolean(hasExternalContext);
    if ((!t && !draft.images.length && !draft.context.length && !extCtx) || draft.pendingAttachments || draft.restoringTurn || draft.reopening || draft.sending || draft.recovered === false) return;
    if (typeof workspacePicker !== 'undefined' && workspacePicker?.choose(draft.text)) return;
    const intent = parseInteractiveSlashInput(t);
    if (intent?.kind === 'send-prompt') t = intent.prompt;
    else if (!agentChat && intent?.kind === 'set-mode' && (intent.mode === 'plan' || /^\/code(?:\s|$)/i.test(t))) {
      draft.plan = intent.mode === 'plan';
      draft.text = t = intent.prompt ?? '';
      if (!t) return;
    } else if (canPickAccess && (intent?.kind === 'open-mode-picker' || intent?.kind === 'set-mode')) {
      draft.text = '';
      footerRef?.chooseAccess();
      return;
    } else if (intent && ['open-model-picker', 'open-effort-picker', 'set-model', 'set-effort'].includes(intent.kind) && footerRef) {
      void footerRef.command(intent);
      return;
    } else if (intent && runViewSlash(intent, sessionId, hostCommands)) {
      draft.text = '';
      return;
    }
    if (blocked) return;
    const pendingUnknown = typeof failedSendStore !== 'undefined' ? (failedSendStore.get(ownerId) ?? (typeof failedSend !== 'undefined' ? failedSend : null)) : (typeof failedSend !== 'undefined' ? failedSend : null);
    if (pendingUnknown?.outcome === 'unknown' && pendingUnknown.reconciled !== 'not_found') {
      const decision = typeof evaluatePendingUnknownSubmit === 'function'
        ? evaluatePendingUnknownSubmit(pendingUnknown, draft)
        : 'block_and_reconcile';
      if (decision === 'block_and_reconcile') {
        if (typeof reconcileSend === 'function') void reconcileSend();
        return;
      }
    }
    if (!t && extCtx) t = 'Inspect the attached context and propose improvements.';
    if (pendingUnknown && pendingUnknown.outcome !== 'unknown') {
      if (typeof failedSend !== 'undefined') failedSend = null;
      if (typeof failedSendStore !== 'undefined') failedSendStore.set(ownerId, null);
    }
    const assembled = assembleComposerMessage(t, draft.context);
    const freshContext = draft.freshContext;
    const build = () => typeof transformOutgoingText === 'function' ? transformOutgoingText(assembled, freshContext) : assembled;
    const finalPrompt = build();
    if (askTargets.for(ownerId).length) {
      const effectiveAccess = (typeof accessModeOverride !== 'undefined' && accessModeOverride) || draft.pickedMode;
      const submitted = draft.context;
      return void askFromComposer(ownerId, draft, finalPrompt, effectiveAccess, () => { if (submitted.some(c => c.id.startsWith('notes:'))) reviewNotes.accepted(ownerId, submitted); if (extCtx && build() === finalPrompt) onExternalContextConsumed?.(); });
    }
    const submitted = snapshotDraft(draft);
    let reuseSubmissionId: string | undefined;
    if (pendingUnknown && pendingUnknown.outcome === 'unknown' && pendingUnknown.reconciled === 'not_found') {
      const canReuse = typeof canReuseFailedSubmissionId === 'function'
        ? canReuseFailedSubmissionId(pendingUnknown, submitted, finalPrompt)
        : (draft.text.trim() === pendingUnknown.restored.trim() && submitted.images.length === pendingUnknown.sent.images.length);
      if (canReuse) reuseSubmissionId = pendingUnknown.submissionId;
      if (typeof failedSend !== 'undefined') failedSend = null;
      if (typeof failedSendStore !== 'undefined') failedSendStore.set(ownerId, null);
    }
    const independent = Boolean(opts?.independent ?? (typeof queueIndependent === 'boolean' ? queueIndependent : false));
    if (typeof queueIndependent === 'boolean' && queueIndependent) queueIndependent = false;
    // A provider or account switch is a fresh start on another target: never queued.
    const sw = typeof switchPromptFields === 'function' ? switchPromptFields(submitted, typeof provider === 'string' ? provider : '', typeof homeAccountId === 'string' ? homeAccountId : '') : {};
    if ((!!sw.provider || sw.account_id !== undefined) && typeof pendingSwitch !== 'undefined') {
      const sessionModel = typeof session !== 'undefined' ? session?.model : null;
      const modelOverride = typeof resolvePromptModelOverride === 'function' ? resolvePromptModelOverride(submitted.model, sessionModel) : submitted.model || undefined;
      pendingSwitch = { text: t, submitted, usedExternal: extCtx, finalPrompt, reuseSubmissionId, provider: sw.provider, accountId: sw.account_id, model: modelOverride, effort: submitted.effort ?? null };
      return;
    }
    const fresh = submitted.fresh_context || !!sw.provider || sw.account_id !== undefined;
    const delivery: PromptDelivery | undefined = !fresh ? (chosen ?? 'queue') : undefined;
    const failedRequired =
      !independent && delivery === 'queue' && typeof pausedQueue !== 'undefined' && typeof firstFailedRequiredPrompt === 'function' && typeof p !== 'undefined' && p
        ? firstFailedRequiredPrompt(p.queued)
        : null;
    if (failedRequired) {
      const effectiveAccess = (typeof accessModeOverride !== 'undefined' && accessModeOverride) || submitted.access_mode;
      const sessionModel = typeof session !== 'undefined' ? session?.model : null;
      const modelOverride = typeof resolvePromptModelOverride === 'function'
        ? resolvePromptModelOverride(submitted.model, sessionModel) : submitted.model || undefined;
      pausedQueue.enqueue(ownerId, {
        text: finalPrompt, draftText: t, attachments: submitted.images, pausedBy: failedRequired, dependsOn: [failedRequired.id],
        settings: { ...(modelOverride !== undefined ? { model: modelOverride } : {}), ...(submitted.effort != null ? { effort: submitted.effort } : {}), ...(effectiveAccess ? { access_mode: effectiveAccess } : {}), ...(submitted.plan ? { plan: true } : {}) },
      });
      acknowledgeComposer(draft, submitted);
      if (extCtx && typeof onExternalContextConsumed === 'function' && build() === finalPrompt) onExternalContextConsumed();
      if (typeof composerEl !== 'undefined' && composerEl) composerEl.style.height = '';
      draft.flushSave?.();
      if (typeof toasts !== 'undefined' && typeof toasts.info === 'function') {
        toasts.info('Prompt paused behind failed message', `Resolve #${failedRequired.index} or click Resume in the queue bar to run it.`);
      }
      return;
    }
    const lastQueuedPrereq = !independent && delivery === 'queue' && typeof p !== 'undefined' && p?.queued?.length
      ? [...p.queued].reverse().find((q) => (typeof isRequiredQueuedPrompt === 'function' ? isRequiredQueuedPrompt(q) : true))?.id
      : undefined;
    const dependsOn = independent && delivery === 'queue' ? [] : lastQueuedPrereq ? [lastQueuedPrereq] : undefined;
    acknowledgeComposer(draft, submitted);
    if (typeof isFlowRoot !== 'undefined' && isFlowRoot && flowRun) flowRunState.show(flowRun.runId, 'chat');
    if (typeof composerEl !== 'undefined' && composerEl) composerEl.style.height = '';
    if (!running && !fresh && typeof buildOptimisticUserMessage === 'function') {
      const lastOrd = typeof p !== 'undefined' && p && p.items.length > 0 ? p.items[p.items.length - 1].ordinal : 0;
      optimisticMessage = buildOptimisticUserMessage(finalPrompt, lastOrd, submitted.images);
    }
    const mustReopenFirst = (typeof closed === 'boolean' ? closed : needsRevive) && !fresh;
    if (mustReopenFirst) {
      void reopen().then((ok) => {
        if (ok) return send(t, delivery, submitted, extCtx, 'composer', finalPrompt, reuseSubmissionId, dependsOn);
        if (typeof optimisticMessage !== 'undefined') optimisticMessage = null;
        if (typeof restoreOptimisticDraft === 'function' && runtimeDrafts.owns(ownerId, draft)) restoreOptimisticDraft(draft, submitted);
      });
    } else {
      void send(t, delivery, submitted, extCtx, 'composer', finalPrompt, reuseSubmissionId, dependsOn);
    }
  }

  const NO_COMMANDS: never[] = [];
  const SLASH = $derived(availableSlash(runtimeModeCommands(INTERACTIVE_SLASH_COMMANDS, !!caps.plan, canPickAccess), hostCommands, !agentChat, !!caps.efforts?.length, !agentChat));
  const popId = $props.id();
  let cmdIdx = $state(0);
  let cmdDismissed = $state(false);
  const hasDraftText = $derived(draft.text.trim().length > 0);
  const canSendOrQueue = $derived(hasDraftText || draft.images.length > 0 || draft.context.length > 0 || hasExternalContext);
  const composerStateArg = $derived({ key: `rt:${runtimeDrafts.epoch}:${readingScope}:${ownerId}`, hasText: draft.text.length > 0 });
  // Otto's view commands, then the agent's own (`commands.updated`, hostCommands.ts).
  const suggestions = $derived(cmdDismissed ? [] : slashSuggestions(draft.text, SLASH, switchArmed ? NO_COMMANDS : p?.commands ?? NO_COMMANDS, agentName, hostCommands));
  $effect(() => { void suggestions.length; if (untrack(() => cmdIdx) !== 0) cmdIdx = 0; });
  $effect(() => { void draft.text; if (untrack(() => cmdDismissed)) cmdDismissed = false; });

  function acceptCmd(c: ComposerSlashCommand): void {
    if (c.source !== 'agent' && isImmediateSlashCommand(c.name)) { draft.text = `/${c.name}`; submit(); }
    else { draft.text = `/${c.name} `; cmdDismissed = true; composerEl?.focus(); }
  }

  /** While a turn runs: the person's mid-turn delivery, or (`alt`, ⌘↵) the other one (composerSend.ts). */
  function midTurn(alt: boolean): PromptDelivery | undefined {
    if (!running || draft.freshContext || (typeof switchArmed === 'boolean' ? switchArmed : Boolean(draft.provider || draft.accountId != null))) return undefined;
    const d = midTurnDelivery(threadPrefs.midTurn, alt, canSteer);
    if (d.refused && alt) toasts.info(`${agentName} can’t take a message mid-turn`, 'Queued — it goes when this turn ends.');
    return d.delivery;
  }

  async function stop(): Promise<void> {
    if (draft.stopping) return;
    draft.stopping = true;
    try { await interruptTurn(ownerId); } catch (e) { toastError('Couldn’t stop the turn', e); } finally { draft.stopping = false; }
  }

  const respond = (requestId: string, decision: ApprovalDecision): Promise<void> => {
    const child = parseChildAttentionId(requestId);
    const tid = child ? child.childId : ownerId, rawId = child ? child.rawRequestId : requestId;
    return mcpAsks.respond(rawId, decision, () => runtimeThreads.respond(tid, rawId, decision)).catch((e: unknown) => void toastError('Couldn’t answer the approval', e));
  };

  let askEl = $state<{ onKey: (e: KeyboardEvent) => boolean } | null>(null);
  let mentionAria = $state<{ listId: string | null; activeId: string | null }>({ listId: null, activeId: null });
  let emojiEl = $state<{ onKey: (e: KeyboardEvent) => boolean; openPicker: () => Promise<void> } | null>(null);
  let emojiAria = $state<{ listId: string | null; activeId: string | null }>({ listId: null, activeId: null });
  let dockEl = $state<{ onKey: (e: KeyboardEvent, composerEmpty: boolean) => boolean } | null>(null);
  const escState = { lastEscAt: -Infinity };
  const history: HistoryState = { at: null, shown: '' }; // ↑ / ↓ sent prompts (promptHistory.ts)
  function onKeydown(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229 || askEl?.onKey(e) || emojiEl?.onKey(e)) return;
    if (caps.plan && !suggestions.length && isPlanToggleKey(e)) return void (e.preventDefault(), (draft.plan = !planOn));
    if (handleSlashMenuKey(e, suggestions, cmdIdx, (i) => (cmdIdx = i), () => (cmdDismissed = true), acceptCmd)) return;
    if (dockEl?.onKey(e, !canSendOrQueue)) return;
    if (!ui.overlayOpen && composerStopKey(e, { running, composerEmpty: !canSendOrQueue, now: performance.now() }, escState)) {
      e.preventDefault();
      e.stopPropagation();
      return void stop();
    }
    const recalled = e.key.startsWith('Arrow') ? recallPrompt(e, e.currentTarget as HTMLTextAreaElement, () => sentPrompts(p?.items ?? []), history) : null;
    if (recalled !== null) {
      e.preventDefault();
      draft.text = recalled;
      return void tick().then(() => composerEl?.setSelectionRange(recalled.length, recalled.length));
    }
    if (enterSends(e)) {
      e.preventDefault();
      submit(midTurn(isAltSend(e, isMacPlatform(), isTouchFirst())));
    }
  }

  const focusComposer = (): void => { composerEl?.focus({ preventScroll: true }); };
  const restore = (text: string, attachments?: readonly MessageAttachment[], plan = !!turn?.input?.plan): void => {
    void restoreFailedTurnToDraft({ sessionId, draft, text, attachments, plan, transformText: transformRestoredQueuedText, focusComposer });
  };
  /** ⌘. stops the turn; ⌘↓ jumps to the latest message from anywhere in this pane. */
  function onWindowKey(e: KeyboardEvent): void {
    const pane = paneEl;
    const here = isPageActive() && !!pane && (pane.contains(document.activeElement) || (focused && document.activeElement === document.body));
    if (!here || ui.overlayOpen || e.isComposing || e.keyCode === 229) return;
    if (e.altKey && !e.metaKey && !e.ctrlKey && !e.shiftKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
      const id = inferMinimapKeyTarget(pane, e.key, p?.items ?? [], p?.turns ?? []);
      if (id) pendingMinimapTargetId = id;
    }
    if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key === 'ArrowDown' && !(e.target instanceof HTMLTextAreaElement || e.target instanceof HTMLInputElement)) {
      e.preventDefault(); reading.returnToLiveTail(); return;
    }
    if (!readOnly && running && isStopChord(e)) { e.preventDefault(); void stop(); }
  }
  const jumpTo = (requestId: string): void => showRequest(scroller, rows, requestId, (idx) => {
    followRef?.releaseBottom();
    reading.center(idx);
  });
  let compactDestroyed = false;
  $effect(() => () => { compactDestroyed = true; });
  function handleCompact(cmd: string): void {
    const targetSession = sessionId;
    if (draft.text.trim()) {
      void confirmer.ask(`Your composer already has text. Replace it with /${cmd}?`, { title: 'Replace unsent draft?', confirmLabel: 'Replace draft' }).then((ok) => {
        if (ok && !(typeof compactDestroyed === 'boolean' && compactDestroyed) && sessionId === targetSession) { draft.text = `/${cmd}`; focusComposer(); }
      });
      return;
    }
    draft.text = `/${cmd}`; focusComposer();
  }

  $effect(() => {
    const el = composerEl;
    if (isPageActive() && focused && el) untrack(() => {
      if (ctxMenu.open || ui.overlayOpen) return;
      // A phone returning to a saved paragraph should not raise the keyboard.
      if (isTouchFirst() && runtimeViews.getSavedScrollState(sessionId, positionScope)?.anchor) return;
      el.focus({ preventScroll: true });
    });
  });
</script>

<svelte:window onkeydowncapture={onWindowKey} onclickcapture={captureMinimapTarget} />
<section class="rt runtime-conversation" class:compact bind:this={paneEl} aria-label="Conversation" data-testid="runtime-thread-{sessionId}" use:fileDrop={{ box: () => composerBoxEl, onfiles: (f) => { if (!readOnly) void addFiles(ownerId, draft, f, caps, nextAgent); } }}>
  {#if p?.thread?.goal}
    <RuntimeGoal goal={p.thread.goal} provider={agentName} {plan} waiting={attentionPillText(attention)} />
  {/if}
  {#if onswitch}<RuntimeLinkedThreads {sessionId} {onswitch} />{/if}
  <RuntimeThreadStream
    {sessionId} workspaceId={session?.workspace_id} {readingScope} {positionScope}
    projection={p} {rows} {visibleRows} windowStart={reading.start} windowEnd={reading.end}
    newerCount={reading.newer} {loadError} {staleError} {loadingOlder}
    {isFlowRoot} {isFlowSession} {showInlineFlow} showTimeline={!showInlineFlow || !flowRun || approvals.size > 0} {agentName} {agentChatId} cwd={effectiveCwd}
    hideItemId={failedError?.id ?? null} {closed} {readOnly} {workingFor} {ownTurn}
    background={flowRunState.footerTasks(background, showInlineFlow ? flowRun : null, runtimeThreads)} {outcome} {failure} {failedQuiet} reopening={draft.reopening}
    statusDisabled={closed || readOnly || draft.recovered === false || draft.reopening || !!draft.restoringTurn}
    {liveSeq} {messageIds} needsText={attentionPillText(attention)}
    bind:holdFrom={reading.holdFrom} flowStoryView={FlowStoryView}
    bind:scroller bind:streamEl bind:followRef
    onrespond={respond}
    onedituser={closed || readOnly ? undefined : (m) => restore(m.text, m.attachments, !!p?.turns.find(t => t.id === m.turn_id)?.input?.plan)}
    {onopenpath} onopendiff={hostCommands?.openDiff ? (path) => hostCommands.openDiff!(sessionId, path) : undefined}
    {formatAssistantText} {assistantFooter}
    onprepended={reading.prepended} onshowearlier={reading.showEarlierWindow} onjumptostart={reading.jumpToStartWindow}
    onshownewer={reading.showNewerWindow} onlatest={reading.returnToLiveTail}
    onrevive={() => void reopen()} onedit={restore} onrecover={recover}
    onresend={switchArmed || draft.freshContext || delegating || blocked ? undefined : resendHistory}
  />
  {#if !showInlineFlow && MinimapView.component}<MinimapView.component {sessionId} {focused} items={p?.items ?? []} turns={p?.turns ?? []} {messageIds} {scroller} {paneEl} onexpand={expandForMinimap} />{/if}
  <RuntimeStreamTools root={streamEl} {rows} rowCap={visibleRows.length} reveal={reading.revealSearchHit} bind:text={draft.text} composer={composerEl} />

  <RuntimeRecovery bind:this={recovery} {sessionId} {draft} projection={p} agent={agentName} {ready}
    onrestore={failure && (outcome?.retryText || outcome?.retryAttachments?.length) ? () => restore(outcome?.retryText ?? '', outcome?.retryAttachments) : undefined}
    onprepared={() => { setFailedSend(null); focusComposer(); }} />
  {#if pendingSwitch}<RuntimeSwitchConfirmModal {sessionId} pending={pendingSwitch} turnOptions={collectSwitchableTurns(p?.items ?? [], p?.turns ?? [])} oncancel={() => { pendingSwitch = null; focusComposer(); }} onconfirm={(tr) => { const ps = pendingSwitch!; pendingSwitch = null; acknowledgeComposer(draft, ps.submitted); if (composerEl) composerEl.style.height = ''; void send(ps.text, undefined, ps.submitted, ps.usedExternal, 'composer', ps.finalPrompt, ps.reuseSubmissionId, undefined, tr); }} />{/if}
  <div class="rt-dock">
    <RuntimeThreadBanners
      {sessionId} {provider} {agentName} {banners} projection={p} {draft} {plan} {turn} {failure} {outcome}
      {sessionError} {failedSend} {steeringConflict} {supersededByStep} onjumpsupersession={(s) => expandForMinimap(s.supersededByEditId)}
      replacementPlan={failedSend?.replacementPlan ?? null} onreplaceattachment={(id, file) => void refusalHandlers.replace(id, file)} onremoveattachment={refusalHandlers.remove} onresendplan={refusalHandlers.resendPlan}
      {background} {freshStopBg} {running} {canSteer} {closed} {dormant}
      {isFlowRoot} {failedQuiet} waiting={attention.length > 0} {switchInfo} runtimeQuestions={RuntimeQuestions}
      onrecover={recover}
      onreconcile={!readOnly && failedSend && canReconcile(failedSend) && !draft.sending && !draft.reopening ? () => void reconcileSend() : undefined}
      onretry={readOnly || blocked || draft.sending || draft.reopening || draft.pendingAttachments || draft.restoringTurn ? undefined
        : failedSend ? !switchArmed && !draft.freshContext && !delegating && canResend(failedSend) ? resend : undefined
        : draft.startError && canSendOrQueue ? () => submit() : undefined}
      onstopfresh={() => { freshStopBg = 'next'; submit(); }}
      onfocuscomposer={focusComposer}
      onshowtasks={hostCommands?.showTasks ? () => hostCommands.showTasks!(sessionId) : undefined}
      onreopen={() => void reopen()}
      oneditqueued={(text, restoredAtts, editedSessionId, settings) => restorePoppedQueuedMessageToDraft({
        activeSessionId: sessionId, editedSessionId, text, restoredAtts, settings, transformText: transformRestoredQueuedText, focusComposer })}
      oncancelnext={(key) => { if (key === 'switch') armSwitch(draft, provider, provider, { homeAccountId, toAccountId: homeAccountId }); else draft.freshContext = false; focusComposer(); }}
    />

    {#if attention.length > 0}
      <RuntimeAttentionDock bind:this={dockEl} {sessionId} cwd={session?.cwd} items={attention} requests={p?.requests ?? []} {approvals} childQuestions={childAttention.questionsByDockId} secret={secretAsk} agent={agentName} onrespond={respond} onanswered={focusComposer} onjump={jumpTo} />
    {/if}
    <RuntimeChildApprovals {sessionId} onanswered={focusComposer} dockHandlesApprovals={attention.length > 0} bind:manualPriorityOrder={manualClarificationOrder} />
    {#if p && session && !closed}<RuntimeMcpChanged {sessionId} workspaceId={session?.workspace_id} idle={!running} />{/if}
    {#if composerTopSlot}{@render composerTopSlot({ focusComposer })}{/if}
    {#if !readOnly}<RuntimePinnedRef {sessionId} draftText={draft.text} oninsert={(nextText) => { draft.text = nextText; focusComposer(); }} onjump={jumpTo} />{/if}

    {#if !readOnly}
      <RuntimeComposerBox
        {sessionId} {ownerId} {provider} {session} {draft} agentChat={!!agentChat} {agentName} {nextAgent}
        {effectiveCwd} {closed} {running} {canSteer} {canImages} {canFiles} {canPickAccess}
        {canSendOrQueue} {planOn} {delegating} {switchArmed} {conflict} {blocked} waiting={attention.length > 0}
        {composerFolded} {accessMode} {defaultAccess} {accessModeOverride} {caps}
        hasQueued={hasQueuedPrompts} {queueIndependent} onToggleIndependent={() => (queueIndependent = !queueIndependent)}
        action={primaryAction({ running, canSend: canSendOrQueue || draft.sending, pref: threadPrefs.midTurn, canSteer })}
        {popId} {suggestions} {cmdIdx}
        placeholder={showInlineFlow && !closed && !approvals.size && !running ? 'Message the root thread' : composerPlaceholderText(closed, approvals, running, agentChat, planOn, threadPrefs.midTurn === 'steer' && canSteer)}
        {composerStateArg} {composerFootLeadSlot} {contextItems} {testIds}
        bind:composerBoxEl bind:composerEl bind:workspacePicker bind:askEl bind:emojiEl bind:footerRef
        bind:mentionAria bind:emojiAria
        onacceptcmd={acceptCmd} onhovercmd={(i) => (cmdIdx = i)} onkeydown={onKeydown}
        onrecover={recover} onfiles={(f) => void addFiles(ownerId, draft, f, caps, nextAgent)}
        onplan={(on) => (draft.plan = on)} onaccess={pickAccess} onfocuscomposer={focusComposer}
        oncompact={handleCompact} onstop={() => void stop()}
        onsend={() => submit(midTurn(false))} onalt={() => submit(midTurn(true))}
      />
    {/if}
  </div>
</section>

<style>
  .rt { display: flex; flex-direction: column; min-block-size: 0; block-size: 100%; min-inline-size: 0; container-type: size; position: relative; background: var(--bg); }
  .rt-dock { inline-size: 100%; max-inline-size: calc(var(--read-col) + 2 * var(--sp-6)); margin-inline: auto; padding-inline: var(--sp-6); display: flex; flex-direction: column; gap: 6px; padding-block: 0 12px; }
  .rt.compact .rt-dock { padding-inline: 8px; padding-block-end: 8px; }
  @container (max-block-size: 420px) { .rt-dock { padding-block-end: var(--sp-2); } }
  @media (max-width: 640px) { .rt-dock { padding-inline: 10px; } }
</style>
