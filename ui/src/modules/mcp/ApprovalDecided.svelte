<script lang="ts">
  // The last line of a request nobody has to decide any more.
  import ApprovalOutcome from '../../lib/components/ApprovalOutcome.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import type { McpApproval } from '../../lib/api/types';
  import { runStateLabel } from '../../lib/labels';

  let { approval: a, who }: { approval: McpApproval; who: (id: string | null | undefined) => string } = $props();
</script>

{#if a.status === 'approved' || a.status === 'denied' || a.status === 'consumed'}
  <!-- `consumed` = approved and then used by the call. -->
  <div class="decided" title={a.decided_by ?? undefined}>
    <ApprovalOutcome outcome={a.status === 'denied' ? 'denied' : 'approved'} by={a.decided_by ? who(a.decided_by) : null} at={a.decided_at} note={a.decision_note} />
  </div>
{:else if a.status === 'expired'}
  <div class="decided">
    <ApprovalOutcome outcome="expired" at={a.expires_at ?? a.decided_at} note={a.decision_note} />
  </div>
{:else}
  <!-- Canceled (or a state this build doesn't know): the same one-line
       outcome shape as ApprovalOutcome — word · by · when · note. -->
  <div class="decided outcome-line">
    <span title={a.decided_by ?? undefined}>{runStateLabel(a.status)}{a.decided_by ? ` by ${who(a.decided_by)}` : ''}</span>
    {#if a.decided_at}<span aria-hidden="true">·</span><RelTime iso={a.decided_at} />{/if}
    {#if a.decision_note}<span aria-hidden="true">·</span><span class="note">“{a.decision_note}”</span>{/if}
  </div>
{/if}

<style>
  .decided {
    margin-top: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .outcome-line {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 6px;
  }
  .note {
    overflow-wrap: anywhere;
  }
</style>
