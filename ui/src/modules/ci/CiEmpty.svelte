<script lang="ts">
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  let { available, canAdmin, add, pick, error, retry }: {
    available: number;
    canAdmin: boolean;
    add(): void;
    pick(e: MouseEvent): void;
    error: string;
    retry(): void;
  } = $props();
</script>

{#if available}
  <EmptyState variant="page" icon="pipeline" title="Saved connection unavailable"
    body="Choose a connection to see its jobs, builds or deployments.">
    <button type="button" class="btn primary" aria-haspopup="menu" onclick={pick}>Choose connection</button>
    {#if error}<LoadState variant="compact" what="some CI connections" {error} empty onretry={retry} />{/if}
  </EmptyState>
{:else}
  <EmptyState variant="page" icon="pipeline" title="No CI connection yet"
    body={canAdmin ? 'Connect a CI server to see its jobs, builds and logs here. Otto supports Jenkins, Argo CD and GitHub Actions.' : 'Ask an admin to connect a CI server.'}
    actionLabel={canAdmin ? 'Add connection' : undefined} onaction={canAdmin ? add : undefined} />
{/if}
