<script lang="ts">
  // Flow Monitor — the Threads inspector surface 'flow' (lazy), and inline in
  // an empty Flow root thread: the thread's flow — its objective, why it
  // stopped — in five views (Tasks · Agents · Questions · Review & findings ·
  // Summary & health), all patched live from `thread_flow_updated`.
  import { untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import FlowAgentsView from './FlowAgentsView.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import FlowFindingsView from './FlowFindingsView.svelte';
  import FlowQuestionsView from './FlowQuestionsView.svelte';
  import FlowSummaryView from './FlowSummaryView.svelte';
  import FlowTasksView from './FlowTasksView.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { toastError } from '../../../lib/toastError';
  import { monitorAlerts, runMeta, type MonitorTab } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';

  interface Props {
    sessionId: string | null;
    workspaceId: string | null;
    /** In a thread's body (an empty Flow root) rather than the inspector: the host scrolls. */
    inline?: boolean;
    /** False while off screen (a closed inspector): findings only count as seen when shown. */
    visible?: boolean;
  }
  let { sessionId, workspaceId, inline = false, visible = true }: Props = $props();

  $effect(() => {
    const sid = sessionId;
    const wid = workspaceId;
    if (sid && wid) untrack(() => void threadFlows.ensureForSession(wid, sid));
  });

  const snap = $derived(threadFlows.snapshotFor(sessionId));
  const lookup = $derived(sessionId ? (threadFlows.sessionLookup[sessionId] ?? null) : null);
  const runId = $derived(snap?.run.id ?? null);
  const tab = $derived(threadFlows.tabFor(runId));
  const runError = $derived(threadFlows.errorFor(runId));
  const alerts = $derived(snap ? monitorAlerts(snap, threadFlows.seenFindings[snap.run.id]) : null);
  const stopped = $derived(snap?.run.status === 'failed' || snap?.run.status === 'paused');
  const live = $derived(snap?.agents.filter((a) => a.status === 'running' || a.status === 'waiting_lock' || a.status === 'waiting_input').length ?? 0);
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
    if (!untrack(() => threadFlows.monitorTabs[id]) && (alerts?.questions ?? 0) > 0 && snap?.run.status === 'waiting_input') {
      threadFlows.setTab(id, 'questions');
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
  // the Review tab ON SCREEN keeps every arriving finding seen.
  $effect(() => {
    if (!snap) return;
    const id = snap.run.id;
    if ((visible && tab === 'review') || threadFlows.seenFindings[id] === undefined) threadFlows.markFindingsSeen(id, snap.findings.length);
  });
  const tabs = $derived([
    { id: 'tasks' as const, label: 'Tasks', count: snap?.tasks.length || undefined, testid: 'flow-tab-tasks' },
    { id: 'agents' as const, label: 'Agents', title: 'Steps & every agent', count: live ? `${live} live` : snap?.agents.length || undefined, testid: 'flow-tab-agents' },
    { id: 'questions' as const, label: 'Questions', count: alerts?.questions ? `${alerts.questions} open` : undefined, title: alerts?.questions ? 'Waiting for your answer' : undefined, testid: 'flow-tab-questions' },
    { id: 'review' as const, label: 'Findings', title: 'Review agents & findings', count: alerts?.newFindings ? `${alerts.newFindings} new` : snap?.findings.length || undefined, testid: 'flow-tab-review' },
    { id: 'summary' as const, label: 'Summary', title: 'Summary, before/after, tokens & machine health', count: alerts?.ended && snap?.run.summary_markdown ? 'ready' : undefined, testid: 'flow-tab-summary' },
  ]);
  const pick = (t: MonitorTab): void => {
    if (runId) threadFlows.setTab(runId, t);
  };
  const uid = $props.id();
</script>

<div class="tfm" class:inline data-testid={inline ? 'thread-flow-inline-monitor' : 'thread-flow-monitor'}>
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
      <strong class="tfm-title ellipsis" title={snap.run.title}>{snap.run.title}</strong>
      <FlowBadge meta={runMeta(snap.run.status)} testid="flow-monitor-status" />
      {#if stopped || alerts?.questions}
        <span class="tfm-actions">
          {#if alerts?.questions && tab !== 'questions'}
            <button type="button" class="tfm-alert" data-testid="flow-monitor-questions-alert" onclick={() => pick('questions')}>
              <Icon name="help" size={12} />{alerts.questions} waiting
            </button>
          {/if}
          {#if stopped}
            <button type="button" class="btn small primary" disabled={resuming} data-testid="flow-monitor-resume" onclick={() => void resumeRun()}>
              <Icon name="play" size={12} /> {snap.run.status === 'failed' ? 'Continue' : 'Resume'}
            </button>
          {/if}
        </span>
      {/if}
    </header>
    {#if runError}
      <div class="tfm-pad tfm-tight"><LoadState what="this flow" variant="compact" error={runError} onretry={() => { if (runId) void threadFlows.loadRun(runId); }} /></div>
    {/if}
    {#if snap.run.prompt.trim()}
      <details class="tfm-box" data-testid="flow-monitor-objective">
        <summary><span class="tfm-label">Objective</span><span class="tfm-line ellipsis" dir="auto">{snap.run.prompt.trim().split('\n')[0]}</span></summary>
        <p class="tfm-full" dir="auto">{snap.run.prompt.trim()}</p>
      </details>
    {/if}
    {#if stopped && snap.run.error_message}
      {@const err = snap.run.error_message}
      <details class="tfm-box tfm-err" data-testid="flow-monitor-error">
        <summary><Icon name="warning" size={12} /><span class="tfm-line ellipsis" title={err}>{err}</span></summary>
        <p class="tfm-full">{err}</p>
        <button type="button" class="btn small ghost tfm-copy" data-testid="flow-monitor-error-copy" onclick={() => void copyWithToast(err, 'the error')}><Icon name="copy" size={12} /> Copy error</button>
      </details>
    {/if}
    <div class="tfm-tabs">
      <Tabs {tabs} value={tab} onchange={pick} label="Flow views" idBase={uid} size="s" testid="flow-monitor-tabs" />
    </div>
    <div class="tfm-body" role="tabpanel" id="{uid}-panel-{tab}" aria-labelledby="{uid}-tab-{tab}">
      <!-- Keyed by run: filters and open findings never carry from one thread's flow to another's (typed answers live in the store, per run). -->
      {#key runId}
        {#if tab === 'tasks'}
          <FlowTasksView {snap} />
        {:else if tab === 'agents'}
          <FlowAgentsView {snap} />
        {:else if tab === 'questions'}
          <FlowQuestionsView {snap} />
        {:else if tab === 'review'}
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
  .tfm.inline {
    flex: none;
  }
  .tfm-pad {
    padding: 12px 14px;
  }
  .tfm-tight {
    padding-block: 4px;
  }
  .tfm-head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
    padding: 8px 12px 4px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .tfm-title {
    flex: 0 1 auto;
    min-inline-size: 0;
  }
  .tfm-actions {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: none;
    margin-inline-start: auto;
  }
  .tfm-alert {
    display: inline-flex;
    align-items: center;
    gap: 4px;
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
  @media (pointer: coarse) {
    .tfm-alert {
      min-block-size: 44px;
    }
  }
  .tfm-box {
    margin: 4px 12px 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-xs);
  }
  .tfm-box summary {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    padding: 4px 8px;
    cursor: pointer;
  }
  .tfm-box[open] .tfm-line {
    display: none;
  }
  .tfm-label {
    flex: none;
    font-weight: 600;
    color: var(--text-dim);
  }
  .tfm-line {
    flex: 1 1 0;
    min-inline-size: 0;
    color: var(--text);
  }
  .tfm-full {
    margin: 0;
    padding: 0 8px 6px;
    max-block-size: 240px;
    overflow-y: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    color: var(--text);
  }
  .tfm-err {
    border-color: var(--danger);
    background: var(--danger-soft);
  }
  .tfm-err summary,
  .tfm-err .tfm-line {
    color: var(--danger);
  }
  .tfm-copy {
    margin: 0 8px 6px;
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
  .tfm.inline .tfm-body {
    overflow-y: visible;
  }
</style>
