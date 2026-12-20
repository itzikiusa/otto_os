<script lang="ts">
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import { announceShown } from '../../../lib/announce.svelte';
  import { plural } from '../../../lib/plural';
  import type { FlowView } from './flowRunState.svelte';
  import { inventory, speedGoal, type GraphTarget } from './factoryModel';
  import { linkedLimit } from './flowCapacity.svelte';
  import { durationLabel, needsYou, runMeta, type MonitorTab } from './flowModel';
  import FlowLiveTurns from './FlowLiveTurns.svelte';

  let { snap, monitor, change }: {
    snap: FlowRunSnapshot;
    monitor: (tab: MonitorTab) => void;
    change: (view: FlowView, target?: GraphTarget) => void;
  } = $props();
  const run = $derived(snap.run);
  const limit = linkedLimit();
  const info = $derived(inventory(snap, limit.value));
  const checkCount = $derived(snap.checks?.length ?? 0);
  const speed = $derived(speedGoal(snap));
  const firstCheck = $derived(snap.checks?.find(needsYou));
  const performance = $derived(info.count > 0 || info.candidates.length > 0 || (run.config.discovery_passes ?? 1) > 1);
  const latest = $derived(run.directions?.at(-1));
  const stopped = $derived(['completed', 'cancelled', 'failed', 'paused'].includes(run.status));
  const phase = $derived(info.current ?? info.remaining[0]);
  const heading = $derived(stopped ? runMeta(run.status).label : phase?.title ?? 'Preparing the run');
  const next = $derived(info.remaining.filter((s) => s !== phase));
  const capacity = $derived([
    run.config.max_total_tokens != null ? 'The token budget permits one turn at a time.'
      : info.configured > info.capacity ? 'Threads settings allow ' + info.capacity + ' of ' + info.configured + ' requested workers.' : '',
    info.writers < info.capacity && !run.config.read_only ? 'Worktrees limit writing to ' + info.writers + ' at a time.' : '',
  ].filter(Boolean).join(' '));
  const graph = (kind: 'step' | 'task', id: string) => change('graph', { kind, id });
  const status = $derived(run.status === 'completed' ? 'Run finished. Check the report for evidence and remaining risks.'
    : run.status === 'cancelled' ? 'Run canceled. The completed work and evidence are in the report.'
    : run.status === 'failed' ? 'Stopped during ' + (info.current?.title ?? 'this step') + '. Review the error before continuing.'
    : run.status === 'paused' ? 'Resume from the toolbar when ready.'
    : run.status === 'waiting_input' ? 'Waiting for a decision.'
    : info.queued.length ? 'Preparing the next assignment.' : 'Waiting for the next worker to start.');
</script>

