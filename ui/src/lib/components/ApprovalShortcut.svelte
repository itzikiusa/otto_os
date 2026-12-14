<script lang="ts">
  // The bell and Agents both disclose the current workspace's requests in
  // the same inbox. Neither opening the inbox nor reading a notice decides one.
  import { router } from '../router.svelte';
  import { approvalFeed } from '../stores/approvalFeed.svelte';
  import { ws } from '../stores/workspace.svelte';
  import { lightMode } from '../lightMode.svelte';

  let { close }: { close?: () => void } = $props();
  const approvals = $derived(approvalFeed.inWorkspace(ws.currentId));
  function open() {
    close?.();
    router.go('home/needs');
  }
</script>

{#if approvals.length && !lightMode.active}
  <button type="button" class="btn small" title={approvals.length === 1 ? approvals[0].title : 'Review on Home'}
    data-testid="approval-shortcut" onclick={open}>
    {approvals.length} {approvals.length === 1 ? 'approval' : 'approvals'}
  </button>
{/if}
