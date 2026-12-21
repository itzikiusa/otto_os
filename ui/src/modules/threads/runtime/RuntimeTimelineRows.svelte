<script lang="ts">
  // Timeline message & work-log rows for `RuntimeThread.svelte` (shared 100%
  // between the main Threads module and `EmbeddedRuntimeThread` in IDE / PRs /
  // Personal Agents). Strips `<ide_context>` and file-context envelopes into
  // clickable badges so user bubbles stay clean in every surface.
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { REVIEW_HEADER, sentReview } from './reviewNotes';
  import { setContext, untrack, type Snippet } from 'svelte';
  import { SvelteMap, SvelteSet } from 'svelte/reactivity';
  import { copyWithToast } from '../../../lib/clipboard';
  import type { ApprovalDecision, ProviderTurn, RuntimeRequest, TurnItem } from '../../../lib/api/types';
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  import { activatePathLink } from '../../../lib/pathLinks/open';
  import Markdown from '../../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import { formatStructuredReply } from './formatStructuredReply';
  import { threadCall } from './agentRows';
  import { parseUserMessageItemWithBadges, type ParsedContextBadge } from './mentionMatcher';
  import { getItemsSubagentRev, type RuntimeProjection } from './projection';
  import RuntimeApprovalRow from './RuntimeApprovalRow.svelte';
  import RuntimeChildGroup from './RuntimeChildGroup.svelte';
  import { memoTurnSubagents } from './childThreads';
  import { keepIfSame } from './stableMap';
  import RuntimeDelivery from './RuntimeDelivery.svelte';
  import RuntimeAttachments from './RuntimeAttachments.svelte';
  import RuntimeSubagentCard from './RuntimeSubagentCard.svelte';
  import RuntimeThreadCallRow from './RuntimeThreadCallRow.svelte';
  import RuntimeWorkFold from './RuntimeWorkFold.svelte';
  import RuntimeWorkGroup from './RuntimeWorkGroup.svelte';
  import RuntimeWorkRow from './RuntimeWorkRow.svelte';
  import {
    approvalOutcome,
    formatMessageClock,
    formatMessageTooltip,
    isRunHandoff,
    messageAttribution,
    pendingApprovals,
    subagentChildren,
    timelineRows,
    workRowEntries,
    type PendingApproval,
    type TimelineRow,
    type WorkEntry,
    type WorkPart,
  } from './timeline';
  import RuntimeTurnChanges from './RuntimeTurnChanges.svelte';
  import { turnChangesByTurn, type FileDelta } from './turnChanges';
  import { earlierSteps, formatDuration, groupRepeatedToolRetries, ROW_CHOICES, shouldFold, stretchDone, visibleTools } from './workLog';
  import { threadPrefs } from './threadPrefs.svelte';
  import { turnUsageText } from './turnUsage';
  import { handoffSummary, handoffTitle } from './providerSwitch';
  import { providerAccounts } from '../../../lib/stores/providerAccounts.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import { proposalCompare } from './proposalCompareStore.svelte';
  import { reviewClarifications } from './reviewClarificationStore.svelte';
  import { deriveAttachmentAuditByItemId, deriveToolAccessDiffByTurnId } from './timelineInsights';
  import { splitTurnToSiblingThread, threadLinkClicks } from './runtimeMessageActions';
  import { requestTurnFocus } from '../../../lib/turnFocus';
  import { threads } from '../threadsStore.svelte';
  import RuntimeFromRow from './RuntimeFromRow.svelte';
  import RuntimeMessageExtras from './RuntimeMessageExtras.svelte';
  import RuntimeRetryGroup from './RuntimeRetryGroup.svelte';
  import { tapMeta } from './tapMeta';

  // Memoized per-item/per-items helpers so 200-turn timelines avoid redundant scans per delta.
  const parsedUserCache = new WeakMap<TurnItem, ReturnType<typeof parseUserMessageItemWithBadges>>();
  const attrCache = new WeakMap<TurnItem, ReturnType<typeof messageAttribution>>();
  function memoParseUser(item: Extract<TurnItem, { type: 'user_message' }>): ReturnType<typeof parseUserMessageItemWithBadges> {
    let hit = parsedUserCache.get(item);
    if (!hit) {
      hit = parseUserMessageItemWithBadges(item);
      parsedUserCache.set(item, hit);
    }
    return hit;
  }
  function memoAttr(item: Extract<TurnItem, { type: 'user_message' }>): ReturnType<typeof messageAttribution> {
    if (attrCache.has(item)) return attrCache.get(item) ?? null;
    const res = messageAttribution(item.text);
    attrCache.set(item, res);
    return res;
  }

  // A sent review is rare: its block loads with the first one shown.
  const ReviewBlock = lazyComponent(() => import('./RuntimeReviewBlock.svelte'));
  const ProposalCompareModal = lazyComponent(() => import('./RuntimeProposalCompareModal.svelte'));

  interface Props {
    sessionId: string;
    readingScope: string;
    projection: RuntimeProjection;
    rows?: TimelineRow[];
    /** Keyed streaming message overlay (`itemId -> TurnItem`) from `runtimeViews.liveItems.get(sessionId)`. */
    liveItems?: Record<string, TurnItem>;
    agentName: string;
    isFlowSession?: boolean;
    agentChatId?: string | null;
    cwd?: string | null;
    workspaceId?: string | null;
    onrespond: (requestId: string, decision: ApprovalDecision) => Promise<void>;
    /** A failed turn's error row while its failure block (RuntimeTurnStatus) says it. */
    hideItemId?: string | null;
    /** "Edit as new message": put a past message of the person's back in the
     *  composer. Sending it starts a NEW turn; history is never rewritten. */
    onedituser?: (item: Extract<TurnItem, { type: 'user_message' }>) => void;
    onopenpath?: (path: string, line?: number) => void;
    formatAssistantText?: (item: Extract<TurnItem, { type: 'assistant_message' }>) => string;
    assistantFooter?: Snippet<[Extract<TurnItem, { type: 'assistant_message' }>]>;
    /** Open the thread's Changes surface on a file (the turn changes card). */
    onopendiff?: (path: string) => void;
  }

  let {
    sessionId, readingScope,
    projection,
    rows: providedRows,
    liveItems,
    agentName,
    isFlowSession = false,
    agentChatId = null,
    cwd = null,
    workspaceId = null,
    onrespond,
    hideItemId = null,
    onedituser,
    onopenpath,
    formatAssistantText,
    assistantFooter,
    onopendiff,
  }: Props = $props();

  /** Edit as new message: only on the person's latest message (less chrome). */
  const lastUserId = $derived.by(() => {
    for (let i = rows.length - 1; i >= 0; i--) {
      const r = rows[i];
      if (r.kind === 'message' && r.item.type === 'user_message' && !memoAttr(r.item)) return r.item.id;
    }
    return null;
  });
  // Retain explicit work-fold choices when revisiting a parked pane.
  const choices = setContext(ROW_CHOICES, untrack(() => runtimeViews.rowChoices(sessionId, readingScope)));
  const FOLD_ALL_CTX = Symbol.for('otto.runtime.foldAll');
  let foldAllState = $state<{ seq: number; open: boolean }>({ seq: 0, open: false });
  setContext(FOLD_ALL_CTX, {
    get seq() { return foldAllState.seq; },
    get open() { return foldAllState.open; },
    toggleAll(open: boolean) { foldAllState = { seq: foldAllState.seq + 1, open }; },
  });
  const keptOpen = (p: WorkPart): boolean =>
    p.kind === 'item' ? choices.get(p.entry.item.id) === true : choices.get(p.id) === true || p.entries.some((e) => choices.get(e.item.id) === true);
  /** "From …" rows the reader opened past their first three lines. */
  const openedFrom = new SvelteSet<string>();
  const longBody = (t: string): boolean => t.length > 280 || t.split('\n', 5).length > 3;
  /** The last work stretch of each finished turn carries its token count in
   *  its "Worked for …" line (the latest turn says it on its own status line). */
  let prevTokens: Map<string, string> | undefined;
  const tokensByRow = $derived.by(() => {
    const lastRow = new Map<string, string>();
    for (const r of rows) {
      if (r.kind !== 'work') continue;
      const tid = workRowEntries(r)[0]?.item.turn_id;
      if (tid) lastRow.set(tid, r.id);
    }
    const latest = turns.reduce<ProviderTurn | null>((b, t) => (!b || t.ordinal > b.ordinal ? t : b), null);
    const out = new Map<string, string>();
    for (const [tid, rowId] of lastRow) {
      const t = turnById.get(tid);
      const text = t && t !== latest ? turnUsageText(t, projection.session?.provider) : '';
      if (text) out.set(rowId, text);
    }
    return (prevTokens = keepIfSame(prevTokens, out));
  });

  /** A finished turn that changed files gets its changes card after its last row. */
  const EMPTY_CHANGES = new Map<string, FileDelta[]>();
  let prevChanges: Map<string, FileDelta[]> | undefined;
  let lastChangesItems: readonly TurnItem[] | null = null;
  let lastChangesCwd: string | null | undefined = undefined;
  let lastFileChanges: TurnItem[] = [];
  let lastChangesMap: Map<string, FileDelta[]> = EMPTY_CHANGES;
  const isCompletedEdit = (it: TurnItem): boolean =>
    it.type === 'file_change' && !!it.turn_id && !it.parent_item_id && it.status === 'completed' && !it.error;
  const changesByRow = $derived.by(() => {
    const items = projection.items;
    if (lastChangesItems !== items || lastChangesCwd !== cwd) {
      const cwdChanged = lastChangesCwd !== cwd;
      lastChangesItems = items;
      lastChangesCwd = cwd;
      let same = !cwdChanged;
      let matched = 0;
      if (same) {
        for (let i = 0; i < items.length; i++) {
          if (!isCompletedEdit(items[i])) continue;
          if (matched >= lastFileChanges.length || lastFileChanges[matched] !== items[i]) { same = false; break; }
          matched++;
        }
        if (matched !== lastFileChanges.length) same = false;
      }
      if (!same) {
        lastFileChanges = items.filter(isCompletedEdit);
        lastChangesMap = lastFileChanges.length > 0 ? turnChangesByTurn(items, cwd) : EMPTY_CHANGES;
      }
    }
    if (lastChangesMap.size === 0) return (prevChanges = EMPTY_CHANGES);
    const last = new Map<string, string>();
    for (let i = 0; i < rows.length; i++) {
      const r = rows[i];
      const tid = r.kind === 'message' ? r.item.turn_id : r.kind === 'work' ? workRowEntries(r)[0]?.item.turn_id : null;
      if (tid) last.set(tid, r.kind === 'message' ? r.item.id : r.id);
    }
    const out = new Map<string, FileDelta[]>();
    for (const [tid, key] of last) {
      const t = turnById.get(tid);
      if (!t || t.status === 'running' || t.status === 'pending') continue;
      const files = lastChangesMap.get(tid);
      if (files?.length) out.set(key, files);
    }
    return (prevChanges = keepIfSame(prevChanges, out));
  });

  const BADGE_ICONS: Record<ParsedContextBadge['kind'], IconName> = {
    selection: 'cursor',
    file: 'file',
    folder: 'folder',
    symbol: 'zap',
    diagnostic: 'warning',
    test_failure: 'flask',
    debug_frame: 'bug',
    run_output: 'terminal',
  };

  const EMPTY_APPROVALS = new Map<string, PendingApproval>();
  const EMPTY_PENDING_IDS = new Set<string>();
  const EMPTY_REQUESTS = new Map<string, RuntimeRequest>();
  const EMPTY_TURNS = new Map<string, ProviderTurn>();
  const EMPTY_ACTIVITY: TurnItem[] = [];

  const turns = $derived(projection.turns);
  const turnById = $derived(turns.length === 0 ? EMPTY_TURNS : new Map(turns.map((t) => [t.id, t] as const)));
  const outputMap = $derived(projection.output);
  const liveOutput = $derived(runtimeViews.liveOutput.get(sessionId));
  const rawRequests = $derived(projection.requests);
  // Tool calls the person chose to hide (⋯ › View) are left out; failures and approvals stay.
  const rows = $derived(visibleTools(providedRows ?? timelineRows(projection.items, turns), threadPrefs.tools));
  const approvals = $derived.by(() => {
    if (rawRequests.length === 0 || !rawRequests.some((r) => r.status === 'pending')) return EMPTY_APPROVALS;
    const pending = pendingApprovals(projection);
    return pending.length === 0 ? EMPTY_APPROVALS : new Map(pending.map((a) => [a.requestId, a] as const));
  });
  const pendingIds = $derived(approvals.size === 0 ? EMPTY_PENDING_IDS : new Set(approvals.keys()));
  const requests = $derived(rawRequests.length === 0 ? EMPTY_REQUESTS : new Map(rawRequests.map((r) => [r.id, r] as const)));
  const openedEarlier = new SvelteSet<string>();
  const earlierCaps = new SvelteMap<string, number>();
  let lastSubRev = -1;
  let lastSubChildrenMap: Map<string, TurnItem[]> = new Map();
  const children = $derived.by(() => {
    const items = projection.items;
    const rev = getItemsSubagentRev(items);
    if (rev !== lastSubRev) {
      lastSubRev = rev;
      lastSubChildrenMap = items.some((it) => !!it.parent_item_id) ? subagentChildren(items) : new Map();
    }
    return lastSubChildrenMap;
  });
  /** Each turn's subagents as one row, at its first one (childThreads.ts);
   *  recomputed only when a subagent item changed, not per stream event. */
  const subagentsMemo = memoTurnSubagents();
  const subagents = $derived(subagentsMemo.get(projection.items));
  const sessionRow = $derived(runtimeThreads.get(sessionId));
  const attachmentAudits = $derived(deriveAttachmentAuditByItemId(sessionId, sessionRow?.provider ?? agentName, projection.items));
  const accessDiffByTurn = $derived(deriveToolAccessDiffByTurnId(sessionId, sessionRow?.access_mode, projection.items, turns, projection.requests));
  $effect(() => {
    if (reviewClarifications.openForTarget(sessionId).length === 0) return;
    const items = projection.items;
    untrack(() => reviewClarifications.reconcileProjection(sessionId, items));
  });

  function handleBadgeClick(b: ParsedContextBadge): void {
    if (!b.path) return;
    if (onopenpath) {
      onopenpath(b.path, b.line);
      return;
    }
    void activatePathLink({ path: b.path, line: b.line }, { sessionId, cwd, workspaceId });
  }
