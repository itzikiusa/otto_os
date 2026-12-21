<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import type { ProbeState } from './clusterProbe';
  let { status, retry }: { status: ProbeState; retry: () => void } = $props();
</script>
<span role="status">
  {#if status.phase === 'error'}
    <button type="button" class="btn small" title={status.message} aria-label={`Tunnel failed. ${status.message} Retry`} onclick={retry}>
      Tunnel failed · Recheck
    </button>
  {:else}
    <Badge tone={status.phase === 'ready' ? 'ok' : 'neutral'} dot live={status.phase === 'connecting'}
      title={status.phase === 'ready' ? `SSH tunnel connected · ${status.latencyMs} ms` : 'Checking SSH tunnel'}
      label={status.phase === 'ready' ? 'Tunnel' : 'Connecting…'} />
  {/if}
</span>
<style>
  button { color: var(--danger); white-space: nowrap; }
</style>
