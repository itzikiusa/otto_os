<script lang="ts">
  // Flow Monitor — the Threads inspector surface 'flow' (lazy): the focused
  // thread's flow in four views (Tasks · Questions · Review & findings ·
  // Summary & health), all patched live from `thread_flow_updated`.
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import FlowFindingsView from './FlowFindingsView.svelte';
  import FlowQuestionsView from './FlowQuestionsView.svelte';
  import FlowSummaryView from './FlowSummaryView.svelte';
  import FlowTasksView from './FlowTasksView.svelte';
  import { flowCounts, runMeta } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { sessionId, workspaceId }: { sessionId: string | null; workspaceId: string | null } = $props();

  $effect(() => {
    if (sessionId && workspaceId) void threadFlows.ensureForSession(workspaceId, sessionId);
  });

  const snap = $derived(threadFlows.snapshotFor(sessionId));
  const counts = $derived(snap ? flowCounts(snap) : null);
  const tabs = $derived([
    { id: 'tasks' as const, label: 'Tasks', count: snap?.tasks.length || undefined },
    { id: 'questions' as const, label: 'Questions', count: counts?.openQuestions || undefined },
    { id: 'review' as const, label: 'Review & findings', count: snap?.findings.length || undefined },
    { id: 'summary' as const, label: 'Summary & health' },
  ]);
  const tabIndex = $derived(Math.max(0, tabs.findIndex((t) => t.id === threadFlows.monitorTab)));
  const uid = $props.id();
</script>

<div class="tfm" data-testid="thread-flow-monitor">
  {#if !snap}
    <EmptyState
      icon="split"
      title="No flow in this thread"
      body="Start one from a new thread: pick a preset under the composer, or type its shortcut (/feat, /perf, /review…)."
    />
  {:else}
    <header class="tfm-head">
      <strong class="ellipsis" title={snap.run.title}>{snap.run.title}</strong>
      <FlowBadge meta={runMeta(snap.run.status)} />
    </header>
    <div class="tfm-tabs">
      <Tabs {tabs} value={threadFlows.monitorTab} onchange={(id) => (threadFlows.monitorTab = id)} label="Flow views" idBase={uid} size="s" testid="flow-monitor-tabs" />
    </div>
    <div class="tfm-body" role="tabpanel" id="{uid}-panel-{tabIndex}" aria-labelledby="{uid}-tab-{tabIndex}">
      {#if threadFlows.monitorTab === 'tasks'}
        <FlowTasksView {snap} />
      {:else if threadFlows.monitorTab === 'questions'}
        <FlowQuestionsView {snap} />
      {:else if threadFlows.monitorTab === 'review'}
        <FlowFindingsView {snap} />
      {:else}
        <FlowSummaryView {snap} />
      {/if}
    </div>
  {/if}
</div>

<style>
  .tfm {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
  }
  .tfm-head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px 4px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .tfm-tabs {
    padding-inline: 8px;
  }
  .tfm-body {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    padding: 10px 12px;
  }
</style>
