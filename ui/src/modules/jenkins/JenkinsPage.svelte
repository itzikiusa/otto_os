<script lang="ts">
  // Jenkins page shell (design jenkins-devops.md §3): the controller
  // registry (ControllersModal) and, once a controller exists, the console
  // (job tree, builds, stages, log), loaded as its own chunk.
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import { jenkinsApi } from '../../lib/api/jenkins';
  import type { JenkinsController } from '../../lib/api/types';
  import { lazyComponent } from '../../lib/lazy-component.svelte';

  // Both load as their own chunks: the page itself stays the empty / error
  // shell (bundle budget page:jenkins).
  const Console = lazyComponent(() => import('./JenkinsConsole.svelte'));
  const Controllers = lazyComponent(() => import('./ControllersModal.svelte'));

  let controllers = $state<JenkinsController[]>([]);
  let loading = $state(true);
  let error = $state('');
  let dialog = $state<'list' | 'add' | null>(null);
  const canAdmin = $derived(auth.can('jenkins', 'admin'));

  // Only the first load shows the page loader: a save in the Controllers
  // dialog re-reads the list under the open console, which keeps its build.
  async function load(): Promise<void> {
    loading = controllers.length === 0;
    try {
      controllers = await jenkinsApi.listControllers();
      error = '';
    } catch (e) {
      if (controllers.length) toastError('Couldn’t reload the controllers', e);
      else error = loadErrorText(e);
    } finally {
      loading = false;
    }
  }
  void load();

  const more = () => [{ label: 'Controllers…', icon: 'pipeline' as const, action: () => (dialog = 'list') }];
</script>

<div class="jk-page" data-testid="jenkins-page">
  {#if controllers.length > 0 && Console.component}
    <Console.component {controllers} onmanage={() => (dialog = 'list')} />
  {:else}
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
    <LoadState variant="page" what="the Jenkins console" loading={!Console.error} error={Console.error ?? ''} onretry={Console.retry} />
  {/if}
  {/if}
</div>

{#if dialog && Controllers.component}
  <Controllers.component {controllers} startAdding={dialog === 'add'} onchange={() => void load()} onclose={() => (dialog = null)} />
{/if}

<style>
  .jk-page {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
</style>
