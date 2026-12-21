<script lang="ts">
  import { onMount } from 'svelte';
  import { accessApi } from '../../lib/api/access';
  import { type ApprovalInventory, approvalGroups } from '../../lib/accessReview';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../lib/loadError';
  let {onclose}: {onclose: () => void} = $props();
  let inventory = $state.raw<ApprovalInventory | null>(null);
  let error = $state('');
  let moreError = $state('');
  let fetching = $state(false);
  let loading = $state(false);
  async function load() {
    if (loading || fetching) return;
    loading = true;
    error = '';
    moreError = '';
    inventory = null;
    try {
      inventory = await accessApi.queue();
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      loading = false;
    }
  }
  async function loadMore() {
    const previous = inventory;
    if (!previous?.next || fetching || loading) return;
    fetching = true;
    moreError = '';
    try {
      const page = await accessApi.queue(previous.next);
      inventory = { ...page, pending: [...previous.pending, ...page.pending] };
    } catch (e) {
      moreError = loadErrorText(e);
    } finally {
      fetching = false;
    }
  }
  onMount(() => { void load(); });
</script>

<Modal title="Access review" width={620} {onclose}>
  <LoadState what="access review" empty={!inventory} {loading} {error} onretry={load}>
    {#if inventory}
      <section>
        <h3>Pending database approvals · {inventory.pending.length}{inventory.more ? '+' : ''}</h3>
        <p>Grouped by environment and resource owner. Each approval needs a person other than the author with access to all targets.</p>
        {#each approvalGroups(inventory) as [group, entries]}
          <h4>{group}</h4>
          {#each entries as row}
            <div class="target">
              <strong>{row.name}</strong> · {row.id}
              {#if !row.eligible}<p class="warning">No eligible independent approver</p>{/if}
              {#if row.freeze}<p class="warning">Active change freeze blocks this executor</p>{/if}
              {#if row.readOnly}<p class="warning">Execution unavailable on this profile</p>{/if}
            </div>
          {/each}
        {:else}
          <p>No database changes await approval.</p>
        {/each}
        {#if inventory.next}
          <LoadState what="more approvals" variant="compact" loading={fetching} error={moreError} empty={fetching || !!moreError} onretry={loadMore}>
            <button class="btn small" onclick={loadMore}>Show more approvals</button>
          </LoadState>
        {/if}
      </section>
      <section>
        {#if inventory.reconnect?.length}
          <h3>Reconnect after enforcement</h3>
          <p>Restart clients launched before the dates below through Otto. External restarts cannot be verified here.</p>
          {#each inventory.reconnect as server}
            <div class="target">
              <strong>{server.name}</strong> · {server.workspace}
              <p>Enforcement revision {server.revision} · {new Date(server.at).toLocaleString()}</p>
            </div>
          {/each}
        {/if}
        <h3>Direct MCP integrations · {inventory.direct.length}</h3>
        {#each inventory.direct as server}
          <div class="target"><strong>{server.name}</strong> · {server.workspace} · {server.enabled ? 'Enabled' : 'Disabled'}</div>
        {:else}
          <p>No saved direct integrations await migration.</p>
        {/each}
        {#if inventory.direct.length}
          <p>Stop running clients, enable governed access in MCP, then reconnect through Otto. Detached processes and external credential copies remain outside Otto’s control.</p>
        {/if}
      </section>
    {/if}
  </LoadState>
  {#snippet footer()}
    {#if !error}
      <button class="btn" disabled={loading || fetching} onclick={load}>Refresh</button>
    {/if}
    <button class="btn primary" onclick={onclose}>Done</button>
  {/snippet}
</Modal>

<style>
  section { font-size: var(--fs-s); overflow-wrap: anywhere; }
  section + section { margin-block-start: 20px; }
  h3, h4 { margin-block: 12px 4px; font-size: var(--fs-m); }
  p { line-height: 1.5; margin-block: 4px; color: var(--text-dim); }
  .target { border-block-start: 1px solid var(--border); padding-block: 8px; }
  .warning { color: var(--warning); }
</style>
