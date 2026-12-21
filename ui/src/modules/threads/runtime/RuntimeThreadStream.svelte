<script lang="ts">
  // Extracted timeline stream viewport for RuntimeThread.svelte so RuntimeThread
  // stays cleanly under 800 LOC with identical scroll, windowing, and follow behavior.
  import type { ComponentProps, Snippet } from 'svelte';
  import type { ApprovalDecision, MessageAttachment, TurnItem } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { ReadingAnchor } from '../../../lib/readingAnchor';
  import { ui } from '../../../lib/stores/ui.svelte';
  import type { AgentTask } from './agentTasks';
  import { timelineRowKey } from './follow';
  import type { RuntimeProjection } from './projection';
  import RuntimeFollow from './RuntimeFollow.svelte';
  import RuntimeHistoryBar from './RuntimeHistoryBar.svelte';
  import RuntimeTimelineRows from './RuntimeTimelineRows.svelte';
  import RuntimeTurnStatus from './RuntimeTurnStatus.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import type { TimelineRow, TurnOutcome } from './timeline';
  import type { FailureView } from './turnFailure';

  interface Props {
    sessionId: string;
    workspaceId?: string | null;
    readingScope: string;
    positionScope: string;
    projection: RuntimeProjection | null;
    rows: TimelineRow[];
    visibleRows: TimelineRow[];
    windowStart: number;
    windowEnd: number;
    newerCount: number;
    loadError: string | null;
    staleError: string | null;
    loadingOlder: boolean;
    isFlowRoot: boolean;
    isFlowSession: boolean;
    showInlineFlow: boolean;
    showTimeline?: boolean;
    agentName: string;
    agentChatId: string | null;
    cwd: string | null;
    hideItemId: string | null;
    closed: boolean;
    readOnly: boolean;
    workingFor: string | null;
    ownTurn: boolean;
    background: AgentTask[];
    outcome: TurnOutcome | null;
    failure: FailureView | null;
    failedQuiet: boolean;
    reopening: boolean;
    statusDisabled: boolean;
    liveSeq: number;
    messageIds: string[];
    needsText: string | null;
    holdFrom: string | null;
    flowStoryView: ComponentProps<typeof LazyMount>['lazy'];
    scroller: HTMLDivElement | null;
    streamEl: HTMLDivElement | null;
    followRef: ReturnType<typeof RuntimeFollow> | null;
    onrespond: (requestId: string, decision: ApprovalDecision) => Promise<void>;
    onedituser?: (m: Extract<TurnItem, { type: 'user_message' }>) => void;
    onopenpath?: (path: string, line?: number) => void;
    onopendiff?: (path: string) => void;
    formatAssistantText?: (item: Extract<TurnItem, { type: 'assistant_message' }>) => string;
    assistantFooter?: Snippet<[Extract<TurnItem, { type: 'assistant_message' }>]>;
    onprepended?: (before?: ReadingAnchor | null) => void;
    onshowearlier: (before?: ReadingAnchor | null) => void;
    onjumptostart: () => void;
    onshownewer: () => void;
    onlatest: () => void;
    onrevive?: () => void;
    onedit: (text: string, attachments?: readonly MessageAttachment[], plan?: boolean) => void;
    onrecover?: () => void;
    onresend?: (text: string, attachments?: readonly MessageAttachment[], plan?: boolean) => void;
  }

  let {
    sessionId, workspaceId, readingScope, positionScope, projection, rows, visibleRows,
    windowStart, windowEnd, newerCount, loadError, staleError, loadingOlder, isFlowRoot,
    isFlowSession, showInlineFlow, showTimeline = true, agentName, agentChatId, cwd, hideItemId, closed, readOnly,
    workingFor, ownTurn, background, outcome, failure, failedQuiet, reopening, statusDisabled,
    liveSeq, messageIds, needsText, holdFrom = $bindable(), flowStoryView,
    scroller = $bindable(), streamEl = $bindable(), followRef = $bindable(),
    onrespond, onedituser, onopenpath, onopendiff, formatAssistantText, assistantFooter,
    onprepended, onshowearlier, onjumptostart, onshownewer, onlatest, onrevive,
    onedit, onrecover, onresend,
  }: Props = $props();
