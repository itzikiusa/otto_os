<script lang="ts">
  // The old Message Brokers address. A Kafka cluster opens beside the databases
  // and terminals, under Connections → Open, so `#/brokers` and `#/brokers/<id>`
  // (links, bookmarks, ⌘K, agents) only find the cluster and go there.
  import { untrack } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { recallSelection } from '../../lib/lastSelection';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { brokerDestination } from './brokerDestination';

  let loadedFor = $state<string | null>(null);
  async function load(id: string): Promise<void> {
    await brokers.ensure(id);
    // `ensure` may answer from a list read moments ago: a link to a cluster
    // added since then (another window, an agent) deserves a fresh read first.
    const asked = router.parts[0] === 'brokers' ? router.parts[1] : undefined;
    if (asked && id === ws.currentId && !brokers.loadError && !brokers.clusters.some((c) => c.id === asked)) await brokers.load(id, { withSections: false });
    if (id === ws.currentId) loadedFor = id;
  }
  $effect(() => {
    const id = ws.currentId;
    loadedFor = null;
    if (id && router.parts[0] === 'brokers') untrack(() => void load(id));
  });

  $effect(() => {
    const [mod, id] = router.parts;
    if (mod !== 'brokers' || !ws.currentId || loadedFor !== ws.currentId || brokers.loading || brokers.loadError) return;
    const to = brokerDestination(id, brokers.selectedId ?? recallSelection('brokers'), brokers.clusters);
    untrack(() => {
      if (to.missing) toasts.info('Cluster unavailable', 'It may have been removed, or it belongs to another workspace.');
      router.replace(to.route);
    });
  });
</script>

<PageHeader title="Message Brokers" />
<PageBody>
  {#if !ws.currentId && ws.listSettled}
    <EmptyState variant="page" icon="folder" title="No workspace selected" body="Choose a workspace in the sidebar to browse Kafka clusters." />
  {:else}
    <LoadState what="Kafka clusters" variant="page" empty loading={brokers.loading || !brokers.loadError} error={brokers.loadError}
      onretry={() => ws.currentId && void brokers.load(ws.currentId)} />
  {/if}
</PageBody>
