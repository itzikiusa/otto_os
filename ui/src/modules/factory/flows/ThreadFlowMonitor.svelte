<script module lang="ts">
  import type { TabItem } from '../../../lib/components/Tabs.svelte';
</script>

<script lang="ts">
  // One run, followed: how it stands, the controls, and its views. Factory
  // hosts it for any run, with or without a lead thread, in a full page
  // region; it fills the width and stays usable in a narrow column. Everything
  // is patched live from `thread_flow_updated` (threadFlowsStore).
  //   Overview · Checklist · Tasks (list, graph) · Steps (stages, history) ·
  //   Questions · Findings · Summary (summary, report)
  import { tick, untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import GoalSummary from '../../../lib/components/GoalSummary.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import type { GraphTarget } from './factoryModel';
  import { canEditIn } from '../factoryAccess';
  import FlowAgentsView from './FlowAgentsView.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import FlowChecklistView from './FlowChecklistView.svelte';
  import { controlFlow, flowControlsPending, hasFlowReply } from './flowControls.svelte';
  import FlowDirectionSheet from './FlowDirectionSheet.svelte';
  import FlowFindingsView from './FlowFindingsView.svelte';
  import FlowGraph from './FlowGraph.svelte';
  import { openFlowThread } from './flowNav';
  import FlowOverview from './FlowOverview.svelte';
  import FlowQuestionsView from './FlowQuestionsView.svelte';
  import FlowReport from './FlowReport.svelte';
  import FlowStory from './FlowStory.svelte';
  import FlowSummaryView from './FlowSummaryView.svelte';
  import FlowTasksView from './FlowTasksView.svelte';
  import { flowActivity, taskProgress } from './flowCapacity';
  import { checkCounts, monitorAlerts, plainReason, runIsLive, runMeta, stepPosition, type MonitorTab } from './flowModel';
  import { threadFlows, type FlowView } from './threadFlowsStore.svelte';

  interface Props {
    runId: string | null;
    /** False while off screen: findings only count as seen when shown. */
    visible?: boolean;
  }
  let { runId, visible = true }: Props = $props();
  const uid = $props.id();

  let loading = $state(true);
  $effect(() => {
    const id = runId;
    if (!id) return;
    loading = true;
    untrack(() => void threadFlows.loadRun(id).finally(() => { if (runId === id) loading = false; }));
  });

  const snap = $derived(runId ? (threadFlows.snapshots[runId] ?? null) : null);
  const tab = $derived(threadFlows.tabFor(runId));
  const error = $derived(threadFlows.errorFor(runId));
  const alerts = $derived(snap ? monitorAlerts(snap, threadFlows.seenFindings[snap.run.id]) : null);
  const failed = $derived(snap?.run.status === 'failed');
  /** Run controls need edit access in the run's own workspace. */
  const canEdit = $derived(canEditIn(snap?.run.workspace_id));
  const live = $derived(!!snap && runIsLive(snap.run.status));
  const busy = $derived(!!runId && flowControlsPending.has(runId));
  const activity = $derived(snap ? flowActivity(snap) : '');
  const checks = $derived(snap ? checkCounts(snap.checks ?? []) : null);
  const progress = $derived(snap ? taskProgress(snap) : null);
  const position = $derived(snap ? stepPosition(snap) : null);
  const step = $derived(
    snap?.steps.find((s) => s.id === snap.run.current_step_id)
      ?? snap?.steps.find((s) => s.status === 'running' || s.status === 'waiting_input' || s.status === 'failed')
      ?? null,
  );
  const waiting = $derived((alerts?.checks ?? 0) + (alerts?.questions ?? 0));
  const counts = $derived([
    checks?.total ? `${checks.passed}/${checks.total} checks passed` : '',
    progress ? `${progress.tab} tasks done` : '',
    activity,
  ].filter(Boolean).join(' · '));

  // A run that already waits for an answer opens on Questions. A person who
  // picked a tab is never moved off it.
  $effect(() => {
    const id = runId;
    if (!visible || !id || !snap || threadFlows.monitorTabs[id]) return;
    threadFlows.setTab(id, (alerts?.questions ?? 0) > 0 && snap.run.status === 'waiting_input' ? 'questions' : 'overview');
  });
  // Findings already there when a run is first shown are a baseline, not news;
  // the Findings tab ON SCREEN keeps every arriving finding seen.
  $effect(() => {
    if (!snap) return;
    const id = snap.run.id;
    if ((visible && tab === 'review') || threadFlows.seenFindings[id] === undefined) threadFlows.markFindingsSeen(id, snap.findings.length);
  });

  const tabs = $derived<TabItem<MonitorTab>[]>([
    { id: 'overview', label: 'Overview', testid: 'flow-tab-overview' },
    { id: 'checklist', label: 'Checklist', count: alerts?.checks ? `${alerts.checks} need you` : checks?.total ? `${checks.passed}/${checks.total}` : undefined, title: 'Goal, checks and evidence', testid: 'flow-tab-checklist' },
    { id: 'tasks', label: 'Tasks', count: progress?.tab, title: progress ? `Tasks done of all: ${progress.summary}` : undefined, testid: 'flow-tab-tasks' },
    { id: 'agents', label: 'Steps', title: 'The stages, how each went, and every agent’s thread', count: position ?? (snap?.steps.length || undefined), testid: 'flow-tab-agents' },
    { id: 'questions', label: 'Questions', count: alerts?.questions ? `${alerts.questions} open` : undefined, title: alerts?.questions ? 'Waiting for your answer' : undefined, testid: 'flow-tab-questions' },
    { id: 'review', label: 'Findings', title: 'Reviewers and findings', count: alerts?.newFindings ? `${alerts.newFindings} new` : snap?.findings.length || undefined, testid: 'flow-tab-review' },
    { id: 'summary', label: 'Summary', title: 'Summary, before and after, tokens and machine health', count: alerts?.ended && snap?.run.summary_markdown ? 'ready' : undefined, testid: 'flow-tab-summary' },
  ]);
  /** Tabs that hold two views: [the first one's name, the second one's]. */
  const PAIRS: Partial<Record<MonitorTab, [string, string]>> = { tasks: ['List', 'Graph'], agents: ['Stages', 'History'], summary: ['Summary', 'Report'] };
  const pair = $derived(PAIRS[tab]);
  const second = $derived(!!runId && threadFlows.alternate(runId, tab));

  let target = $state.raw<GraphTarget | null>(null);
  let redirect = $state(false);
  let bodyEl = $state<HTMLElement | null>(null);

  const pick = (t: MonitorTab): void => {
    target = null;
    if (runId) threadFlows.setTab(runId, t);
  };
  function pickView(on: boolean): void {
    target = null;
    if (runId) threadFlows.setAlternate(runId, tab, on);
  }
  /** A jump from one view into another (a count, a queued task, "Read report"). */
  async function change(view: FlowView, focus: GraphTarget | null = null): Promise<void> {
    if (!runId) return;
    target = focus;
    threadFlows.show(runId, view);
    await tick();
    if (focus) bodyEl?.querySelector('[data-graph-focus]')?.scrollIntoView({ block: 'nearest' });
  }

  function moreMenu(e: MouseEvent): void {
    const run = snap?.run;
    if (!run) return;
    const current = step;
    const skippable = current && current.status !== 'completed' && current.status !== 'skipped' && run.config.steps.find((s) => s.key === current.step_key)?.skippable;
    const root = run.root_session_id;
    const items: MenuItem[] = [];
    if (root) items.push({ label: 'Open lead thread', icon: 'threads', action: () => openFlowThread(root) });
    if (canEdit && failed && hasFlowReply(run)) {
      items.push({
        label: 'Use last reply', icon: 'download',
        title: 'Take the failed step’s report from the last reply in the lead thread, then continue',
        action: () => void controlFlow(run, 'resume', { adoptReply: true }),
      });
    }
    if (canEdit && (live || failed)) {
      if (items.length) items.push({ separator: true });
      if (current && skippable) items.push({ label: 'Skip step…', title: current.title, icon: 'stepOver', danger: true, action: () => void controlFlow(run, 'skip_step', { step: current }) });
      items.push({ label: failed ? 'Discard run…' : 'Stop run…', icon: 'stop', danger: true, action: () => void controlFlow(run, 'cancel') });
    }
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }
</script>

<div class="tfm" data-testid="thread-flow-monitor">
  {#if !snap}
    <div class="tfm-pad">
      <LoadState what="this run" {loading} {error} empty onretry={() => { if (runId) void threadFlows.loadRun(runId); }}>
        {#snippet emptyView()}<EmptyState icon="layers" title="Run not found" body="It may have been deleted." />{/snippet}
      </LoadState>
    </div>
  {:else}
    {@const run = snap.run}
    <div class="tfm-head">
      <FlowBadge meta={runMeta(run.status)} testid="thread-flow-status" />
      <span class="tfm-counts ellipsis" title={counts} data-testid="thread-flow-counts">{counts}</span>
      <span class="tfm-actions">
        {#if waiting && tab !== 'questions' && !(alerts?.checks && tab === 'checklist')}
          <button type="button" class="btn small ghost tfm-alert" data-testid="flow-needs-you" onclick={() => pick(alerts?.checks ? 'checklist' : 'questions')}>
            <Icon name="hand" size={13} />{waiting} {waiting === 1 ? 'needs' : 'need'} you
          </button>
        {/if}
        {#if live && canEdit}
          <button type="button" class="btn small" title="Give the agents a new direction" data-testid="factory-redirect" onclick={() => (redirect = true)}>Tell the lead…</button>
        {/if}
        {#if !canEdit}
          <span class="tfm-look">Read-only</span>
        {:else if failed || run.status === 'paused'}
          <button type="button" class="btn small primary" disabled={busy} data-testid={failed ? 'thread-flow-retry' : 'thread-flow-resume'}
            title={failed ? 'Runs the failed step again with a fresh budget. Finished work is kept.' : 'Continue the run'} onclick={() => void controlFlow(run, 'resume')}>
            <Icon name="play" size={12} />{failed ? 'Continue' : 'Resume'}
          </button>
        {:else if live}
          <button type="button" class="btn small" disabled={busy} data-testid="thread-flow-pause" onclick={() => void controlFlow(run, 'pause')}><Icon name="pause" size={12} />Pause</button>
        {/if}
        {#if (canEdit && (live || failed)) || run.root_session_id}
          <button type="button" class="icon-btn" disabled={busy} aria-haspopup="menu" aria-label="More run actions" title="More run actions" data-testid="thread-flow-more" onclick={moreMenu}><Icon name="more" size={14} /></button>
        {/if}
      </span>
    </div>
    <GoalSummary name="Goal" objective={run.goal?.trim() || run.prompt.trim() || run.title} detail={run.goal?.trim() && run.prompt.trim() !== run.goal.trim() ? run.prompt.trim() : null} />
    {#if error}
      <div class="tfm-pad"><LoadState what="this run" variant="compact" {error} onretry={() => void threadFlows.loadRun(run.id)} /></div>
    {/if}
    {#if run.error_message && (failed || run.status === 'paused')}
      {@const message = plainReason(run.error_message)}
      <div class="tfm-error" class:bad={failed} data-testid="flow-monitor-error">
        <Icon name="warning" size={14} />
        <p dir="auto" use:announceShown={message}>{message}</p>
        <button type="button" class="btn small ghost" data-testid="flow-monitor-error-copy" onclick={() => void copyWithToast(message, 'the error')}><Icon name="copy" size={12} />Copy</button>
      </div>
    {/if}
    <div class="tfm-tabs">
      <Tabs {tabs} value={tab} onchange={pick} label="Run views" idBase={uid} size="s" testid="flow-monitor-tabs" />
    </div>
    <div class="tfm-body" role="tabpanel" id="{uid}-panel-{tab}" aria-labelledby="{uid}-tab-{tab}" bind:this={bodyEl}>
      {#if pair}
        <div class="segmented tfm-views" role="group" aria-label="View">
          <button type="button" aria-pressed={!second} data-testid="flow-view-{tab}" onclick={() => pickView(false)}>{pair[0]}</button>
          <button type="button" aria-pressed={second} data-testid="flow-view-{tab}-second" onclick={() => pickView(true)}>{pair[1]}</button>
        </div>
      {/if}
      <!-- Keyed by run: filters and open findings never carry from one run to another (typed answers live in the store, per run). -->
      {#key run.id}
        {#if tab === 'overview'}
          <FlowOverview {snap} monitor={pick} {change} />
        {:else if tab === 'checklist'}
          <FlowChecklistView {snap} />
        {:else if tab === 'tasks'}
          {#if second}<FlowGraph {snap} monitor={pick} {target} />{:else}<FlowTasksView {snap} />{/if}
        {:else if tab === 'agents'}
          {#if second}<FlowStory {snap} />{:else}<FlowAgentsView {snap} />{/if}
        {:else if tab === 'questions'}
          <FlowQuestionsView {snap} />
        {:else if tab === 'review'}
          <FlowFindingsView {snap} />
        {:else if second}
          <FlowReport {snap} monitor={pick} timeline={() => void change('graph', { kind: 'timeline' })} />
        {:else}
          <FlowSummaryView {snap} />
        {/if}
      {/key}
    </div>
    {#if redirect}<FlowDirectionSheet {run} onclose={() => (redirect = false)} />{/if}
  {/if}
</div>

<style>
  /* The views read two container names: `flow-monitor` and `factory`. */
  .tfm {
    --tfm-small: var(--fs-s);
    --tfm-text: var(--fs-m);
    container: flow-monitor factory / inline-size;
    flex: 1;
    inline-size: 100%;
    min-inline-size: 0;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    font-variant-numeric: tabular-nums;
  }
  .tfm-pad { padding: var(--sp-4) var(--sp-6); }
  .tfm-head {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    min-inline-size: 0;
    padding: var(--sp-3) var(--sp-6);
  }
  .tfm-look {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .tfm-counts {
    flex: 1 1 0;
    min-inline-size: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .tfm-actions {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    flex: none;
    margin-inline-start: auto;
  }
  .tfm-alert { color: var(--warning); }
  .tfm-error {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    margin: var(--sp-3) var(--sp-6) 0;
    padding: var(--sp-3) var(--sp-4);
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-s);
  }
  .tfm-error.bad { background: var(--danger-soft); color: var(--danger); }
  .tfm-error > :global(svg) { flex: none; margin-block-start: var(--sp-2); }
  .tfm-error p {
    flex: 1;
    min-inline-size: 0;
    margin: 0;
    padding-block: var(--sp-1);
    max-block-size: 30dvh;
    overflow-y: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    line-height: 1.5;
    color: var(--text);
  }
  .tfm-error button { flex: none; }
  .tfm-tabs {
    position: sticky;
    inset-block-start: 0;
    z-index: 2;
    flex: none;
    padding: var(--sp-2) var(--sp-5) 0;
    background: var(--bg);
  }
  .tfm-body {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    padding: var(--sp-5) var(--sp-6) var(--sp-8);
  }
  .tfm-views { margin-block-end: var(--sp-4); }
  /* A page, not a side panel: every view reads one step larger. */
  @container flow-monitor (min-width: 640px) {
    .tfm-body {
      --fs-xs: var(--tfm-small);
      --fs-s: var(--tfm-text);
    }
  }
  @container flow-monitor (max-width: 640px) {
    .tfm-head { flex-wrap: wrap; padding-inline: var(--sp-4); }
    .tfm-counts { order: 1; flex-basis: 100%; }
    .tfm-error { margin-inline: var(--sp-4); }
    .tfm-tabs { padding-inline: var(--sp-2); }
    .tfm-body { padding-inline: var(--sp-4); }
  }
  @media (pointer: coarse) {
    .tfm-actions > button { min-block-size: var(--hit-min); }
    .tfm-actions > :global(.icon-btn) { min-inline-size: var(--hit-min); }
  }
</style>
