<script lang="ts">
  import EmptyState from './EmptyState.svelte';
  import { ui } from '../stores/ui.svelte';
  import { ws } from '../stores/workspace.svelte';
</script>

{#if ws.workspaces.length}
  <EmptyState variant="page" icon="folder" title="No workspace selected"
    body="Select a workspace in the navigator to view its connections." />
{:else}
  <EmptyState variant="page" icon="folder" title="Add a workspace to get started"
    body="A workspace keeps your connections and folders together." actionLabel="Add workspace" actionIcon="plus"
    onaction={() => (ui.newWorkspaceOpen = 'continue-setup')} />
{/if}
