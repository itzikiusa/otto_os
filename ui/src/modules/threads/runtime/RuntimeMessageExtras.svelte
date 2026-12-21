<script lang="ts">
  // Compact inline badges & message actions extracted from RuntimeTimelineRows.svelte
  // so RuntimeTimelineRows stays well under 800 LOC:
  // - OT-03.16: Attachment audit badge (opened/unopened/unsupported)
  // - OT-03.12: Consecutive turn tool access delta strip
  // - OT-03.14 / OT-03.15 / OT-03.22: Pin, Compare, Clarify assistant actions
  import Icon from '../../../lib/components/Icon.svelte';
  import type { AttachmentAuditReport } from './attachmentAudit';
  import type { ConsecutiveTurnAccessDiff } from './toolAccessDiff';
  import { pinnedAnswers } from './pinnedAnswer.svelte';
  import { proposalCompare } from './proposalCompareStore.svelte';
  import { requestReviewClarification } from './runtimeMessageActions';

  interface Props {
    part: 'user-meta' | 'assistant-actions';
    sessionId: string;
    agentName?: string;
    itemId?: string;
    turnId?: string;
    text?: string;
    attAudit?: AttachmentAuditReport | null;
    turnDiff?: ConsecutiveTurnAccessDiff | null;
  }
  let {
    part,
    sessionId,
    agentName = '',
    itemId = '',
    turnId = '',
    text = '',
    attAudit = null,
    turnDiff = null,
  }: Props = $props();

  const isPinned = $derived(part === 'assistant-actions' && pinnedAnswers.forThread(sessionId)?.itemId === itemId);
  const isComparing = $derived(part === 'assistant-actions' && proposalCompare.isSelected(sessionId, turnId));
</script>

{#if part === 'user-meta'}
  {#if attAudit}
    <div class="rt-att-audit" data-testid="runtime-attachment-audit" data-unopened={attAudit.unopenedCount}>
      {#if !attAudit.providerSupportsInspection}
        <span class="rt-audit-pill">Attachment open status unavailable for {attAudit.provider}</span>
      {:else if attAudit.unopenedCount > 0}
        <span class="rt-audit-pill warn">{attAudit.summary}</span>
        {#each attAudit.rows.filter((r) => r.status === 'unopened') as ur (ur.attachmentId)}
          <span class="rt-audit-pill warn" title={ur.notice ?? undefined}>{ur.name} · unopened</span>
        {/each}
      {:else}
        <span class="rt-audit-pill ok">All {attAudit.rows.length} opened</span>
      {/if}
    </div>
  {/if}
  {#if turnDiff}
    <div class="rt-access-diff" data-testid="runtime-tool-access-diff" title="Tool access comparison vs turn #{turnDiff.fromTurnNumber}">
      <Icon name="shield" size={12} />
      <span>Turn #{turnDiff.toTurnNumber} access: {turnDiff.summary}</span>
      {#if turnDiff.newlyAllowedTools.length > 0}<span class="rt-diff-tag ok">+{turnDiff.newlyAllowedTools.join(', ')}</span>{/if}
      {#if turnDiff.newlyDeniedTools.length > 0}<span class="rt-diff-tag warn">denied: {turnDiff.newlyDeniedTools.join(', ')}</span>{/if}
      {#if turnDiff.unexpectedAllowedTools.length > 0}<span class="rt-diff-tag danger">unexpected: {turnDiff.unexpectedAllowedTools.join(', ')}</span>{/if}
    </div>
  {/if}
{:else}
  <button
    type="button"
    class="rt-msg-act"
    aria-pressed={isPinned}
    title={isPinned ? 'Unpin this answer' : 'Pin this answer above the composer'}
    data-testid="runtime-pin-answer"
    onclick={() => isPinned ? pinnedAnswers.unpin(sessionId) : pinnedAnswers.pin({ threadId: sessionId, turnId, itemId, agentLabel: agentName, text })}
  >
    <Icon name="pin" size={12} /><span>{isPinned ? 'Pinned' : 'Pin'}</span>
  </button>
  <button
    type="button"
    class="rt-msg-act"
    aria-pressed={isComparing}
    title="Select two answers to compare disputed claims"
    data-testid="runtime-compare-answer"
    onclick={() => proposalCompare.toggle({ threadId: sessionId, turnId, agentLabel: agentName, text })}
  >
    <Icon name="columns" size={12} /><span>{isComparing ? `Selected (${proposalCompare.selected.length}/2)` : 'Compare'}</span>
  </button>
  <button
    type="button"
    class="rt-msg-act"
    title="Request clarification on this answer"
    data-testid="runtime-request-clarification"
    onclick={() => void requestReviewClarification({ currentThreadId: sessionId, sourceThreadId: sessionId, sourceTurnId: turnId, quotedResult: text })}
  >
    <Icon name="comment" size={12} /><span>Clarify</span>
  </button>
{/if}

<style>
  .rt-msg-act { display: inline-flex; align-items: center; gap: 4px; padding: 2px 6px; border: 0; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-xs); cursor: pointer; }
  .rt-msg-act:hover { background: var(--hover); color: var(--text); }
  .rt-msg-act:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .rt-att-audit { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 4px; font-size: var(--fs-xs); }
  .rt-audit-pill { padding: 2px 6px; border-radius: 999px; background: var(--surface-2); color: var(--text-dim); }
  .rt-audit-pill.warn { background: var(--warning-soft); color: var(--warning); }
  .rt-audit-pill.ok { background: var(--success-soft); color: var(--success); }
  .rt-access-diff { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; padding: 2px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); }
  .rt-diff-tag { padding: 2px 6px; border-radius: 999px; font-family: var(--font-mono); }
  .rt-diff-tag.ok { background: var(--success-soft); color: var(--success); }
  .rt-diff-tag.warn { background: var(--warning-soft); color: var(--warning); }
  .rt-diff-tag.danger { background: var(--danger-soft); color: var(--danger); }
</style>
