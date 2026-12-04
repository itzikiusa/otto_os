<script lang="ts">
  // Flow Monitor — the Threads inspector surface 'flow' (lazy): the focused
  // thread's flow in four views (Tasks · Questions · Review & findings ·
  // Summary & health), all patched live from `thread_flow_updated`.
  import { untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import FlowFindingsView from './FlowFindingsView.svelte';
  import FlowQuestionsView from './FlowQuestionsView.svelte';
  import FlowSummaryView from './FlowSummaryView.svelte';
  import FlowTasksView from './FlowTasksView.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { toastError } from '../../../lib/toastError';
  import { monitorAlerts, runMeta } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { sessionId, workspaceId }: { sessionId: string | null; workspaceId: string | null } = $props();

  $effect(() => {
    const sid = sessionId;
    const wid = workspaceId;
    if (sid && wid) untrack(() => void threadFlows.ensureForSession(wid, sid));
  });

  const snap = $derived(threadFlows.snapshotFor(sessionId));
  const lookup = $derived(sessionId ? (threadFlows.sessionLookup[sessionId] ?? null) : null);
  const runId = $derived(snap?.run.id ?? null);
  const alerts = $derived(snap ? monitorAlerts(snap, threadFlows.seenFindings[snap.run.id]) : null);
  let resuming = $state(false);
  let lastRunForQuestions: string | null = null;
  // When the monitor first opens on a run that is already waiting for input
  // (and the user hasn't picked another tab for this run), land on Questions.
  // Never yank the user off Tasks/Findings/Summary mid-read; the "N open" pill
  // highlights newly arriving questions calmly.
  $effect(() => {
    const id = runId;
    if (!id || id === lastRunForQuestions) return;
    lastRunForQuestions = id;
    if ((alerts?.questions ?? 0) > 0 && snap?.run.status === 'waiting_input') {
      threadFlows.monitorTab = 'questions';
    }
  });
  async function resumeRun(): Promise<void> {
    if (!snap || resuming) return;
    resuming = true;
    try {
      await threadFlows.control(snap.run.id, 'resume');
    } catch (e) {
      toastError('Couldn’t continue the flow', e);
    } finally {
      resuming = false;
    }
  }
  // Findings already there when a run is first shown are a baseline, not news;
  // the Review tab on screen keeps every arriving finding seen.
  $effect(() => {
    if (!snap) return;
    if (threadFlows.monitorTab === 'review' || threadFlows.seenFindings[snap.run.id] === undefined) threadFlows.markFindingsSeen(snap.run.id, snap.findings.length);
  });
  const tabs = $derived([
    { id: 'tasks' as const, label: 'Tasks', count: snap?.tasks.length || undefined, testid: 'flow-tab-tasks' },
    { id: 'questions' as const, label: 'Questions', count: alerts?.questions ? `${alerts.questions} open` : undefined, title: alerts?.questions ? 'Waiting for your answer' : undefined, testid: 'flow-tab-questions' },
    { id: 'review' as const, label: 'Findings', title: 'Review agents & findings', count: alerts?.newFindings ? `${alerts.newFindings} new` : snap?.findings.length || undefined, testid: 'flow-tab-review' },
    { id: 'summary' as const, label: 'Summary', title: 'Summary, before/after, tokens & machine health', count: alerts?.ended && snap?.run.summary_markdown ? 'ready' : undefined, testid: 'flow-tab-summary' },
  ]);
  const tabIndex = $derived(Math.max(0, tabs.findIndex((t) => t.id === threadFlows.monitorTab)));
  const uid = $props.id();
</script>

<div class="tfm" data-testid="thread-flow-monitor">
  {#if !snap && lookup?.loading}
    <div class="tfm-pad"><Skeleton rows={4} height={24} /></div>
  {:else if !snap && lookup?.error}
    <div class="tfm-pad">
      <LoadState
        what="this thread’s flow"
        variant="compact"
        error={lookup.error}
        empty
        onretry={() => { if (sessionId && workspaceId) void threadFlows.ensureForSession(workspaceId, sessionId, true); }}
      />
    </div>
  {:else if !snap}
    <EmptyState
      icon="split"
      title="No flow in this thread"
      body="Start one from a new thread: pick a preset under the composer, or type its shortcut (/feat, /perf, /review…)."
    />
  {:else}
    <header class="tfm-head">
      <strong class="ellipsis" title={snap.run.title}>{snap.run.title}</strong>
      <FlowBadge meta={runMeta(snap.run.status)} testid="flow-monitor-status" />
      {#if snap.run.status === 'failed' || snap.run.status === 'paused'}
        <button type="button" class="btn small primary tfm-resume" disabled={resuming} data-testid="flow-monitor-resume" onclick={() => void resumeRun()}>
          <Icon name="play" size={12} /> {snap.run.status === 'failed' ? 'Continue' : 'Resume'}
        </button>
      {/if}
      {#if alerts?.questions && threadFlows.monitorTab !== 'questions'}
        <button type="button" class="tfm-alert" data-testid="flow-monitor-questions-alert" onclick={() => (threadFlows.monitorTab = 'questions')}>
          <Icon name="help" size={12} />{alerts.questions} waiting
        </button>
      {/if}
    </header>
    <div class="tfm-tabs">
      <Tabs {tabs} value={threadFlows.monitorTab} onchange={(id) => (threadFlows.monitorTab = id)} label="Flow views" idBase={uid} size="s" testid="flow-monitor-tabs" />
    </div>
    <div class="tfm-body" role="tabpanel" id="{uid}-panel-{tabIndex}" aria-labelledby="{uid}-tab-{tabIndex}">
      <!-- Keyed by run: filters, open findings and half-typed answers never carry from one thread's flow to another's. -->
      {#key runId}
        {#if threadFlows.monitorTab === 'tasks'}
          <FlowTasksView {snap} />
        {:else if threadFlows.monitorTab === 'questions'}
          <FlowQuestionsView {snap} />
        {:else if threadFlows.monitorTab === 'review'}
          <FlowFindingsView {snap} />
        {:else}
          <FlowSummaryView {snap} />
        {/if}
      {/key}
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
  .tfm-pad {
    padding: 12px 14px;
  }
  .tfm-head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px 4px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .tfm-resume {
    margin-inline-start: auto;
    flex: none;
  }
  .tfm-alert {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-inline-start: auto;
    flex: none;
    block-size: 20px;
    padding-inline: 8px;
    border: 1px solid var(--warning);
    border-radius: 999px;
    background: var(--warning-soft);
    color: var(--warning);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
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
