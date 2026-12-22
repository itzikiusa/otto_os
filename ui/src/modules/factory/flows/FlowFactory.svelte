<script lang="ts">
  import { tick, type Snippet } from 'svelte';
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { threads } from '../../threads/threadsStore.svelte';
  import { flowRunState, type FlowView } from './flowRunState.svelte';
  import { threadFlows } from './threadFlowsStore.svelte';
  import { runIsLive, type MonitorTab } from './flowModel';
  import FlowDirectionSheet from './FlowDirectionSheet.svelte';
  import FlowOverview from './FlowOverview.svelte';
  import FlowGraph from './FlowGraph.svelte';
  import FlowReport from './FlowReport.svelte';
  import type { GraphTarget } from './factoryModel';

  let { snap, children }: { snap: FlowRunSnapshot; children: Snippet } = $props();
  const uid = $props.id();
  const run = $derived(snap.run);
  const view = $derived(flowRunState.viewFor(run.id));
  const error = $derived(threadFlows.errorFor(run.id));
  const tabs = [
    { id: 'run', label: 'Overview', testid: 'factory-run' },
    { id: 'graph', label: 'Graph', testid: 'factory-graph' },
    { id: 'history', label: 'History', testid: 'factory-history' },
    { id: 'report', label: 'Report', testid: 'factory-report' },
    { id: 'chat', label: 'Chat', testid: 'factory-chat' },
  ] as const;
  let redirect = $state(false);
  let target = $state<GraphTarget | null>(null);
  let root: HTMLElement;
  function monitor(tab: MonitorTab) {
    threadFlows.setTab(run.id, tab);
    threads.setInspectorTab('flow');
  }
  async function change(tab: FlowView, focus: GraphTarget | null = null) {
    target = focus;
    flowRunState.show(run.id, tab);
    await tick();
    if (tab !== 'chat') root?.closest('.rt-scroll')?.scrollTo({ top: 0 });
    if (focus) root.querySelector('[data-graph-focus]')?.scrollIntoView({ block: 'nearest' });
  }
</script>

<section class="factory" id="flow-factory-{run.id}" aria-label="Run workspace" bind:this={root} data-testid="flow-factory">
  <div class="bar">
    <Tabs label="Run workspace" {tabs} value={view} onchange={change} idBase={uid} size="s">
      {#snippet trailing()}
        {#if runIsLive(run.status)}
          <button type="button" class="btn small guide" aria-label="Redirect this run" title="Redirect this run" onclick={() => (redirect = true)} data-testid="factory-redirect">
            <Icon name="target" size={14} /><span>Redirect…</span>
          </button>
        {/if}
      {/snippet}
    </Tabs>
    {#if error}
      <LoadState what="this flow" variant="compact" {error} onretry={() => void threadFlows.loadRun(run.id)} />
    {/if}
  </div>
  <div role="tabpanel" id="{uid}-panel-{view}" aria-labelledby="{uid}-tab-{view}" class="panel">
    {#if view === 'run'}
      <FlowOverview {snap} {monitor} {change} />
    {:else if view === 'graph'}
      <FlowGraph {snap} {monitor} {target} />
    {:else if view === 'report'}
      <FlowReport {snap} {monitor} timeline={() => change('graph', { kind: 'timeline' })} />
    {:else if view === 'history'}
      {@render children()}
    {:else}
      <p class="hint">Messages here go to the root thread.{runIsLive(run.status) ? ' Use Redirect to guide the workers.' : ''}</p>
    {/if}
  </div>
  {#if redirect}<FlowDirectionSheet {run} onclose={() => redirect = false} />{/if}
</section>

<style>
  .factory { container: factory / inline-size; min-inline-size: 0; margin-block-end: 12px; font-variant-numeric: tabular-nums; }
  .panel { padding-block-start: 12px; min-inline-size: 0; }
  .bar { position: sticky; inset-block-start: 0; z-index: 2; background: var(--bg); }
  @container factory (max-width: 420px) { .guide span { display: none; } }
  .hint { margin: 0; color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
</style>
