<script lang="ts">
  // A flow run Factory did not start (#/factory/run/<id>), read-only history
  // with the same details a work item's run has.
  import Badge from '../../lib/components/Badge.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { runMeta } from './flows/flowModel';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import ThreadFlowMonitor from './flows/ThreadFlowMonitor.svelte';

  let { id, onback }: { id: string; onback: () => void } = $props();
  const run = $derived(threadFlows.snapshots[id]?.run ?? null);
  const word = $derived(run ? runMeta(run.status) : null);
</script>

<PageHeader title={run?.title ?? 'Flow run'} subtitle={run?.preset_name} crumbs={viewport.isPhone ? [] : [{ label: 'Factory', onclick: onback }]}>
  {#snippet badge()}{#if word}<Badge tone={word.tone === 'danger' ? 'bad' : word.tone === 'warning' ? 'warn' : word.tone === 'success' ? 'ok' : 'neutral'} label={word.label} testid="run-state" />{/if}{/snippet}
</PageHeader>
<PageBody fill padded={false}><div class="rp" data-testid="factory-run-details"><ThreadFlowMonitor runId={id} /></div></PageBody>

<style>
  .rp {
    flex: 1;
    min-block-size: 0;
    display: flex;
    max-inline-size: 1100px;
  }
</style>
