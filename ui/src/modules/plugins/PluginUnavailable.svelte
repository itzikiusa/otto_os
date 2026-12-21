<script lang="ts">
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { router } from '../../lib/router.svelte';

  interface Props {
    name: string;
    stopped: boolean;
    starting: boolean;
    probeError: string | null;
    restart: () => Promise<void>;
    retry: () => void;
  }
  let { name, stopped, starting, probeError, restart, retry }: Props = $props();
</script>

{#if stopped}
  <EmptyState variant="page" icon="box" title={`${name}’s service stopped`}
    body={auth.isRoot ? (probeError ?? 'Restart the service or check its logs in Settings → Plugins.') : 'Ask an Otto admin to restart the service in Settings → Plugins.'}
    actionLabel={auth.isRoot ? (starting ? 'Restarting…' : 'Restart service') : 'Check again'}
    actionIcon="refresh" onaction={() => auth.isRoot ? void restart() : retry()}>
    {#if auth.isRoot}
      <button class="btn ghost" disabled={starting} onclick={retry}>Check again</button>
    {/if}
  </EmptyState>
{:else}
  <EmptyState variant="page" icon="box" title={`${name} isn’t available`}
    body={auth.isRoot ? 'The plugin may be disabled, uninstalled or missing a page. Check Settings → Plugins.' : 'Ask an Otto admin to check whether this plugin is installed and enabled.'}
    actionLabel={auth.isRoot ? 'Open plugin settings' : undefined}
    actionIcon={auth.isRoot ? 'gear' : undefined}
    onaction={auth.isRoot ? () => router.go('settings/plugins') : undefined} />
{/if}
