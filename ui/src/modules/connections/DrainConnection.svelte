<script lang="ts">
  import { untrack } from 'svelte';
  import type { Connection } from '../../lib/api/types';
  import { database } from '../../lib/stores/database.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { closeDbWithGuard } from '../../lib/database/conn-close';
  import { toasts } from '../../lib/toast.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { toastError } from '../../lib/toastError';
  import { pendingTabs } from './connectionRoutes';

  let { profile, onclose }: { profile: Connection; onclose: () => void } = $props();
  const current = untrack(() => connectionList.captureRevision(profile));
  const epoch = untrack(() => database.epochs.of(profile.id));
  const sameSession = $derived(current() && database.epochs.live(profile.id, epoch) && database.openConnIds.includes(profile.id));
  const waiting = $derived(pendingTabs(profile.id, database.openQueryTabs()));
  let approved = $state(false);
  let closing = $state(false);

  $effect(() => {
    if (!approved || closing || !sameSession || waiting.length) return;
    closing = true;
    untrack(() => void finish());
  });

  async function finish() {
    try {
      let retry = false;
      await closeDbWithGuard(profile.id, () => {
        retry = !sameSession || waiting.length > 0;
        return !retry;
      });
      if (retry) { closing = false; return; }
      if (!database.openConnIds.includes(profile.id)) toasts.success('Connection closed', profile.name);
    } catch (error) {
      toastError('Couldn’t close the connection', error);
    } finally { if (closing) onclose(); }
  }
</script>

<Modal title="Close {profile.name} when idle" {onclose} dismissable={!closing}>
  <p>Wait for this workbench’s queries to finish before closing the database. You can cancel the wait. Other connections stay open.</p>
  <div role="status">
    {#if !sameSession}The session changed. Open the current profile to try again.
    {:else if waiting.length}{waiting.length} {waiting.length === 1 ? 'query' : 'queries'} in progress
    {:else}No queries in progress{/if}
  </div>
  {#each waiting as name}<p>{name}</p>{/each}
  {#snippet footer()}
    <button type="button" class="btn" disabled={closing} onclick={onclose}>{approved ? 'Cancel wait' : 'Cancel'}</button>
    {#if !approved}
      <button type="button" class="btn primary" disabled={!sameSession} onclick={() => approved = true}>Close when idle</button>
    {/if}
  {/snippet}
</Modal>
<style>
  p { overflow-wrap: anywhere; font-size: var(--fs-s); }
</style>
