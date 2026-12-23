<script lang="ts">
  // The Runs tab's foot (goal.md §5.2): "Older goal loops (n)", only when the
  // workspace has loops from before goals were folded into Workflows. No loop
  // is made any more, so the shared list is read once per workspace (the
  // Older goal loops page reuses it) instead of on every Workflows visit. The
  // store loads on demand, off the Workflows first paint.
  import { router } from '../../../lib/router.svelte';

  import { loops } from '../../../lib/stores/loops.svelte';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';

  let { workspaceId }: { workspaceId: string } = $props();

  $effect(() => {
    if (loops.listWs !== workspaceId) void loops.loadList(workspaceId);
  });
  // Its histories can still be deleted, here or in another window.
  useResourceSync({ kinds: ['goal_loop'], workspaceId: () => workspaceId, refetch: () => loops.refreshList(workspaceId) });
  const count = $derived(loops.listWs === workspaceId ? loops.list.length : 0);
</script>

{#if count > 0}
  <button type="button" class="older" data-testid="wf-older-loops" onclick={() => router.go('loops')}>Older goal loops ({count})</button>
{/if}

<style>
  .older {
    align-self: center;
    padding: var(--sp-2) var(--sp-4);
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .older:hover {
    text-decoration: underline;
  }
</style>
