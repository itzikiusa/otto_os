<script lang="ts">
  // The Runs tab's foot (goal.md §5.2): "Older goal loops (n)", only when the
  // workspace has loops from before goals were folded into Workflows. No loop
  // is made any more, so the shared list is read once per workspace (the
  // Older goal loops page reuses it) instead of on every Workflows visit. The
  // store loads on demand, off the Workflows first paint.
  import { router } from '../../../lib/router.svelte';

  type LoopsStore = (typeof import('../../../lib/stores/loops.svelte'))['loops'];
  let loops = $state.raw<LoopsStore | null>(null);
  void import('../../../lib/stores/loops.svelte').then((m) => (loops = m.loops));

  let { workspaceId }: { workspaceId: string } = $props();

  $effect(() => {
    if (loops && loops.listWs !== workspaceId) void loops.loadList(workspaceId);
  });
  const count = $derived(loops?.listWs === workspaceId ? loops.list.length : 0);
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
