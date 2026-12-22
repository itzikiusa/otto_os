<script lang="ts">
  // A flow run Factory did not start (#/factory/run/<id>), read-only history
  // with the same details a work item's run has.
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import ThreadFlowMonitor from './flows/ThreadFlowMonitor.svelte';

  let { id, onback }: { id: string; onback: () => void } = $props();
  const run = $derived(threadFlows.snapshots[id]?.run ?? null);
</script>

<PageHeader title={run?.title ?? 'Flow run'} subtitle={run?.preset_name} crumbs={viewport.isPhone ? [] : [{ label: 'Factory', onclick: onback }]} />
<PageBody fill padded={false}><div class="rp" data-testid="factory-run-details"><ThreadFlowMonitor runId={id} /></div></PageBody>

<style>
  .rp {
    flex: 1;
    min-block-size: 0;
    display: flex;
    max-inline-size: 1100px;
  }
</style>
