<script lang="ts">
  import type { RuntimeThreadProps } from './runtimeComposerProps';
  // Structured agent runtime thread view shared between Threads and IDE Agent dock.
  import { conversationScope } from '../../../lib/conversationPosition';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { backgroundTasks } from './backgroundTasks';
  import { setContext, tick, untrack } from 'svelte'; import { usePageActive } from '../../../lib/pageActive.svelte'; const isPageActive = usePageActive();
  import { CONV_CTX } from '../../agents/conversation/context'; // ui-guards: allow — shared conversation link context
  import { githubRepoUrl } from '../../agents/conversation/chatMarkdown'; // ui-guards: allow — shared conversation link resolver
  import { flowRunState } from '../../factory/flows/flowRunState.svelte';
  import { threadRepos } from '../threadRepos.svelte';
  import { threadsChrome } from '../threadsChrome.svelte';
  import RuntimeRecovery from './RuntimeRecovery.svelte';
  import RuntimeSendError from './RuntimeSendError.svelte';
  import { ApiError, baseUrl } from '../../../lib/api/client';
  import type { ApprovalDecision, MessageAttachment, PromptDelivery, RuntimeAccessMode, RuntimeDraftContent } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { enterSends, isTouchFirst } from '../../../lib/enterSends';
  import { isMacPlatform } from '../../../lib/keys';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { PATH_LINK_CTX } from '../../../lib/pathLinks/open';
  import { personalAgentOf } from '../../../lib/personalAgentBadges';
  import { harnessLabel, sessionProviderSlug } from '../../../lib/providers';
  import { INTERACTIVE_SLASH_COMMANDS, isImmediateSlashCommand, parseInteractiveSlashInput, type ComposerSlashCommand } from '../../../lib/slashActions';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { now } from '../../../lib/stores/now.svelte';
  import { acknowledgeComposer, canRetryDraft, snapshotDraft } from '../../../lib/stores/runtimeDraftPersistence';
  import { composerViewState } from '../../../lib/stores/runtimeDraftCursor';
  import { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';
  import { ui } from '../../../lib/stores/ui.svelte';
  import { uiControl } from '../../../lib/stores/uiControl.svelte';
  import { toastError } from '../../../lib/toastError';
  import { loadErrorText } from '../../../lib/loadError';
  import { EmojiAssistView } from '../../../lib/components/emojiAssistLazy.svelte';
  import { sharedAgentTasks } from './agentTasks';
  import { askFromComposer, askTargets } from './askTargets.svelte';
  import { runtimeModeCommands, sendBlock, targetCaps } from './composerTarget';
  import RuntimeSendBlock from './RuntimeSendBlock.svelte';
  import { addComposerContext, assembleComposerMessage } from './composerContext';
  import { availableSlash, slashSuggestions } from './hostCommands';
  import RuntimeAccessChip from './RuntimeAccessChip.svelte';
  import RuntimeAskAgent from './RuntimeAskAgent.svelte';
  import { attentionItems, attentionPillText } from './attentionDock';
  import RuntimeAttentionDock from './RuntimeAttentionDock.svelte';
  import RuntimeChildApprovals from './RuntimeChildApprovals.svelte';
  import { mcpAsks, RuntimeMcpChanged } from './mcpAsks.svelte';
  import RuntimeComposerActions from './RuntimeComposerActions.svelte';
  import RuntimeComposerPlus from './RuntimeComposerPlus.svelte';
  import { MinimapView, QuestionCardView, StageSlashView } from '../threadLazy.svelte';
  import { threadAccessDefault } from '../threadAccessDefault.svelte';
  import { canSteerTurn, isAltSend, midTurnDelivery, primaryAction } from './composerSend';
  import { threadPrefs } from './threadPrefs.svelte';
  import { recallPrompt, sentPrompts, type HistoryState } from './promptHistory';
  import { addFiles, fileDrop, pasteFiles } from './composerDrop';
  import { OPEN_CHILD_CTX, READ_ONLY_CTX } from './childNav';
  import RuntimeModelControl from './RuntimeModelControl.svelte';
  import { armedSwitchLabel, armSwitch, hasArmedSwitch, switchPromptFields } from './providerSwitch';
  import { displayProvider } from '../../../lib/providers';
  import { providerAccounts } from '../../../lib/stores/providerAccounts.svelte';
  import RuntimeNextLine from './RuntimeNextLine.svelte';
  import RuntimeBannerStack from './RuntimeBannerStack.svelte';
  import {
    buildOptimisticUserMessage, buildRuntimeBanners, collectMessageIds,
    composerPlaceholderText, deriveActivePlan, deriveSessionError, handleSlashMenuKey, isPlanToggleKey, mapChildThreadSummaries,
    resolvePromptModelOverride, restoreOptimisticDraft,
    runViewSlash, withOptimisticItem, type OptimisticMessageState,
  } from './runtimeComposer';
  import { buildFailedTurnResendDraft, restoreFailedTurnToDraft, restorePoppedQueuedMessageToDraft } from './runtimeRetryRestore';
  import RuntimeComposerImages from './RuntimeComposerImages.svelte';
  import RuntimeContextChips from './RuntimeContextChips.svelte';
  import RuntimeDraftStatus from './RuntimeDraftStatus.svelte';
  import RuntimeFollow from './RuntimeFollow.svelte';
  import RuntimeStreamTools from './RuntimeStreamTools.svelte';
  import RuntimeFreshStop from './RuntimeFreshStop.svelte';
  import { interruptTurn } from './taskStops.svelte';
  import RuntimeHistoryBar, {
    showRequest, inferMinimapClickTarget, inferMinimapKeyTarget,
  } from './RuntimeHistoryBar.svelte';
  import RuntimeLinkedThreads from './RuntimeLinkedThreads.svelte';
  import RuntimeGoal from './RuntimeGoal.svelte';
  import RuntimePlan from './RuntimePlan.svelte';
  import RuntimePlanToggle from './RuntimePlanToggle.svelte';
  import RuntimeQueueBar from './RuntimeQueueBar.svelte';
  import { linkedChildren } from './council';
  import { secretRequests } from '../../../lib/stores/secretRequests.svelte';
  import { confirmsEffort, runtimeThreads } from './runtimeThreads.svelte';
  import { reviewNotes } from './reviewNotes.svelte';
  import RuntimeTimelineRows from './RuntimeTimelineRows.svelte';
  import RuntimeTurnStatus from './RuntimeTurnStatus.svelte';
  import RuntimeUiControl from './RuntimeUiControl.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { formatLiveElapsed } from './liveStatus';
  import { timelineRowKey } from './follow';
  import { timelineWindow } from './timelineWindow.svelte';
  import { sendRefusal } from './queueRows';
  import { isRunning, latestTurn, pendingApprovals, timelineRows, turnOutcome } from './timeline';
  import { composerStopKey, isStopChord } from './stopKeys';
  import { failureView, turnErrorItem } from './turnFailure';

  const FlowStoryView = lazyComponent(() => import('../../factory/flows/FlowStory.svelte'));
  const RuntimeQuestions = lazyComponent(() => import('./RuntimeQuestions.svelte'));

  let {
    sessionId, focused, onswitch, onopenchild, agentChat, hostCommands, compact = false, readOnly = false, accessModeOverride = null,
    onaccessmodechange, fallbackCwd = null, hasExternalContext = false, transformOutgoingText,
    transformRestoredQueuedText, onExternalContextConsumed, onopenpath, formatAssistantText,
    assistantFooter, composerTopSlot, composerFootLeadSlot, contextItems, testIds,
  }: RuntimeThreadProps = $props();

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
  const visibleRows = $derived(reading.visible);
  function expandForMinimap(explicitTargetId?: string): void {
    followRef?.releaseBottom();
    const targetId = explicitTargetId ?? pendingMinimapTargetId;
    pendingMinimapTargetId = null;
    reading.center(targetId ? rows.findIndex((r) => r.kind === 'message' && r.item.id === targetId) : -1);
  }
  const captureMinimapTarget = (e: MouseEvent): void => {
    const id = inferMinimapClickTarget(e.target, p?.items ?? [], p?.turns ?? []);
    if (id) pendingMinimapTargetId = id;
  };
  let prevMsgIds: string[] = [];
  const messageIds = $derived.by(() => (prevMsgIds = collectMessageIds(rows, prevMsgIds)));
  // A run update must not drag the operator to the end of the root chat.
  const showInlineFlow = $derived(isFlowRoot && flowRunState.viewFor(flowRun?.runId) !== 'chat');
  const approvals = $derived(new Map([...(p ? pendingApprovals(p) : []), ...mcpAsks.rows(sessionId)].map((a) => [a.requestId, a] as const)));
  const turn = $derived(p ? latestTurn(p) : null);
  const closed = $derived(session?.status === 'closed');
  const dormant = $derived(session?.status === 'dormant');
  const needsRevive = $derived(closed || (dormant && !isFlowRoot));
  const childThreads = $derived(mapChildThreadSummaries(linkedChildren(runtimeThreads.allChildrenOf(sessionId), sessionId)));
  // What the composer opens on demand (slash list, a question) loads while idle.
  $effect(() => { const t = setTimeout(() => { StageSlashView.prefetch(); QuestionCardView.prefetch(); }, 1200); return () => clearTimeout(t); });
  // Shared with the details card (sharedAgentTasks): computed once per change.
  const tasks = $derived(sharedAgentTasks(sessionId, p?.items ?? [], backgroundTasks(p, session), { output: p?.output, childThreads }));
  const background = $derived(tasks.running.filter((t) => t.background));
  const sessionError = $derived(deriveSessionError(draft.startError, p));
  const plan = $derived(deriveActivePlan(p, turn));
  const uiAsk = $derived(!!session && !closed && !auth.isImpersonating && session.created_by === auth.me?.id && !!uiControl.promptFor(sessionId));
  // The owner's own sign-in answers a private secret request.
  const secretAsk = $derived(session && !auth.isImpersonating && session.created_by === auth.me?.id ? (secretRequests.bySession[sessionId] ?? null) : null);
  $effect(() => void secretRequests.load());
  // What the agent waits on the person for: answered in the attention dock.
  const attention = $derived(attentionItems(p?.requests ?? [], secretAsk, mcpAsks.pending(sessionId)));
  const composerFolded = $derived((attention.length > 0 || (showInlineFlow && !draft.context.length)) && !draft.text.trim() && !draft.images.length);

  let composerBoxEl = $state<HTMLDivElement | null>(null);
  let composerEl = $state<HTMLTextAreaElement | null>(null);
  type SendSource = 'composer' | 'history' | 'direct';
  let failedSend = $state.raw<{ text: string; delivery?: PromptDelivery; sent: RuntimeDraftContent; usedExternal: boolean; finalPrompt: string; source: SendSource; restored: string } | null>(null);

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
  const queueShown = $derived((background.length > 0 && !closed) || (p?.queued.length ?? 0) > 0 || (needsRevive && !failedQuiet));
  const banners = $derived(buildRuntimeBanners({
    sessionError, uiAsk, queueShown, needsRevive, freshContext: draft.freshContext, switchTo: switchInfo?.targetProvider ?? null, limited: failure?.cause === 'usage_limit' && !closed, readOnly,
    hasQuestions: Boolean(p?.requests.some((r) => r.kind === 'question' && r.status !== 'pending')),
    hasPlan: Boolean(plan),
  }));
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

  async function send(t: string, delivery?: PromptDelivery, sent = snapshotDraft(draft),
    usedExternal = false, source: SendSource = 'direct', originalPrompt?: string): Promise<void> {
    if (!runtimeDrafts.owns(ownerId, draft) || draft.recovered === false) return;
    draft.sending = true;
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
    try {
      const resp = await runtimeThreads.prompt(ownerId, {
          text: finalPrompt,
          ...(sent.plan ? { plan: true } : {}),
          ...(modelOverride !== undefined ? { model: modelOverride } : {}),
          ...(sent.effort != null ? { effort: sent.effort } : {}),
          ...(pics.length ? { images: pics.map(({ name, mime, data_base64 }) => ({ ...(name ? { name } : {}), mime, data_base64 })) } : {}),
          ...(docs.length ? { files: docs } : {}),
          ...(effectiveAccess ? { access_mode: effectiveAccess } : {}),
          ...(sent.fresh_context ? { fresh_context: true, ...(typeof freshStopBg !== 'undefined' && freshStopBg === 'next' ? { stop_background: true } : {}) } : {}),
          ...(typeof switchPromptFields === 'function' ? switchPromptFields(sent, typeof provider === 'string' ? provider : '', typeof homeAccountId === 'string' ? homeAccountId : '') : {}),
          ...(delivery ? { delivery } : {}),
      }, sent.images);
      draft.awaitSeq = resp.queued_id ? null : resp.sequence;
      if (delivery === 'steer' && resp.queued_id) toasts.info('Queued instead', 'The agent couldn’t take it mid-turn; it goes when this turn ends.');
      if (resp.queued_id && typeof optimisticMessage !== 'undefined') optimisticMessage = null;
      if (!runtimeDrafts.owns(ownerId, draft)) return;
      if (source !== 'history' && sent.context.some(c => c.id.startsWith('notes:'))) reviewNotes.accepted(ownerId, sent.context);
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
      if (typeof failedSend !== 'undefined') failedSend = null;
      if (typeof freshStopBg !== 'undefined') freshStopBg = '';
    } catch (e) {
      if (typeof optimisticMessage !== 'undefined') optimisticMessage = null;
      if (!runtimeDrafts.owns(ownerId, draft)) return;
      if (source === 'composer' && typeof restoreOptimisticDraft === 'function') restoreOptimisticDraft(draft, sent);
      if (typeof failedSend !== 'undefined') failedSend = { text: t, delivery, sent, usedExternal, finalPrompt, source, restored: draft.text };
      if (e instanceof ApiError && (e.status === 400 || e.status === 409 || e.status === 413)) {
        draft.startError = typeof sendRefusal === 'function' ? sendRefusal(e.status, e.message) : e.message;
      } else {
        draft.startError = typeof loadErrorText === 'function' ? loadErrorText(e) : String(e);
        toastError('Couldn’t send message', e);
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

  function canResend(f: NonNullable<typeof failedSend>): boolean {
    if (!canRetryDraft(draft, f)) return false;
    if (f.source !== 'composer') return true;
    // IDE chips live outside the draft. Never replay a removed selection.
    const text = assembleComposerMessage(f.text, f.sent.context);
    return (transformOutgoingText?.(text, f.sent.fresh_context) ?? text) === f.finalPrompt;
  }
  function resend(): void {
    const f = failedSend;
    if (!f || draft.sending || draft.pendingAttachments || draft.restoringTurn || draft.reopening ||
        !runtimeDrafts.owns(ownerId, draft) || draft.recovered === false || !canResend(f)) return;
    failedSend = null;
    // A fresh acknowledgement removes the restored copy exactly once per attempt.
    const sent = { ...f.sent }, source = f.source;
    if (source === 'composer') {
      acknowledgeComposer(draft, sent);
      if (sent.text && draft.text.startsWith(sent.text + '\n')) draft.text = draft.text.slice(sent.text.length + 1);
    }
    void send(f.text, f.delivery, sent, f.usedExternal, source, f.finalPrompt);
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

  let modelControl = $state<ReturnType<typeof RuntimeModelControl>>();
  let plus = $state<ReturnType<typeof RuntimeComposerPlus>>();
  let workspacePicker = $state<ReturnType<typeof RuntimeContextChips>>();
  function submit(chosen?: PromptDelivery): void {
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
      plus?.chooseAccess();
      return;
    } else if (intent && ['open-model-picker', 'open-effort-picker', 'set-model', 'set-effort'].includes(intent.kind) && modelControl) {
      void modelControl.command(intent);
      return;
    } else if (intent && runViewSlash(intent, sessionId, hostCommands)) {
      draft.text = '';
      return;
    }
    if (blocked) return;
    if (!t && extCtx) t = 'Inspect the attached context and propose improvements.';
    if (typeof failedSend !== 'undefined') failedSend = null;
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
    // A provider or account switch is a fresh start on another target: never queued.
    const sw = typeof switchPromptFields === 'function' ? switchPromptFields(submitted, typeof provider === 'string' ? provider : '', typeof homeAccountId === 'string' ? homeAccountId : '') : {};
    const fresh = submitted.fresh_context || !!sw.provider || sw.account_id !== undefined;
    const delivery: PromptDelivery | undefined = !fresh ? (chosen ?? 'queue') : undefined;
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
        if (ok) return send(t, delivery, submitted, extCtx, 'composer', finalPrompt);
        if (typeof optimisticMessage !== 'undefined') optimisticMessage = null;
        if (typeof restoreOptimisticDraft === 'function' && runtimeDrafts.owns(ownerId, draft)) {
          restoreOptimisticDraft(draft, submitted);
        }
      });
    } else {
      void send(t, delivery, submitted, extCtx, 'composer', finalPrompt);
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
  $effect(() => {
    void suggestions.length;
    if (untrack(() => cmdIdx) !== 0) cmdIdx = 0;
  });
  $effect(() => {
    void draft.text;
    if (untrack(() => cmdDismissed)) cmdDismissed = false;
  });

  function acceptCmd(c: ComposerSlashCommand): void {
    if (c.source !== 'agent' && isImmediateSlashCommand(c.name)) {
      draft.text = `/${c.name}`;
      submit();
    } else {
      draft.text = `/${c.name} `;
      cmdDismissed = true;
      composerEl?.focus();
    }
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
    try {
      await interruptTurn(ownerId);
    } catch (e) {
      toastError('Couldn’t stop the turn', e);
    } finally {
      draft.stopping = false;
    }
  }

  const respond = (requestId: string, decision: ApprovalDecision): Promise<void> =>
    mcpAsks.respond(requestId, decision, () => runtimeThreads.respond(ownerId, requestId, decision)).catch((e: unknown) => void toastError('Couldn’t answer the approval', e));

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
  <div class="rt-viewport">
  <div class="rt-scroll" class:isolated={!ui.overlayOpen} bind:this={scroller}>
    <div class="rt-stream" bind:this={streamEl} data-runtime-stream data-select-scope>
      <div class="rt-col" style:max-inline-size={showInlineFlow ? '1140px' : undefined}>
        <LoadState what="conversation" loading={!p && !loadError} error={p ? staleError : loadError} empty={!p} onretry={() => runtimeViews.retry(sessionId)}>
          {#if isFlowRoot}<LazyMount lazy={FlowStoryView} what="the flow’s story" variant="panel" props={{ sessionId, workspaceId: session?.workspace_id ?? null }} />{/if}
          {#if rows.length === 0}
            {#if !isFlowRoot}<EmptyState
              icon="threads"
              title="Start the conversation"
              body="Replies, tool calls and approvals stream here as the agent works."
            />{/if}
          {:else if p && (!showInlineFlow || !flowRun || approvals.size)}
            <RuntimeHistoryBar
              {sessionId} hasOlder={p.hasOlder} olderTurns={p.olderTurns} {loadingOlder} totalRows={rows.length}
              windowStart={reading.start} mountedRows={visibleRows.length} {scroller} {streamEl}
              onreleasebottom={() => followRef?.releaseBottom()}
              onprepended={reading.prepended}
              onshowearlier={reading.showEarlierWindow} onjumptostart={reading.jumpToStartWindow}
            />
            {#key readingScope}
              <RuntimeTimelineRows
                {sessionId} {readingScope} projection={p} rows={visibleRows} liveItems={runtimeViews.liveItems.get(sessionId)} {isFlowSession} {agentName} {agentChatId} cwd={effectiveCwd}
                workspaceId={session?.workspace_id} onrespond={respond} hideItemId={failedError?.id ?? null}
                onedituser={closed || readOnly ? undefined : (m) => restore(m.text, m.attachments, !!p?.turns.find(t => t.id === m.turn_id)?.input?.plan)}
                {onopenpath} onopendiff={hostCommands?.openDiff ? (path) => hostCommands.openDiff!(sessionId, path) : undefined}
                {formatAssistantText} {assistantFooter}
              />
            {/key}
            {#if reading.newer > 0}
              <div class="rt-newer">
                <span class="rt-newer-meta">Showing {reading.start + 1}–{reading.end} of {rows.length}</span>
                <button type="button" class="btn small ghost" onclick={reading.showNewerWindow}><Icon name="arrowDown" size={12} /> Show newer ({reading.newer})</button>
                <button type="button" class="btn small ghost" onclick={reading.returnToLiveTail}>Jump to latest</button>
              </div>
            {/if}
          {/if}
          <RuntimeTurnStatus
            projection={p} {workingFor} {ownTurn}
            background={closed ? [] : flowRunState.footerTasks(background, showInlineFlow ? flowRun : null, runtimeThreads)}
            {sessionId}
            {outcome}
            {failure}
            {agentName}
            revive={failedQuiet && !draft.reopening && !readOnly ? () => void reopen() : undefined}
            disabled={closed || readOnly || draft.recovered === false || draft.reopening || !!draft.restoringTurn}
            onedit={restore} onrecover={recover}
            onresend={switchArmed || draft.freshContext || delegating || blocked ? undefined : resendHistory}
          />
        </LoadState>
      </div>
    </div>
  </div>
  <RuntimeFollow bind:this={followRef} {sessionId} readingScope={positionScope} onlatest={reading.returnToLiveTail} hasNewer={reading.newer > 0} scroller={showInlineFlow ? null : scroller} seq={Math.max(p?.lastSequence ?? 0, liveSeq)} {messageIds} needs={attentionPillText(attention)} firstRow={visibleRows[0] ? timelineRowKey(visibleRows[0]) : null} bind:holdFrom={reading.holdFrom} />
  </div>
  {#if !showInlineFlow && MinimapView.component}<MinimapView.component {sessionId} {focused} items={p?.items ?? []} turns={p?.turns ?? []} {messageIds} {scroller} {paneEl} onexpand={expandForMinimap} />{/if}
  <RuntimeStreamTools root={streamEl} {rows} rowCap={visibleRows.length} reveal={reading.revealSearchHit} bind:text={draft.text} composer={composerEl} />

  <RuntimeRecovery bind:this={recovery} {sessionId} {draft} projection={p} agent={agentName} {ready}
    onrestore={failure && (outcome?.retryText || outcome?.retryAttachments?.length) ? () => restore(outcome?.retryText ?? '', outcome?.retryAttachments) : undefined}
    onprepared={() => { failedSend = null; focusComposer(); }} />
  <div class="rt-dock">
    <RuntimeBannerStack blocks={banners} limit={failure?.cause === 'usage_limit' ? { sessionId, provider, detail: failure.detail, completedAt: turn?.completed_at, draft, onfocus: focusComposer, retryText: outcome?.retryText ?? '', retryPlan: turn?.input?.plan, retryAttachments: outcome?.retryAttachments } : null}>
      {#snippet block(key: string)}
        {#if key === 'error' && sessionError}
          <RuntimeSendError message={sessionError} agent={agentName} onrecover={recover}
            onretry={readOnly || blocked || draft.sending || draft.reopening || draft.pendingAttachments || draft.restoringTurn ? undefined
              : failedSend ? !switchArmed && !draft.freshContext && !delegating && canResend(failedSend) ? resend : undefined
              : draft.startError && canSendOrQueue ? () => submit() : undefined} />
          <RuntimeFreshStop show={draft.freshContext && background.some((b) => b.stopId) && freshStopBg === ''} count={background.length} onstop={() => { freshStopBg = 'next'; submit(); }} />
        {:else if key === 'ui'}
          <RuntimeUiControl {sessionId} />
        {:else if key === 'questions' && p}
          <LazyMount lazy={RuntimeQuestions} what="the questions" variant="compact" props={{ requests: p.requests, sessionId, agent: agentName, onanswered: focusComposer }} />
        {:else if key === 'plan' && plan}
          <RuntimePlan {plan} />
        {:else if key === 'queue'}
          <RuntimeQueueBar
            {sessionId} {background}
            onshowtasks={hostCommands?.showTasks ? () => hostCommands.showTasks!(sessionId) : undefined}
            queued={p?.queued ?? []}
            {running} {canSteer} {closed}
            dormant={dormant && !isFlowRoot && !failedQuiet}
            reopening={draft.reopening}
            onreopen={() => void reopen()}
            waiting={attention.length > 0}
            onedit={(text, restoredAtts, editedSessionId, settings) => restorePoppedQueuedMessageToDraft({
              activeSessionId: sessionId, editedSessionId, text, restoredAtts, settings, transformText: transformRestoredQueuedText, focusComposer })}
          />
        {:else if (key === 'switch' && switchInfo) || key === 'fresh'}
          <RuntimeNextLine provider={key === 'switch' ? switchInfo!.parent : null} accountLabel={key === 'switch' ? switchInfo!.accountLabel : null} oncancel={() => { if (key === 'switch') armSwitch(draft, provider, provider, { homeAccountId, toAccountId: homeAccountId }); else draft.freshContext = false; focusComposer(); }} />
        {/if}
      {/snippet}
    </RuntimeBannerStack>

    {#if p && attention.length > 0}
      <RuntimeAttentionDock
        bind:this={dockEl}
        {sessionId}
        cwd={session?.cwd}
        items={attention}
        requests={p.requests}
        {approvals}
        secret={secretAsk}
        agent={agentName}
        onrespond={respond}
        onanswered={focusComposer}
        onjump={jumpTo}
      />
    {/if}
    <RuntimeChildApprovals {sessionId} onanswered={focusComposer} />{#if p && session && !closed}<RuntimeMcpChanged {sessionId} workspaceId={session?.workspace_id} idle={!running} />{/if}
    {#if composerTopSlot}{@render composerTopSlot({ focusComposer })}{/if}

    {#if !readOnly}
    <div class="rt-composer" class:rt-folded={composerFolded} style:border-color={planOn ? 'color-mix(in srgb, var(--warning) 42%, var(--border))' : undefined} bind:this={composerBoxEl}>
      {#if suggestions.length > 0 && StageSlashView.component}
        <StageSlashView.component id={popId} items={suggestions} active={cmdIdx} onaccept={acceptCmd} onhover={(i) => (cmdIdx = i)} />
      {/if}
      {#if EmojiAssistView.component}<EmojiAssistView.component bind:this={emojiEl} textareaEl={composerEl} onaria={(s) => (emojiAria = s)} />{/if}
      <RuntimeContextChips bind:this={workspacePicker} workspaceId={agentChat ? undefined : session?.workspace_id} {sessionId} owner={ownerId} cwd={effectiveCwd}
        onpick={(item, change) => {
          if (change && draft.text === change.from) draft.text = change.to;
          draft.context = addComposerContext(draft.context, item);
        }} context={draft.context} onremove={(id) => { draft.context = draft.context.filter((c) => c.id !== id); }} onfocus={focusComposer} />
      <RuntimeAskAgent
        bind:this={askEl}
        part="chips"
        {sessionId}
        {provider}
        access={accessMode}
        cwd={effectiveCwd}
        textareaEl={composerEl}
        anchorEl={composerBoxEl}
        allowAgents={!agentChat}
        readOnly={!!session?.meta?.read_only}
        text={draft.text}
        onreplace={(t) => { draft.text = t; focusComposer(); }}
        onaddcontext={(ctx) => { draft.context = addComposerContext(draft.context, ctx); }}
        onaria={(s) => (mentionAria = s)}
      />
      <textarea
        bind:this={composerEl}
        bind:value={draft.text}
        use:composerViewState={composerStateArg}
        dir="auto"
        rows={composerFolded ? 1 : 2}
        spellcheck="false"
        {...{ autocorrect: 'off' }}
        autocapitalize="off"
        autocomplete="off"
        disabled={draft.reopening}
        placeholder={showInlineFlow && !closed && !approvals.size && !running ? 'Message the root thread' : composerPlaceholderText(closed, approvals, running, agentChat, planOn, threadPrefs.midTurn === 'steer' && canSteer)}
        aria-label="Message"
        aria-autocomplete="list"
        aria-controls={mentionAria.listId ?? emojiAria.listId ?? (suggestions.length > 0 ? `${popId}-list` : undefined)}
        aria-activedescendant={mentionAria.activeId ?? emojiAria.activeId ?? (suggestions.length > 0 && suggestions[cmdIdx] ? `${popId}-opt-${cmdIdx}` : undefined)}
        data-testid={testIds?.composer ?? 'runtime-composer'}
        onkeydown={onKeydown}
        onpaste={(e) => pasteFiles(e, ownerId, draft, caps, nextAgent)}
      ></textarea>
      {#if draft.images.length > 0}
        <RuntimeComposerImages images={draft.images} onremove={(i) => (draft.images = draft.images.filter((_, j) => j !== i))} />
      {/if}
      {#if blocked}
        <RuntimeSendBlock message={blocked}
          onhistory={conflict ? () => { draft.freshContext = false; focusComposer(); } : undefined}
          onleave={planOn && (!caps.plan || delegating) ? () => { draft.plan = false; focusComposer(); } : undefined} />
      {/if}
      <div class="rt-foot">
        {#if composerFootLeadSlot}{@render composerFootLeadSlot({ focusComposer })}{/if}
        <RuntimeComposerPlus
          bind:this={plus} onrecover={recover}
          extraItems={contextItems ? () => contextItems?.(focusComposer) ?? [] : undefined}
          oncontext={!agentChat && session?.workspace_id ? () => { workspacePicker?.choose(); } : undefined}
          {canImages} {canFiles} canPlan={!!caps.plan && !!session && !agentChat && !delegating} {planOn}
          access={canPickAccess ? accessMode : null} agent={nextAgent}
          cwd={effectiveCwd ?? 'this folder'} disabled={draft.reopening || closed} attachTestId={testIds?.attach ?? 'runtime-attach'}
          onfiles={(f) => void addFiles(ownerId, draft, f, caps, nextAgent)}
          onemoji={() => void emojiEl?.openPicker()}
          onmention={() => { composerEl?.focus(); composerEl?.setRangeText('@', composerEl.selectionStart, composerEl.selectionEnd, 'end'); composerEl?.dispatchEvent(new Event('input', { bubbles: true })); }}
          onplan={(on) => (draft.plan = on)} onaccess={pickAccess}
        />
        {#if !agentChat}<RuntimeAskAgent part="button" {sessionId} {provider} access={accessMode} disabled={closed || !session} />{/if}
        <RuntimeDraftStatus {draft} onrefocus={focusComposer} />
        {#if planOn && caps.plan}<RuntimePlanToggle id={ownerId} on={planOn} disabled={closed || !session} />{/if}
        {#if !agentChat && (session?.meta?.read_only || accessModeOverride || accessMode !== defaultAccess || accessMode === 'full-access')}
          <RuntimeAccessChip readOnly={!!session?.meta?.read_only} mode={accessMode} agent={nextAgent} cwd={effectiveCwd ?? 'this folder'} disabled={closed || !session || !canPickAccess} onpick={pickAccess} />
        {/if}
        <span class="rt-grow"></span>
        {#if !agentChat}<RuntimeModelControl bind:this={modelControl} {provider} {session} {ownerId} efforts={caps.efforts ?? []} disabled={closed || !session} testId={testIds?.model ?? 'runtime-model'} oncompact={handleCompact} />{/if}
        <RuntimeComposerActions
          action={canSendOrQueue && (draft.freshContext || switchArmed) ? 'send' : primaryAction({ running, canSend: canSendOrQueue || draft.sending, pref: threadPrefs.midTurn, canSteer })}
          pending={draft.sending}
          {canSteer} agent={agentName} {running}
          sendDisabled={!!blocked || !draft.recovered || draft.reopening || draft.sending || !!draft.pendingAttachments || !!draft.restoringTurn || !canSendOrQueue}
          stopping={draft.stopping} waiting={attention.length > 0}
          stopTestId={testIds?.stop ?? 'runtime-stop'} sendTestId={testIds?.send ?? 'runtime-send'}
          onstop={() => void stop()} onsend={() => submit(midTurn(false))} onalt={() => submit(midTurn(true))}
        />
      </div>
    </div>
    {/if}
  </div>
</section>

<style>
  .rt { display: flex; flex-direction: column; min-block-size: 0; block-size: 100%; min-inline-size: 0; container-type: size; position: relative; background: var(--bg); }
  .rt-viewport { position: relative; display: flex; flex: 1; flex-direction: column; min-block-size: 0; }
  .rt-scroll { flex: 1; min-block-size: 0; overflow-y: auto; scrollbar-gutter: stable both-edges; overflow-x: hidden; overflow-anchor: none; }
  .rt-scroll.isolated { contain: layout style paint; }
  .rt-col, .rt-dock { inline-size: 100%; max-inline-size: calc(var(--read-col) + 2 * var(--sp-6)); margin-inline: auto; padding-inline: var(--sp-6); }
  .rt.compact .rt-col, .rt.compact .rt-dock { padding-inline: 8px; }
  .rt.compact .rt-col { padding-block: 8px 12px; }
  .rt.compact .rt-dock { padding-block-end: 8px; }
  .rt-col { display: flow-root; padding-block: 16px 24px; }
  .rt-dock { display: flex; flex-direction: column; gap: 6px; padding-block: 0 12px; }
  .rt-newer { display: flex; align-items: center; justify-content: center; flex-wrap: wrap; gap: 6px; padding-block: 12px 4px; }
  .rt-newer-meta { font-size: var(--fs-xs); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .rt-composer { position: relative; display: flex; flex-direction: column; gap: var(--sp-3); padding-block: var(--sp-4) var(--sp-3); padding-inline: var(--sp-5) var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-l); background: var(--surface); box-shadow: var(--shadow-card); flex-shrink: 0; }
  .rt-composer.rt-folded { flex-direction: row; align-items: center; padding-block: var(--sp-2); }
  .rt-composer.rt-folded textarea { flex: 1; min-inline-size: 0; min-block-size: 1lh; } .rt-folded .rt-foot > :global(:not(:first-child):not(:last-child)) { display: none; }
  .rt-composer:global([data-drop]) { border-color: var(--accent-line-strong); background: var(--accent-faint); }
  .rt-composer:focus-within { border-color: var(--accent-line); box-shadow: 0 0 0 1px var(--accent-line); }
  .rt-composer textarea { inline-size: 100%; min-block-size: calc(2lh); max-block-size: 40cqb; resize: none; border: 0; padding: 0; background: transparent; color: var(--text); font: inherit; font-size: var(--fs-l); line-height: 1.6; unicode-bidi: plaintext; text-align: start; outline: none; field-sizing: content; }
  @container (max-block-size: 420px) {
    .rt-composer { gap: var(--sp-1); padding-block: var(--sp-2) var(--sp-1); }
    .rt-composer textarea { min-block-size: 1lh; } .rt-composer textarea:placeholder-shown { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .rt-dock { padding-block-end: var(--sp-2); }
  }
  .rt-foot { display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; margin-inline-start: calc(-1 * var(--sp-2)); }
  .rt-grow { flex: 1; min-inline-size: 0; }
  @container (max-inline-size: 380px) {
    .rt-foot { flex-wrap: wrap; gap: 4px 2px; }
    .rt-foot > :global(.rt-send:last-child) { margin-inline-start: auto; }
  }
  @media (max-width: 640px) { .rt-col, .rt-dock { padding-inline: 10px; } }
  @media (max-width: 1024px) and (pointer: coarse) { .rt-composer textarea { font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */ } }
</style>