<div class="overview" data-testid="factory-overview">
  <div class="title">
    <h3 class="ellipsis" title={heading}>{heading}</h3>
    {#if phase?.step_key === 'perf_scan' && phase.iteration}
      <span>Pass {phase.iteration} of {run.config.discovery_passes ?? 1}</span>
    {:else if phase?.iteration}
      <span>Round {phase.iteration}</span>
    {/if}
    <button class="btn small ghost" type="button" onclick={() => change('graph')}>{info.completed.length}/{snap.steps.filter((s) => s.status !== 'skipped').length} steps complete</button>
  </div>
  <div class="stats">
    <button type="button" onclick={() => monitor('agents')} data-testid="factory-active">
      <span>Active turns</span><strong>{info.running} / {info.capacity}</strong>
      <i aria-hidden="true" style:--portion={Math.min(100, 100 * info.running / info.capacity) + '%'}></i>
    </button>
    <button type="button" onclick={() => monitor('tasks')} data-testid="factory-tasks">
      <span>Tasks done</span><strong>{snap.tasks.length ? info.done.length + ' / ' + snap.tasks.length : '—'}</strong>
      <i aria-hidden="true" style:--portion={100 * info.done.length / (snap.tasks.length || 1) + '%'}></i>
    </button>
    <button type="button" onclick={() => monitor('checklist')} data-testid="factory-checks">
      <span>Checks passed</span><strong>{checkCount ? info.passed.length + ' / ' + checkCount : '—'}</strong>
      <i aria-hidden="true" style:--portion={100 * info.passed.length / (checkCount || 1) + '%'}></i>
    </button>
    <button type="button" onclick={() => monitor('review')} data-testid="factory-candidates">
      <span>{performance ? 'Candidates' : 'Confirmed'}</span>
      <strong>{performance ? info.candidates.length : info.confirmed.length}{info.count ? ' / ' + info.count : ''}</strong>
      <i aria-hidden="true" style:--portion={Math.min(100, 100 * (performance ? info.candidates.length : info.confirmed.length) / (info.count || snap.findings.length || 1)) + '%'}></i>
    </button>
  </div>
  {#if run.error_message}
    <div class="notice" class:problem={run.status === 'failed'} use:announceShown={run.error_message} dir="auto">{run.error_message}</div>
  {/if}
  <div class="split">
    <div class="workers">
      <div class="line">
        <h4>{stopped ? 'Run status' : 'Working now'}</h4>
        {#if info.waiting}<span class="warn">{info.waiting} waiting for shared work</span>
        {:else if info.active.length}<button type="button" class="text-link" title="View the timeline through the last update" onclick={() => change('graph', { kind: 'timeline' })}>{durationLabel(info.elapsed)} elapsed</button>{/if}
      </div>
      <FlowLiveTurns {snap} {info} ongraph={(id) => graph('task', id)} />
      {#if !info.active.length}
        <p>{status}</p>
        {#if stopped}<button type="button" class="btn small" onclick={() => change('report')}>Read report</button>{/if}
      {/if}
      {#if capacity || info.waiting || run.metrics?.resources?.warning}
        <p class="why" data-testid="factory-limits">
          {capacity}
          {#if info.waiting}Shared verification is busy. Other independent work can continue.{/if}
          {run.metrics?.resources?.warning ?? ''}
        </p>
      {/if}
      {#if firstCheck || info.questions.length}
        <button class="attention" type="button" onclick={() => monitor(firstCheck ? 'checklist' : 'questions')}>
          <strong>Needs you</strong>
          <span class="ellipsis" dir="auto">{firstCheck?.title ?? info.questions[0]?.question}</span>
          <span>Review →</span>
        </button>
      {:else if info.failed.length}
        <button type="button" class="attention" onclick={() => monitor('checklist')}>
          <strong>{info.failed.length} to resolve</strong><span class="ellipsis">{info.failed[0].title}</span>
        </button>
      {/if}
      {#if latest}
        <details class="direction">
          <summary>Latest direction · {latest.rethink ? (latest.plan ? 'Revised plan ready' : 'Rethink on resume') : 'For future turns'}</summary>
          <p dir="auto">{latest.message}</p>
          {#if latest.plan}<p dir="auto">Planner · {latest.plan}</p>{/if}
        </details>
      {/if}
    </div>
    <aside>
      <h4>{stopped ? 'Remaining' : 'Up next'}</h4>
      {#if info.queued.length}
        {#each info.queued.slice(0, 3) as task (task.id)}
          <button class="entry" type="button" onclick={() => graph('task', task.id)} title={task.title} data-testid="factory-next-{task.id}"><span class="ellipsis" dir="auto">{task.title}</span></button>
        {/each}
        <button type="button" class="text-link" onclick={() => monitor('tasks')}>{plural(info.queued.length, 'task')} queued</button>
      {:else if next.length}
        {#each next.slice(0, 3) as step (step.id)}
          <button class="entry" type="button" onclick={() => graph('step', step.id)} title={step.title} data-testid="factory-next-step-{step.id}"><span class="ellipsis">{step.title}</span></button>
        {/each}
      {:else}
        <p>{stopped ? 'No more steps queued.' : 'No later steps scheduled.'}</p>
      {/if}
      <h4>Decisions</h4>
      <button class="entry" type="button" onclick={() => monitor('questions')} data-testid="factory-questions">
        <span>AI answered</span><b>{info.ai.length}</b>
      </button>
      {#if info.deciding.length}<p>{info.deciding.length} delegated to AI</p>{/if}
      <button class="entry" type="button" onclick={() => monitor('questions')}>
        <span>Questions for you</span><b>{info.questions.length}</b>
      </button>
      {#if performance || speed}
        <h4>Evidence</h4>
        <button class="entry" type="button" onclick={() => monitor('review')}><span>Confirmed findings</span><b>{info.confirmed.length}</b></button>
        {#if !run.config.read_only && info.confirmed.length}
          <button class="entry" type="button" onclick={() => change('report')}><span>Verified fixes</span><b>{info.reverified.length} / {info.confirmed.length}</b></button>
        {/if}
        {#if speed}
          <button class="entry" type="button" onclick={() => change('report')} data-testid="factory-goal">
            <span>{speed.label}</span><b>{speed.actual != null ? speed.actual + '× / ' : ''}{speed.target}×</b>
          </button>
        {/if}
      {/if}
    </aside>
  </div>
  {#if info.done.length || info.completed.length}
    <details class="finished">
      <summary>Completed · {plural(info.done.length, 'task')} · {plural(info.completed.length, 'step')}</summary>
      {#each info.done as task (task.id)}<button class="entry" type="button" onclick={() => graph('task', task.id)} dir="auto">{task.title}</button>{/each}
      {#each info.completed as step (step.id)}<p>{step.title} · {durationLabel(step.active_secs)} worker time</p>{/each}
      <button type="button" class="text-link" onclick={() => change('history')}>Read history</button>
    </details>
  {/if}
</div>

<style>
  .overview { display: grid; gap: 12px; grid-template-columns: minmax(0, 1fr); font-size: var(--fs-s); }
  .title, .line, .attention, .entry { display: flex; align-items: center; gap: 8px; min-inline-size: 0; }
  .title, .line, p { color: var(--text-dim); }
  .title { font-size: var(--fs-xs); }
  h3, h4 { margin: 0; font-weight: 600; color: var(--text); }
  h3 { font-size: var(--fs-l); }
  h4 { font-size: var(--fs-s); }
  .title button { margin-inline-start: auto; flex-shrink: 0; }
  .line, .entry { justify-content: space-between; }
  .line { margin-block: 4px; font-size: var(--fs-xs); }
  .stats { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); border-block: 1px solid var(--border); padding-block: 6px; }
  .stats button, .attention, .entry, .text-link { appearance: none; background: transparent; color: inherit; border: 0; font: inherit; cursor: pointer; text-align: start; padding: 8px; border-radius: var(--radius-s); }
  .stats button { display: grid; min-inline-size: 0; gap: 2px; color: var(--text-dim); font-size: var(--fs-xs); }
  .stats button:hover, .entry:hover { background: var(--hover); }
  .stats strong { font-size: var(--fs-xl); font-weight: 600; color: var(--text); }
  .stats i { block-size: 3px; border-radius: var(--radius-s); background: var(--separator); margin-block-start: 4px; overflow: hidden; }
  .stats i::before { content: ''; display: block; inline-size: var(--portion); block-size: 100%; background: var(--accent-solid); }
  .split { display: grid; grid-template-columns: minmax(0, 1.8fr) minmax(196px, 1fr); align-items: start; gap: 16px; }
  .workers, .entry span { min-inline-size: 0; }
  aside { padding: 12px; background: var(--surface-2); border-radius: var(--radius-m); }
  aside h4:not(:first-child) { margin-block-start: 14px; }
  .entry { inline-size: 100%; padding-inline: 0; border-block-end: 1px solid var(--separator); border-radius: 0; }
  .entry b { flex-shrink: 0; font-weight: 500; }
  .text-link { padding-inline: 0; color: var(--accent-text); }
  .text-link:hover { text-decoration: underline; }
  p, .notice { margin: 8px 0; line-height: 1.5; overflow-wrap: anywhere; }
  .why { font-size: var(--fs-xs); }
  .notice, .attention { padding: 10px; border-radius: var(--radius-m); background: var(--accent-soft); color: var(--accent-text); }
  .attention { inline-size: 100%; margin-block: 6px; color: var(--warning); background: var(--warning-soft); }
  .attention .ellipsis { flex: 1; min-inline-size: 0; }
  .attention:hover { text-decoration: underline; }
  .warn { color: var(--warning); }
  .problem { color: var(--danger); background: var(--danger-soft); }
  .direction, .finished { border-block-start: 1px solid var(--border); padding-block-start: 10px; }
  summary { cursor: pointer; color: var(--text-dim); }
  @container factory (max-width: 580px) { .split { grid-template-columns: minmax(0, 1fr); } }
  @container factory (max-width: 410px) {
    .stats button { padding: 6px 2px; }
    .stats button span { line-height: 1.3; }
    .stats { align-items: end; }
    .title { flex-wrap: wrap; }
    .stats strong { font-size: var(--fs-l); }
  }
  @container factory (max-width: 320px) { .stats { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
  @media (pointer: coarse) { .entry, .attention, .text-link, summary { min-block-size: var(--hit-min); } }
</style>
