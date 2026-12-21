<!--
  A subagent's approval or prioritized clarification question, answered in its parent:
  - When `dockHandlesApprovals` is false, renders approvals and questions directly.
  - When multiple child clarification questions compete, uses `clarificationPriority.ts`
    (OT-03.09) to rank them by dependency unblock impact and lets the parent promote
    any request to top priority.
-->
<script lang="ts">
  import { untrack } from 'svelte';
  import { isTouchFirst } from '../../../lib/enterSends';
  import Icon from '../../../lib/components/Icon.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../../lib/components/ProviderIcon.svelte';
  import type { ApprovalDecision } from '../../../lib/api/types';
  import { toastError } from '../../../lib/toastError';
  import { threads } from '../threadsStore.svelte';
  import { collectChildAttention } from './childAttention';
  import { waitingChildViews } from './childThreads';
  import { promoteClarificationPriority } from './clarificationPriority';
  import { councilOf } from './council';
  import { mcpAsks } from './mcpAsks.svelte';
  import RuntimeApprovalRow from './RuntimeApprovalRow.svelte';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { QuestionCardView } from '../threadLazy.svelte';

  let {
    sessionId,
    onanswered,
    dockHandlesApprovals = false,
    manualPriorityOrder = $bindable<string[]>([]),
  }: {
    sessionId: string;
    onanswered: () => void;
    /** True when RuntimeAttentionDock already surfaces pending child items. */
    dockHandlesApprovals?: boolean;
    /** Parent's manual clarification priority overrides (OT-03.09). */
    manualPriorityOrder?: string[];
  } = $props();
  let card = $state<HTMLDivElement | null>(null);

  function restoreFocus(): void {
    if (!isTouchFirst() && (document.activeElement === document.body || card?.contains(document.activeElement))) {
      onanswered();
    }
  }

  const comparing = $derived.by(() => {
    const group = councilOf(runtimeThreads.get(sessionId))?.id;
    const panes = threads.paneIds;
    return group && panes.length > 1 && panes.includes(sessionId) &&
      panes.every((id) => councilOf(runtimeThreads.get(id))?.id === group) ? group : null;
  });

  const waitingIds = $derived(
    runtimeThreads
      .childrenOf(sessionId)
      .filter((k) => {
        if (!comparing) return true;
        const peer = councilOf(k);
        return peer?.role !== 'seat' || peer.id !== comparing;
      })
      .filter((k) => k.status === 'awaiting_permission' || mcpAsks.waiting(k.id))
      .map((k) => k.id)
      .join(','),
  );
  const waiting = $derived(waitingIds ? waitingIds.split(',').flatMap((id) => runtimeThreads.get(id) ?? []) : []);
  const updateChildren = waitingChildViews((id) => runtimeViews.open(id));
  $effect(() => {
    const ids = waitingIds ? waitingIds.split(',') : [];
    untrack(() => updateChildren(ids));
  });
  $effect(() => () => updateChildren([]));

  const escalated = $derived(runtimeThreads.get(sessionId)?.status !== 'working');
  const collected = $derived(
    collectChildAttention({
      parentSessionId: sessionId,
      children: waiting,
      projections: runtimeViews.projections,
      mcpRowsFor: (childId) => mcpAsks.rows(childId),
      escalated,
      manualClarificationOrder: manualPriorityOrder,
    }),
  );

  const clarificationPlan = $derived(collected.clarificationPlan);
  const showPriorityQueue = $derived(clarificationPlan.ordered.length > 1);
  const fallbackItems = $derived(
    dockHandlesApprovals
      ? []
      : collected.entries.map((entry) => ({
          kid: runtimeThreads.get(entry.childId),
          entry,
        })).filter((x) => !!x.kid),
  );
  let at = $state(0);
  const cur = $derived(fallbackItems.length ? fallbackItems[Math.min(at, fallbackItems.length - 1)] : null);
  const curId = $derived(cur ? cur.entry.dockId : '');

  function promote(requestId: string): void {
    manualPriorityOrder = promoteClarificationPriority(manualPriorityOrder, requestId);
    at = 0;
  }

  async function answer(requestId: string, decision: ApprovalDecision): Promise<void> {
    if (!cur) return;
    try {
      const hadFocus = card?.contains(document.activeElement);
      const kid = cur.entry.childId;
      const rawId = cur.entry.rawRequestId;
      await mcpAsks.respond(rawId, decision, () => runtimeThreads.respond(kid, rawId, decision));
      if (hadFocus) restoreFocus();
    } catch (e) {
      toastError('Couldn’t answer the approval', e);
    }
  }
