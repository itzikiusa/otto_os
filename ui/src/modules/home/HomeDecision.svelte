<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
  import ApprovalActions from '../../lib/components/ApprovalActions.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { McpApproval } from '../../lib/api/types';
  import { today } from './today.svelte';

  let { approval, review }: { approval: McpApproval; review: (() => void) | null } = $props();
  const busy = $derived(approvalFeed.busy[approval.id] ?? today.deciding[approval.id] ?? null);
  const blocked = $derived(!today.canDecideApproval(approval));
  const stale = $derived(today.failedSources.includes('approvals'));
  let storageError = $state(false);
  const error = $derived(storageError ? 'Couldn’t snooze this request. Check device storage and retry.'
    : today.decideErrors[approval.id] || (stale ? 'Refresh the request before deciding.' : ''));
</script>

<div class="decision">
  <div class="choices">
    <button type="button" class="icon-btn" disabled={!!busy} title="Snooze 15 min" aria-label={'Snooze ' + approval.title + ' for 15 minutes'}
      onclick={() => storageError = !approvalFeed.setLater('approval:' + approval.id, true)}><Icon name="clock" size={14} /></button>
    {#if review}
      <button type="button" class="btn small" onclick={review}>Review message</button>
    {:else}
      <ApprovalActions
        size="small" quietDeny {busy} disabled={blocked || stale}
        disabledReason={stale ? error : today.decideBlockedReason(approval)}
        denyTarget={approval.title} denyTitle="Deny approval request"
        testid={'home-approval-' + approval.id}
        onapprove={() => void today.decideApproval(approval, true)}
        ondeny={(reason) => void today.decideApproval(approval, false, reason)}
      />
    {/if}
  </div>
  {#if error}
    <p use:announceShown={{ text: error, assertive: true }}>{error}</p>
  {:else if blocked && !review}
    <p class="hint">{today.decideBlockedReason(approval)}</p>
  {/if}
</div>

<style>
  .decision { display: flex; flex-direction: column; align-items: flex-end; }
  .choices { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); justify-content: end; }
  p { max-inline-size: 40ch; margin: var(--sp-2) 0 0; text-align: end; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
  .hint { color: var(--text-dim); }
</style>
