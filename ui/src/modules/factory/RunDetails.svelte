<script lang="ts">
  // The complete view of one flow run: the monitor (checklist, tasks, agents,
  // questions, findings, summary) with the run's overview, graph and report
  // beside it. Used by a work item's Run details and by an earlier run's page.
  import { untrack, type ComponentProps } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import type { GraphTarget } from './flows/factoryModel';
  import FlowDirectionSheet from './flows/FlowDirectionSheet.svelte';
  import FlowGraph from './flows/FlowGraph.svelte';
  import { runIsLive, type MonitorTab } from './flows/flowModel';
  import FlowOverview from './flows/FlowOverview.svelte';
  import FlowReport from './flows/FlowReport.svelte';
  import type { FlowView } from './flows/flowRunState.svelte';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import ThreadFlowMonitor from './flows/ThreadFlowMonitor.svelte';

  let { runId, workspaceId }: { runId: string; workspaceId: string } = $props();
  const uid = $props.id();
  type View = 'monitor' | 'run' | 'graph' | 'report';
  let view = $state<View>('monitor');
  let target = $state.raw<GraphTarget | null>(null);
  let redirect = $state(false);

  $effect(() => {
    const id = runId;
    untrack(() => { if (!threadFlows.snapshots[id]) void threadFlows.loadRun(id); });
  });
  const snap = $derived(threadFlows.snapshots[runId] ?? null);
  const error = $derived(threadFlows.errorFor(runId));
  const tabs = [
    { id: 'monitor', label: 'Details', testid: 'run-view-monitor' },
    { id: 'run', label: 'Overview', testid: 'run-view-overview' },
    { id: 'graph', label: 'Graph', testid: 'run-view-graph' },
    { id: 'report', label: 'Report', testid: 'run-view-report' },
  ] as const;

  function monitor(tab: MonitorTab): void {
    threadFlows.setTab(runId, tab);
    view = 'monitor';
  }
  async function change(to: FlowView, focus: GraphTarget | null = null): Promise<void> {
    target = focus;
    view = to === 'graph' || to === 'report' ? to : to === 'run' ? 'run' : 'monitor';
  }
  // The monitor reads its run by id; the session is the run's lead thread.
  const monitorProps = $derived({ runId, workspaceId, sessionId: snap?.run.root_session_id ?? null, visible: true } as ComponentProps<typeof ThreadFlowMonitor>);
</script>

<div class="rd" data-testid="factory-run-details">
  <LoadState what="this run" variant="panel" loading={!snap && !error} error={snap ? null : error} empty={!snap} onretry={() => void threadFlows.loadRun(runId)}>
    {#if snap}
      <div class="rd-bar">
        <Tabs {tabs} value={view} onchange={(v) => { target = null; view = v; }} label="Run views" idBase={uid} size="s">
          {#snippet trailing()}
            {#if runIsLive(snap.run.status)}<button type="button" class="btn small" data-testid="run-redirect" onclick={() => (redirect = true)}><Icon name="target" size={13} />Redirect…</button>{/if}
          {/snippet}
        </Tabs>
      </div>
      <div class="rd-panel" role="tabpanel" id="{uid}-panel-{view}" aria-labelledby="{uid}-tab-{view}">
        {#if view === 'monitor'}<ThreadFlowMonitor {...monitorProps} />
        {:else if view === 'run'}<FlowOverview {snap} {monitor} {change} />
        {:else if view === 'graph'}<FlowGraph {snap} {monitor} {target} />
        {:else}<FlowReport {snap} {monitor} timeline={() => change('graph', { kind: 'timeline' })} />{/if}
      </div>
      {#if redirect}<FlowDirectionSheet run={snap.run} onclose={() => (redirect = false)} />{/if}
    {/if}
  </LoadState>
</div>

<style>
  .rd {
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
    min-block-size: 0;
    flex: 1;
    container: factory / inline-size;
  }
  .rd-bar {
    border-block-end: 1px solid var(--separator);
  }
  .rd-panel {
    flex: 1;
    min-block-size: 0;
    min-inline-size: 0;
    padding-block: var(--sp-5);
  }
</style>