</script>

<div class="rt-viewport">
  <div class="rt-scroll" class:isolated={!ui.overlayOpen} bind:this={scroller}>
    <div class="rt-stream" bind:this={streamEl} data-runtime-stream>
      <div class="rt-col" style:max-inline-size={showInlineFlow ? '1140px' : undefined}>
        <LoadState what="conversation" loading={!projection && !loadError} error={projection ? staleError : loadError} empty={!projection} onretry={() => runtimeViews.retry(sessionId)}>
          {#if isFlowRoot}<LazyMount lazy={flowStoryView} what="the flow’s story" variant="panel" props={{ sessionId, workspaceId: workspaceId ?? null }} />{/if}
          {#if rows.length === 0}
            {#if !isFlowRoot}<EmptyState
              icon="threads"
              title="Start the conversation"
              body="Replies, tool calls and approvals stream here as the agent works."
            />{/if}
          {:else if projection && showTimeline}
            <RuntimeHistoryBar
              {sessionId}
              hasOlder={projection.hasOlder}
              olderTurns={projection.olderTurns}
              {loadingOlder}
              totalRows={rows.length}
              {windowStart}
              mountedRows={visibleRows.length}
              {scroller}
              {streamEl}
              onreleasebottom={() => followRef?.releaseBottom()}
              {onprepended}
              {onshowearlier}
              {onjumptostart}
            />
            {#key readingScope}
              <RuntimeTimelineRows
                {sessionId}
                {readingScope}
                {projection}
                rows={visibleRows}
                liveItems={runtimeViews.liveItems.get(sessionId)}
                {isFlowSession}
                {agentName}
                {agentChatId}
                {cwd}
                {workspaceId}
                {onrespond}
                {hideItemId}
                {onedituser}
                {onopenpath}
                {onopendiff}
                {formatAssistantText}
                {assistantFooter}
              />
            {/key}
            {#if newerCount > 0}
              <div class="rt-newer">
                <span class="rt-newer-meta">Showing {windowStart + 1}–{windowEnd} of {rows.length}</span>
                <button type="button" class="btn small ghost" onclick={onshownewer}><Icon name="arrowDown" size={12} /> Show newer ({newerCount})</button>
                <button type="button" class="btn small ghost" onclick={onlatest}>Jump to latest</button>
              </div>
            {/if}
          {/if}
          <RuntimeTurnStatus
            {projection}
            {workingFor}
            {ownTurn}
            background={closed ? [] : background}
            {sessionId}
            {outcome}
            {failure}
            {agentName}
            revive={failedQuiet && !reopening && !readOnly ? onrevive : undefined}
            disabled={statusDisabled}
            {onedit}
            {onrecover}
            {onresend}
          />
        </LoadState>
      </div>
    </div>
  </div>
  <RuntimeFollow
    bind:this={followRef}
    {sessionId}
    readingScope={positionScope}
    {onlatest}
    hasNewer={newerCount > 0}
    scroller={showInlineFlow ? null : scroller}
    seq={Math.max(projection?.lastSequence ?? 0, liveSeq)}
    {messageIds}
    needs={needsText}
    firstRow={visibleRows[0] ? timelineRowKey(visibleRows[0]) : null}
    bind:holdFrom
  />
</div>

<style>
  .rt-viewport { position: relative; display: flex; flex: 1; flex-direction: column; min-block-size: 0; }
  .rt-scroll { flex: 1; min-block-size: 0; overflow-y: auto; scrollbar-gutter: stable both-edges; overflow-x: hidden; overflow-anchor: none; }
  .rt-scroll.isolated { contain: layout style paint; }
  .rt-col { display: flow-root; inline-size: 100%; max-inline-size: calc(var(--read-col) + 2 * var(--sp-6)); margin-inline: auto; padding-inline: var(--sp-6); padding-block: 16px 24px; }
  .rt-newer { display: flex; align-items: center; justify-content: center; flex-wrap: wrap; gap: 6px; padding-block: 12px 4px; }
  .rt-newer-meta { font-size: var(--fs-xs); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  @media (max-width: 640px) { .rt-col { padding-inline: 10px; } }
</style>