</script>

{#snippet entryRow({ item, approval }: WorkEntry)}
  {@const pending = item.type === 'approval_request' ? approvals.get(item.request_id) : undefined}
  {@const call = item.type === 'dynamic_tool' && !item.error && !approval ? threadCall(item) : null}
  {#if item.id === hideItemId}
    <!-- Said once, by the failed turn's block under the timeline. -->
  {:else if subagents.groups.has(item.id)}
    <RuntimeChildGroup kids={subagents.groups.get(item.id) ?? []} {sessionId} activity={children} output={outputMap} />
  {:else if subagents.skip.has(item.id)}
    <!-- Drawn inside its turn's subagent row. -->
  {:else if item.type === 'subagent'}
    <RuntimeSubagentCard {sessionId} {item} activity={children.get(item.id) ?? EMPTY_ACTIVITY} output={outputMap} />
  {:else if call}
    <RuntimeThreadCallRow {item} {call} />
  {:else if pending}
    <RuntimeApprovalRow approval={pending} {onrespond} />
  {:else}
    {@const ask = approval ?? (item.type === 'approval_request' ? item : undefined)}
    {@const gate = approval ? approvals.get(approval.request_id) : undefined}
    <RuntimeWorkRow
      {sessionId}
      item={liveItems?.[item.id] ?? item}
      output={liveOutput?.[item.id] ?? outputMap[item.id]}
      approvalId={ask?.id ?? null}
      pending={gate}
      note={ask && !gate ? approvalOutcome(ask, requests.get(ask.request_id), agentName) : null}
      {onrespond}
      agentId={agentChatId ?? undefined}
      cwd={cwd ?? undefined}
      {onopendiff}
    />
  {/if}
{/snippet}

{#snippet workPart(part: WorkPart)}
  {#if part.kind === 'item'}
    {@render entryRow(part.entry)}
  {:else}
    <RuntimeWorkGroup id={part.id} entries={part.entries} cwd={cwd ?? undefined} open={part.entries.some((e) => e.approval && approvals.has(e.approval.request_id))}>
      {#each part.entries as e (e.item.id)}{@render entryRow(e)}{/each}
    </RuntimeWorkGroup>
  {/if}
{/snippet}

{#each rows as row (row.kind === 'message' ? row.item.id : row.id)}
  {#if row.kind === 'session' && row.handoff}
    {@const hTitle = handoffTitle(row.handoff, (id) => providerAccounts().find((a) => a.id === id)?.label)}
    <details class="rt-handoff" data-testid="runtime-handoff">
      <summary class="rt-day" aria-label={hTitle}><span>{hTitle}</span></summary>
      <p class="rt-handoff-note">{handoffSummary(row.handoff)}</p>
      {#if row.handoff.text}<pre class="rt-handoff-text" dir="auto">{row.handoff.text}</pre>{/if}
    </details>
  {:else if row.kind === 'session'}
    <div class="rt-day" role="separator" aria-label="New session" data-testid="runtime-session-boundary"><span>New session</span></div>
  {:else if row.kind === 'agent_turn'}
    <div class="rt-day rt-agent-turn" role="separator" aria-label={row.label} data-testid="runtime-agent-turn-divider">
      <Icon name="clock" size={12} /><span>{row.label}</span>
    </div>
  {:else if row.kind === 'day'}
    <div class="rt-day" role="separator" aria-label={row.label}><span>{row.label}</span></div>
  {:else if row.kind === 'setting'}
    <div class="rt-day rt-setting" class:refused={row.change.refused} role="note" aria-label={row.change.text} data-testid="runtime-setting-change" data-setting={row.change.setting}>
      <Icon name={row.change.refused ? 'info' : 'gear'} size={12} /><span dir="auto">{row.change.text}</span>
    </div>
  {:else if row.kind === 'message' && row.item.type === 'user_message' && isRunHandoff(row.item.text)}
    <!-- A routine's report handed to the agent: its result card and the agent's reply show it. -->
  {:else if row.kind === 'message' && row.item.type === 'user_message' && memoAttr(row.item)}
    {@const a = memoAttr(row.item)!}
    {@const foldable = longBody(a.body)}
    {@const folded = foldable && !openedFrom.has(row.item.id)}
    <RuntimeFromRow {sessionId} item={row.item} attribution={a} {foldable} {folded} ontogglefold={() => (folded ? openedFrom.add(row.item.id) : openedFrom.delete(row.item.id))} />
  {:else if row.kind === 'message' && row.item.type === 'user_message'}
    {@const parsed = memoParseUser(row.item)}
    {@const userIso = row.item.started_at ?? row.item.updated_at}
    {@const userClock = formatMessageClock(userIso)}
    {@const review = row.item.text.includes(REVIEW_HEADER) ? sentReview(row.item.text) : null}
    {@const userCopy = (parsed.badges.length > 0 ? parsed.prose : row.item.text).trim()}
    {@const attAudit = attachmentAudits.get(row.item.id) ?? null}
    {@const turnDiff = row.item.turn_id ? (accessDiffByTurn.get(row.item.turn_id) ?? null) : null}
    <div class="rt-user" data-rt-msg={row.item.id} data-rt-turn={row.item.turn_id ?? undefined} use:tapMeta use:threadLinkClicks>
      {#if row.item.attachments?.length}<RuntimeAttachments {sessionId} attachments={row.item.attachments} />{/if}
      {#if attAudit || turnDiff}<RuntimeMessageExtras part="user-meta" {sessionId} {attAudit} {turnDiff} />{/if}
      {#if parsed.badges.length > 0}
        <div class="rt-ctx-badges">
          {#each parsed.badges as b, bi (`${bi}:${b.label}`)}
            {#if b.path}
              <button
                type="button"
                class="rt-ctx-badge"
                dir="ltr"
                title={b.path}
                onclick={() => handleBadgeClick(b)}
              >
                <Icon name={BADGE_ICONS[b.kind] ?? 'file'} size={12} />
                <span class="ellipsis">{b.label}</span>
              </button>
            {:else}
              <span class="rt-ctx-badge static" dir="ltr">
                <Icon name={BADGE_ICONS[b.kind] ?? 'file'} size={12} />
                <span class="ellipsis">{b.label}</span>
              </span>
            {/if}
          {/each}
        </div>
      {/if}
      {#if review}
        {#if review.prose}<div class="rt-bubble" dir="auto">{review.prose}</div>{/if}
        {#if ReviewBlock.component}<ReviewBlock.component label={review.label} notes={review.notes} />{/if}
      {:else if parsed.prose || (parsed.badges.length === 0 && row.item.text)}
        {@const rawUserText = parsed.badges.length > 0 ? parsed.prose : row.item.text}
        <div class="rt-bubble" dir="auto">{#if userCopy.includes('`') || rawUserText.includes('otto://thread/')}<Markdown md={rawUserText} literalPaths emoji={false} />{:else}{rawUserText}{/if}</div>
      {/if}
      {#if row.item.status !== 'completed'}<RuntimeDelivery item={row.item} {onedituser} />{/if}
      <div class="rt-msg-foot">
        {#if userCopy}
          <button type="button" class="rt-msg-act" aria-label="Copy message" title="Copy message" onclick={() => void copyWithToast(userCopy, 'message')}>
            <Icon name="copy" size={12} /><span>Copy</span>
          </button>
        {/if}
        {#if row.item.status === 'completed'}
          {@const splitItemId = row.item.id}
          <button type="button" class="rt-msg-act" title="Split this question into a new sibling thread" data-testid="runtime-split-turn" onclick={() => void splitTurnToSiblingThread({ sessionId, items: projection.items, turns, selectedItemId: splitItemId })}>
            <Icon name="split" size={12} /><span>Split</span>
          </button>
        {/if}
        {#if onedituser && row.item.status === 'completed' && (row.item.text || row.item.attachments?.length)}
          {@const userItem = row.item}
          {@const isLatest = row.item.id === lastUserId}
          <button type="button" class="rt-msg-act" title={isLatest ? 'Put this message back in the composer — sending it starts a new message; the conversation above stays as it is' : 'Put this earlier message back in the composer'} data-testid={isLatest ? 'runtime-user-edit' : 'runtime-user-reuse'} onclick={() => onedituser?.(userItem)}>
            <Icon name="edit" size={12} /><span>{isLatest ? 'Edit as new message' : 'Reuse prompt'}</span>
          </button>
        {/if}
        {#if userClock && userIso}
          <time class="rt-msg-time" datetime={userIso} title={formatMessageTooltip(userIso)} data-testid="runtime-user-time">{userClock}</time>
        {/if}
      </div>
    </div>
  {:else if row.kind === 'message' && row.item.type === 'assistant_message'}
    {@const liveItem = liveItems?.[row.item.id]}
    {@const msgItem = liveItem?.type === 'assistant_message' ? liveItem : row.item}
    {@const assistantText = formatAssistantText?.(msgItem) ?? msgItem.text}
    {@const mdText = formatStructuredReply(assistantText, isFlowSession, msgItem.streaming)}
    {@const startIso = msgItem.started_at ?? msgItem.updated_at}
    {@const endIso = msgItem.completed_at ?? msgItem.updated_at}
    {@const activeIso = msgItem.streaming ? startIso : endIso}
    {@const assistantClock = formatMessageClock(activeIso)}
    {@const elapsedMs = !msgItem.streaming && msgItem.started_at && msgItem.completed_at ? Date.parse(msgItem.completed_at) - Date.parse(msgItem.started_at) : 0}
    {@const msgTurnId = msgItem.turn_id ?? msgItem.id}
    <div class="rt-assistant" class:streaming={msgItem.streaming} dir="auto" data-rt-msg={msgItem.id} data-rt-turn={msgItem.turn_id ?? undefined} use:tapMeta use:threadLinkClicks>
      {#if mdText || !assistantFooter}<Markdown md={mdText} streaming={msgItem.streaming} />{/if}
      {#if !msgItem.streaming && mdText !== assistantText}
        <details class="rt-raw-json"><summary>Raw JSON</summary><pre dir="ltr">{msgItem.text}</pre></details>
      {/if}
      {#if assistantFooter}{@render assistantFooter(msgItem)}{/if}
      <div class="rt-msg-foot">
        {#if assistantClock && activeIso}
          <time
            class="rt-msg-time"
            datetime={activeIso}
            title={formatMessageTooltip(startIso, msgItem.completed_at ?? (msgItem.streaming ? null : msgItem.updated_at), msgItem.streaming)}
            data-testid="runtime-assistant-time"
          >{msgItem.streaming ? `Started ${assistantClock}` : elapsedMs >= 1000 ? `${assistantClock} · ${formatDuration(elapsedMs)}` : assistantClock}</time>
        {/if}
        {#if !msgItem.streaming && msgItem.text}
          <button type="button" class="rt-msg-act" aria-label="Copy reply" title="Copy reply" data-testid="runtime-copy-reply" onclick={() => void copyWithToast(msgItem.text, 'reply')}>
            <Icon name="copy" size={12} /><span>Copy</span>
          </button>
          <RuntimeMessageExtras part="assistant-actions" {sessionId} {agentName} itemId={msgItem.id} turnId={msgTurnId} text={msgItem.text} />
        {/if}
      </div>
    </div>
  {:else if row.kind === 'work'}
    {@const flat = workRowEntries(row)}
    {@const retryGrouped = groupRepeatedToolRetries(flat, cwd)}
    {@const hasRetries = retryGrouped.some((g) => g.kind === 'retry-group')}
    {@const fold = shouldFold(flat, turns, pendingIds, turnById)}
    {@const earlier = fold || hasRetries ? 0 : earlierSteps(row.parts, pendingIds, !stretchDone(flat, turns, turnById), keptOpen)}
    <div class="rt-work" data-rt-work={row.id}>
      <RuntimeWorkFold id={row.id} entries={flat} {fold} keepOpen={row.parts.some(keptOpen)} tokens={tokensByRow.get(row.id) ?? ''}>
        {#if hasRetries}
          {#each retryGrouped as g (g.kind === 'retry-group' ? g.id : g.entry.item.id)}
            {#if g.kind === 'single'}{@render entryRow(g.entry)}{:else}<RuntimeRetryGroup group={g} {entryRow} />{/if}
          {/each}
        {:else if earlier > 0}
          {@const earlierOpen = openedEarlier.has(row.id)}
          {@const earlierCap = earlierCaps.get(row.id) ?? 40}
          {@const earlierHidden = Math.max(0, earlier - earlierCap)}
          <details class="rt-earlier" open={earlierOpen} ontoggle={(e) => { const on = (e.currentTarget as HTMLDetailsElement).open; if (on) openedEarlier.add(row.id); else openedEarlier.delete(row.id); }} data-testid="runtime-earlier-steps">
            <summary>{earlier} earlier steps <Icon name="chevronRight" size={12} /></summary>
            {#if earlierOpen}
              {#if earlierHidden > 0}
                <button type="button" class="rt-more" onclick={() => earlierCaps.set(row.id, earlierCap + 50)}>Show {Math.min(50, earlierHidden)} earlier ({earlierHidden} hidden)</button>
              {/if}
              {#each row.parts.slice(earlierHidden, earlier) as part (part.kind === 'group' ? part.id : part.entry.item.id)}{@render workPart(part)}{/each}
            {/if}
          </details>
          {#each row.parts.slice(earlier) as part (part.kind === 'group' ? part.id : part.entry.item.id)}{@render workPart(part)}{/each}
        {:else}
          {#each row.parts as part (part.kind === 'group' ? part.id : part.entry.item.id)}{@render workPart(part)}{/each}
        {/if}
      </RuntimeWorkFold>
    </div>
  {/if}
  {#if changesByRow.get(row.kind === 'message' ? row.item.id : row.id)}
    <RuntimeTurnChanges files={changesByRow.get(row.kind === 'message' ? row.item.id : row.id)!} {onopendiff} />
  {/if}
{/each}
{#if proposalCompare.modalOpen && ProposalCompareModal.component}
  <ProposalCompareModal.component onopenorigin={(tid, turnId) => { proposalCompare.close(); requestTurnFocus(tid, turnId); threads.selectThread(tid); }} onclose={() => proposalCompare.close()} />
{/if}

<style>
  .rt-raw-json { margin-block-start: 8px; color: var(--text-dim); font-size: var(--fs-xs); }
  .rt-raw-json summary { cursor: pointer; }
  .rt-raw-json pre { overflow: auto; max-block-size: 20rem; }
  .rt-user {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 6px;
    padding-block-end: 12px;
  }
  /* Turns breathe (--sp-9 between them); a turn's parts sit --sp-5 apart. */
  .rt-user:not(:first-child) {
    margin-block-start: var(--sp-9);
  }
  .rt-ctx-badges {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 4px;
    max-inline-size: 92%;
  }
  .rt-ctx-badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-inline-size: 240px;
    padding: 2px 8px;
    border: 1px solid var(--accent-line);
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent-text);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .rt-ctx-badge:hover:not(.static) {
    background: var(--accent-soft-strong);
  }
  .rt-ctx-badge.static {
    cursor: default;
  }
  /* The person's message: a calm right-aligned bubble in reading type. */
  .rt-bubble {
    max-inline-size: 82%;
    padding-block: var(--sp-3);
    padding-inline: var(--sp-5);
    border-radius: var(--radius-l);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-l);
    line-height: 1.6;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
  }
  /* The agent's answer: plain prose in reading type, no bubble, no gutter.
     Wide content (code, tables) scrolls inside the column, never widens it. */
  .rt-assistant {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    min-inline-size: 0;
    padding-block: var(--sp-2) var(--sp-5);
    color: var(--text);
    font-size: var(--fs-l);
    line-height: 1.6;
  }
  .rt-assistant :global(.md.md-body:not(.small)) {
    font-size: var(--fs-l);
    line-height: 1.6;
  }
  .rt-assistant :global(:is(pre, table)) {
    max-inline-size: 100%;
    overflow-x: auto;
  }
  .rt-assistant :global(table) {
    display: block;
  }
  .rt-assistant :global(:is(code, a.ref-chip)) {
    unicode-bidi: isolate;
  }
  .rt-assistant.streaming :global(.md > :last-child)::after {
    content: '▍';
    margin-inline-start: 2px;
    color: var(--text-dim);
  }
  .rt-day {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-block: 8px 14px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .rt-day::before,
  .rt-day::after {
    content: '';
    flex: 1;
    border-block-start: 1px solid var(--border);
  }
  /* A provider switch: the divider opens on what was handed over. */
  .rt-handoff > summary {
    list-style: none;
    cursor: pointer;
    min-block-size: 32px;
  }
  .rt-handoff > summary::-webkit-details-marker {
    display: none;
  }
  .rt-handoff > summary span {
    max-inline-size: 80%;
    overflow-wrap: anywhere;
    text-align: center;
  }
  .rt-handoff > summary:hover,
  .rt-handoff[open] > summary {
    color: var(--text);
  }
  .rt-handoff > summary:focus-visible {
    outline: 2px solid var(--accent-line);
    outline-offset: 2px;
    border-radius: var(--radius-m);
  }
  .rt-handoff-note {
    margin: 0 0 6px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .rt-handoff-text {
    margin: 0 0 14px;
    padding: 8px 10px;
    max-block-size: 320px;
    overflow: auto;
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  @media (pointer: coarse) {
    .rt-handoff > summary {
      min-block-size: 44px;
    }
  }
  .rt-setting {
    font-size: var(--fs-xs);
    text-align: center;
  }
  .rt-setting.refused {
    color: var(--text);
  }
  .rt-setting span {
    max-inline-size: 80%;
    overflow-wrap: anywhere;
  }
  .rt-msg-time { color: var(--text-dim); font-size: var(--fs-xs); font-weight: 400; line-height: 1.2; font-variant-numeric: tabular-nums; align-self: flex-start; }
  .rt-msg-foot > .rt-msg-time { align-self: center; padding-inline: 4px; }
  .rt-more, .rt-msg-act { display: inline-flex; align-items: center; gap: 4px; padding: 2px 6px; border: 0; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-xs); cursor: pointer; }
  .rt-more:hover, .rt-msg-act:hover { background: var(--hover); color: var(--text); }
  .rt-more:focus-visible, .rt-msg-act:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .rt-msg-foot { display: flex; align-items: center; gap: 6px; min-block-size: 20px; }
  .rt-user > .rt-msg-foot { align-self: flex-end; }
  /* The reading column's answers read as prose, not a tool panel: headings a
     step up with air above, lists with breathing room, tables borderless at
     body size with hairline rows, code blocks framed by one hairline with a
     quiet header (compare T3 Code). The chat Markdown stays as it is elsewhere. */
  .rt-assistant :global(.md :is(h1, h2)) { margin: 1.1em 0 0.4em; font-size: var(--fs-l); font-weight: 600; line-height: 1.35; }
  .rt-assistant :global(.md :is(h3, h4, h5, h6)) { margin: 1em 0 0.35em; font-size: var(--fs-m); font-weight: 600; }
  .rt-assistant :global(.md > :first-child) { margin-block-start: 0; }
  .rt-assistant :global(.md li + li) { margin-block-start: 0.3em; }
  .rt-assistant :global(.md :is(ul, ol)) { margin: 0.3em 0 0.8em; }
  .rt-assistant :global(.md table) {
    display: table;
    inline-size: 100%;
    margin: 0.6em 0 1em;
    border: 0;
    border-radius: 0;
    font-size: inherit;
  }
  .rt-assistant :global(.md :is(th, td)) { padding-block: 8px; padding-inline: 0 12px; border-inline-end: 0; border-bottom: 1px solid var(--border); }
  .rt-assistant :global(.md th) { background: none; color: var(--text); font-weight: 600; }
  .rt-assistant :global(.md tbody tr:nth-child(even)) { background: none; }
  .rt-assistant :global(.md tbody tr:last-child > *) { border-bottom: 1px solid var(--border); }
  .rt-assistant :global(.md .code-block) { margin: 0.6em 0 1em; border-color: var(--border); background: none; }
  .rt-assistant :global(.md .code-block .code-head) { background: none; border-bottom-color: var(--border); }
  .rt-assistant :global(.md .code-lang) { font-weight: 500; color: var(--text-dim); letter-spacing: 0; }
  /* A message's time and actions show on hover / focus with a pointer, and
     on touch when the message is tapped (tapMeta.ts) — in the accessibility
     tree either way; a touch screen does not spend a line per turn on them. */
  @media (hover: none) {
    :is(.rt-user, .rt-assistant):not(:global(.meta-on)) > .rt-msg-foot {
      position: absolute;
      inline-size: 1px;
      block-size: 1px;
      overflow: hidden;
      clip-path: inset(50%);
      white-space: nowrap;
    }
  }
  @media (hover: hover) {
    .rt-msg-act,
    .rt-msg-foot > .rt-msg-time {
      opacity: 0;
    }
    :is(.rt-user, .rt-assistant):is(:hover, :focus-within) :is(.rt-msg-act, .rt-msg-foot > .rt-msg-time),
    .rt-msg-act:focus-visible {
      opacity: 1;
    }
  }
  @media (hover: hover) and (prefers-reduced-motion: no-preference) {
    .rt-msg-act,
    .rt-msg-foot > .rt-msg-time {
      transition: opacity var(--dur-fast) ease;
    }
  }
  @media (pointer: coarse) {
    .rt-more,
    .rt-msg-act {
      min-block-size: var(--hit-min);
      padding-inline: 10px;
    }
  }
  .rt-earlier > summary {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    min-block-size: 28px;
    color: var(--text-dim);
    font-size: var(--fs-m);
    list-style: none;
    cursor: pointer;
  }
  .rt-earlier > summary::-webkit-details-marker {
    display: none;
  }
  .rt-earlier > summary:hover {
    color: var(--text);
  }
  .rt-earlier > summary:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  .rt-earlier[open] > summary > :global(svg) {
    transform: rotate(90deg);
  }
  .rt-work {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
    padding-block-end: var(--sp-4);
  }
  /* Virtualize the live tail. Measure paged windows once to avoid WebKit resize feedback. */
  :is(.rt-user, .rt-assistant, .rt-work, :global(.rt-from)) {
    content-visibility: auto;
    contain-intrinsic-size: auto 120px;
    contain: layout style;
  }
  :global(.rt-scroll[data-paged]) :is(.rt-user, .rt-assistant, .rt-work, :global(.rt-from)),
  :is(.rt-user, .rt-assistant, .rt-work, :global(.rt-from)):nth-last-child(-n+4),
  .rt-assistant.streaming {
    content-visibility: visible;
  }
</style>
