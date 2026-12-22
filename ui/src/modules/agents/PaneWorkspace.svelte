<script lang="ts">
  // A pane's workspace, while the page shows all of them: the same badge and
  // name as the session's row in the list.
  import ProjectBadge from '../../lib/components/ProjectBadge.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { sessionWorkspaceName } from './agentsInbox';

  let { id }: { id: string | null | undefined } = $props();
  const name = $derived(id && ws.multiWorkspaceScope ? sessionWorkspaceName(id, ws.workspaceById) : null);
</script>

{#if name}
  <span class="pane-ws" title="Workspace: {name}" data-testid="pane-workspace"><ProjectBadge {name} /><span class="ellipsis" dir="auto">{name}</span></span>
{/if}

<style>
  .pane-ws {
    display: inline-flex;
    align-items: center;
    flex: 0 1 auto;
    gap: var(--sp-2);
    min-inline-size: 0;
    max-inline-size: 40%;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  @container pane (width < 200px) {
    .pane-ws { display: none; }
  }
</style>