</script>

{#if showPriorityQueue}
  <div class="ca ca-priority" role="region" aria-label="Child clarification priority" data-testid="runtime-clarification-priority">
    <div class="ca-head">
      <Icon name="comment" size={13} />
      <span class="ca-title ellipsis"><strong>Child clarifications ({clarificationPlan.ordered.length})</strong> · ordered by dependency impact</span>
    </div>
    <ol class="ca-rank-list">
      {#each clarificationPlan.ordered as item (item.request.id)}
        <li class="ca-rank-row" class:blocker={item.isRootBlocker} data-testid="clarification-priority-row">
          <span class="ca-rank-num">#{item.rank}</span>
          <span class="ca-rank-who">{item.request.childTitle}</span>
          <span class="ca-rank-q ellipsis" dir="auto">{item.request.question}</span>
          <span class="ca-rank-badge" class:warn={item.hasCycleWarning} class:accent={item.isRootBlocker}>{item.priorityBadge}</span>
          {#if item.rank > 1}
            <button
              type="button"
              class="btn small ghost"
              data-testid="clarification-promote-{item.request.id}"
              onclick={() => promote(item.request.id)}
            >
              Prioritize
            </button>
          {/if}
        </li>
      {/each}
    </ol>
  </div>
{/if}

{#if cur && cur.kid}
  {@const what = cur.entry.question ? 'Question from' : 'Approval needed from'}
  <div class="ca" bind:this={card} role="region" aria-label="{what} {cur.kid.title}" data-testid={cur.entry.question ? 'runtime-child-question' : 'runtime-child-approval'} data-child={cur.kid.id}>
    <div class="ca-head">
      {#if hasProviderIcon(cur.kid.provider)}<ProviderIcon provider={cur.kid.provider} size={13} />{:else}<Icon name="shield" size={13} />{/if}
      <span class="ca-title ellipsis" dir="auto"><strong>{what} {cur.kid.title}</strong></span>
      {#if fallbackItems.length > 1}
        <button type="button" class="btn small ghost" data-testid="runtime-child-approval-next" onclick={() => (at = (at + 1) % fallbackItems.length)}>{Math.min(at, fallbackItems.length - 1) + 1} of {fallbackItems.length}</button>
      {/if}
    </div>
    {#key curId}
      {#if cur.entry.approval}
        <RuntimeApprovalRow approval={cur.entry.approval} onrespond={answer} docked />
      {:else if cur.entry.question}
        {#if QuestionCardView.component}<QuestionCardView.component request={cur.entry.question} sessionId={cur.kid.id} agent={cur.kid.title} onanswered={restoreFocus} docked />{/if}
      {/if}
    {/key}
  </div>
{/if}

<style>
  .ca {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-inline: 12px;
    padding: 8px 12px;
    border: 1px solid var(--warning);
    border-radius: var(--radius-l);
    background: var(--surface);
  }
  .ca-priority {
    border-color: var(--border-strong);
  }
  .ca-head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    font-size: var(--fs-m);
  }
  .ca-title {
    flex: 1;
    min-inline-size: 0;
  }
  .ca-rank-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .ca-rank-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ca-rank-num { font-weight: 600; color: var(--text); flex-shrink: 0; }
  .ca-rank-who { font-weight: 600; color: var(--text); flex-shrink: 0; }
  .ca-rank-q { flex: 1; min-inline-size: 0; }
  .ca-rank-badge {
    padding: 2px 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .ca-rank-badge.accent { background: var(--accent-soft); color: var(--accent-text); }
  .ca-rank-badge.warn { background: var(--warning-soft); color: var(--warning); }
</style>
