<script lang="ts">
  // Follows the readings and links of the API page, and shows their one dialog.
  import { untrack } from 'svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { repoLinks } from './repoLinks.svelte';

  const Dialog = lazyComponent(() => import('./RepoDialog.svelte'));
  const wid = $derived(apiClient.wsId());
  $effect(() => {
    if (wid) untrack(() => void repoLinks.refresh());
  });
  // The reading's steps, a collection made or updated, and a deleted one.
  useResourceSync({ kinds: ['api_repo'], refetch: () => repoLinks.refresh() });
</script>

{#if repoLinks.dialog}
  <LazyMount lazy={Dialog} what="the repository dialog" quiet onerror={() => repoLinks.close()}
    props={{ jobId: repoLinks.dialog.jobId, onclose: () => repoLinks.close() }} />
{/if}
