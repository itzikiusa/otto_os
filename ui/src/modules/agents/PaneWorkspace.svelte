<script lang="ts" module>
  import { ws } from '../../lib/stores/workspace.svelte';
  import { sessionWorkspaceName } from './agentsInbox';

  function shownName(id: string | null | undefined): string | null {
    return id && ws.multiWorkspaceScope ? sessionWorkspaceName(id, ws.workspaceById) : null;
  }
  /** For the pane title's tooltip: a very narrow header has no room for the name. */
  export function paneWorkspaceTip(id: string | null | undefined): string {
    const name = shownName(id);
    return name ? ` · Workspace: ${name}` : '';
  }
</script>

<script lang="ts">
  // A pane's workspace, while the page shows all of them: the same badge and
  // name as the session's row in the list.
  import ProjectBadge from '../../lib/components/ProjectBadge.svelte';

  let { id }: { id: string | null | undefined } = $props();
  const name = $derived(shownName(id));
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
