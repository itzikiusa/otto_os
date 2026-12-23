<script lang="ts" module>
  import { ws } from '../../lib/stores/workspace.svelte';
  import { sessionWorkspaceName } from './agentsInbox';

  function shownName(id: string | null | undefined): string | null {
    return id ? sessionWorkspaceName(id, ws.workspaceById) : null;
  }
  /** For the pane title's tooltip: a very narrow header has no room for the name. */
  export function paneWorkspaceTip(id: string | null | undefined): string {
    const name = shownName(id);
    return name ? ` · Workspace: ${name}` : '';
  }
</script>

<script lang="ts">
  // A pane's workspace, always beside its title: the heading its row sits
  // under in the list.

  let { id }: { id: string | null | undefined } = $props();
  const name = $derived(shownName(id));
</script>

{#if name}
  <span class="pane-ws" title="Workspace: {name}" data-testid="pane-workspace"><span class="ellipsis" dir="auto">{name}</span></span>
{/if}

<style>
  .pane-ws {
    display: inline-flex;
    align-items: center;
    /* A long title gives way before a short name does. */
    flex: 0 0.2 auto;
    min-inline-size: 0;
    max-inline-size: 40%;
    padding: 1px var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--accent-soft);
    font-size: var(--fs-xs);
    color: var(--accent-text);
    white-space: nowrap;
  }
  @container pane (width < 420px) {
    .pane-ws { flex-shrink: 0.4; max-inline-size: 30%; }
  }
  @container pane (width < 200px) {
    .pane-ws { display: none; }
  }
</style>
