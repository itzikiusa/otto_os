<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
  import ApprovalActions from '../../lib/components/ApprovalActions.svelte';
  import type { McpApproval } from '../../lib/api/types';
  import BuildPicker from './BuildPicker.svelte';
  import { today } from './today.svelte';

  let { approval, review }: { approval: McpApproval; review: (() => void) | null } = $props();
  const busy = $derived(approvalFeed.busy[approval.id] ?? today.deciding[approval.id] ?? null);
  const blocked = $derived(!today.canDecideApproval(approval));
  const stale = $derived(today.verifying || today.failedSources.includes('approvals'));
  let storageError = $state(false);
  const error = $derived(storageError ? 'Couldn’t snooze this request. Check device storage and retry.'
    : today.decideErrors[approval.id] || (today.failedSources.includes('approvals') ? 'Refresh the request before deciding.' : ''));
</script>

<div class="decision">
  <div class="choices">
    <button type="button" class="btn small ghost" disabled={!!busy} aria-label={'Snooze ' + approval.title + ' for 15 minutes'}
      onclick={() => storageError = !approvalFeed.setLater('approval:' + approval.id, true)}>Snooze 15 min</button>
    {#if !busy && !stale}<BuildPicker id={'approval:' + approval.id} expires={approval.expires_at} />{/if}
    {#if review}
      <button type="button" class="btn" disabled={stale} onclick={review}>Review message</button>
    {:else}
      <ApprovalActions
        size="small" {busy} disabled={blocked || stale}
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
  {:else if today.verifying}
    <p class="hint">Checking the latest decision…</p>
  {:else if blocked && !review}
    <p class="hint">{today.decideBlockedReason(approval)}</p>
  {/if}
</div>

<style>
  .decision { padding-inline: var(--sp-5); }
  .choices { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); justify-content: end; }
  p { margin: var(--sp-2) 0 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
  .hint { color: var(--text-dim); }
</style>
