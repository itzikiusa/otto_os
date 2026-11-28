<script lang="ts">
  // Jenkins page shell (design jenkins-devops.md §3). This slice: the
  // controller registry (ControllersModal). The console (job tree, builds,
  // stages, log) fills the loaded state.
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { jenkinsApi } from '../../lib/api/jenkins';
  import type { JenkinsController } from '../../lib/api/types';
  import ControllersModal from './ControllersModal.svelte';

  let controllers = $state<JenkinsController[]>([]);
  let loading = $state(true);
  let error = $state('');
  let dialog = $state<'list' | 'add' | null>(null);
  const canAdmin = $derived(auth.can('jenkins', 'admin'));

  async function load(): Promise<void> {
    loading = true;
    try {
      controllers = await jenkinsApi.listControllers();
      error = '';
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      loading = false;
    }
  }
  void load();

  const more = () => [{ label: 'Controllers…', icon: 'pipeline' as const, action: () => (dialog = 'list') }];
</script>

<div class="jk-page" data-testid="jenkins-page">
  <PageHeader title="Jenkins" icon="pipeline" more={controllers.length > 0 ? more : undefined} />
  {#if loading || error}
    <LoadState variant="page" what="Jenkins controllers" {loading} {error} onretry={() => void load()} />
  {:else if controllers.length === 0}
    <EmptyState
      variant="page"
      icon="pipeline"
      title="No controller is connected"
      body={canAdmin ? 'Connect a Jenkins controller to see its jobs, builds and logs here.' : 'Ask an admin to connect a Jenkins controller.'}
      actionLabel={canAdmin ? 'Add controller' : undefined}
      onaction={canAdmin ? () => (dialog = 'add') : undefined}
    />
  {:else}
    <EmptyState
      variant="page"
      icon="pipeline"
      title={controllers.length === 1 ? `Connected to ${controllers[0].name}` : `${controllers.length} controllers connected`}
      body="Test a controller to see its version and what its user may do."
      actionLabel="Controllers…"
      actionKind="secondary"
      onaction={() => (dialog = 'list')}
    />
  {/if}
</div>

{#if dialog}
  <ControllersModal {controllers} startAdding={dialog === 'add'} onchange={() => void load()} onclose={() => (dialog = null)} />
{/if}

<style>
  .jk-page {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
</style>
