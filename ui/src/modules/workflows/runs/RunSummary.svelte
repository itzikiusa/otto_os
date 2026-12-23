<script lang="ts">
  // The run beside the Runs list: what happened in one sentence, who started
  // it, what it asks for now, and its steps as flat rows — a failed one open
  // in place, the ones that never started folded. The ring, the timeline,
  // the notes, cost and exports are on the full run page.
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { isHttpUrl } from '../../../lib/browserDeepLink';
  import type { Criterion, RunState, WorkflowRun } from '../../../lib/api/types';
  import type { RunSync } from '../runSync.svelte';
  import FailedStep from './FailedStep.svelte';
  import NeedsYouStack from './NeedsYouStack.svelte';
  import StateCards from './StateCards.svelte';
  import { cancelQueued, stopRun } from './runActions';
  import { ago, headline, originIds, stepLine2, stepRowTiming, stepWord, type StepGlyph } from './runWords';
  import { restWords, splitSteps, summaryLine, summaryTitle } from './runSummary';
  import { stepNumber, type StepItem } from './stepOrder';

  interface Props {
    run: WorkflowRun;
    runState: RunState;
    sync: RunSync;
    now: number;
    /** The workflow's name. */
    name: string;
    steps: readonly StepItem[];
    failedNode: string | null;
    criteria: readonly Criterion[];
    nodeName: (id: string) => string;
    /** The run's one next action (Retry, Resume, Run again). */
    primary: { label: string; icon: IconName; go: () => void } | null;
    /** Live updates stopped: when the page last heard of the run. */
    staleSince: number | null;
    /** The step names couldn't be read. */
    defError: string | null;
    defRetrying: boolean;
    onretrydef: () => void;
    /** The full run page, at a step (and its tab) or at the run. */
    onopen: (nodeId: string | null, tab?: string) => void;
  }
  let { run, runState, sync, now, name, steps, failedNode, criteria, nodeName, primary, staleSince, defError, defRetrying, onretrydef, onopen }: Props = $props();

  const live = $derived(run.status === 'pending' || run.status === 'running');
  const ov = $derived(run.overview ?? null);
  const failedStep = $derived(steps.find((s) => s.id === failedNode) ?? null);
  const title = $derived(summaryTitle(name, runState, failedStep && stepNumber(steps, failedStep)));
  const subject = $derived(ov?.subject);
  const where = $derived([subject?.branch, subject?.repo].filter(Boolean).join(' in '));
  const line = $derived(staleSince != null ? `Last update ${ago(now - staleSince)}`
    : summaryLine({ origin: ov?.origin, startedAt: run.started_at, finishedAt: run.finished_at, typicalMs: ov?.typical_ms, state: runState }, now));
  /** The engine's sentence, where the title and the cards don't already say it. */
  const says = $derived(ov?.headline && ['running', 'waiting', 'queued', 'paused', 'succeeded'].includes(runState)
    ? headline({ overview: ov, state: runState, currentStep: null, error: null, durationMs: null }) : '');
  const parts = $derived(splitSteps(steps, live));
  let restOpen = $state(false);

  const GLYPH: Record<StepGlyph, { icon: IconName; tone: string }> = {
    done: { icon: 'check', tone: 'success' }, failed: { icon: 'x', tone: 'danger' }, working: { icon: 'play', tone: 'success' },
    needs: { icon: 'shield', tone: 'warning' }, clock: { icon: 'clock', tone: '' }, dash: { icon: 'stop', tone: '' }, pending: { icon: 'clock', tone: '' },
  };
  /** Words the row's icon and time already say. */
  const PLAIN = new Set(['Done', 'Failed', 'Working']);
  const errorOf = (s: StepItem): string => s.node.error ?? (s.id === failedNode ? ov?.failed_step?.error ?? run.error : null) ?? 'The step failed.';
</script>

{#snippet step(s: StepItem)}
  {@const w = stepWord(s.node, { now, run: runState, kind: s.kind, showDuration: false })}
  {@const broken = s.node.status === 'error'}
  {@const g = GLYPH[w.glyph]}
  {@const doing = s.node.status === 'running' ? stepLine2(s.node) : ''}
  <li class="step" class:broken data-testid="inbox-step" data-node-id={s.id} data-status={s.node.status}>
    <button type="button" class="line" title="Open {s.name} on the run page" onclick={() => onopen(s.id)}>
      <span class="g {g.tone}"><Icon name={g.icon} size={13} /></span>
      <span class="name ellipsis" dir="auto">{s.name}</span>
      {#if doing}<span class="doing ellipsis" dir="auto">{doing}</span>{/if}
      <span class="time"><span class:sr-only={PLAIN.has(w.word)}>{w.word}</span> {stepRowTiming(s.node, now)}</span>
    </button>
    {#if broken}<FailedStep runId={run.id} node={s.node} error={errorOf(s)} />{/if}
  </li>
{/snippet}

<div class="sum">
<header class="head">
  <div class="who">
    <h2 class="title" aria-live="polite" dir="auto" data-testid="wf-run-headline">{title}</h2>
    <p class="sub" data-testid="wf-run-sub" title={originIds(ov?.origin) || undefined}>
      {#if subject?.pr}
        {@const label = `${subject.pr.repo || 'PR'} #${subject.pr.number}`}
        {#if subject.pr.url && isHttpUrl(subject.pr.url)}<a href={subject.pr.url} target="_blank" rel="noreferrer noopener">{label}</a>{:else}{label}{/if}.
      {:else if where}<bdi>{where}</bdi>.{/if}
      {#if subject?.ticket}
        {#if subject.ticket.url && isHttpUrl(subject.ticket.url)}<a href={subject.ticket.url} target="_blank" rel="noreferrer noopener">{subject.ticket.key}</a>{:else}{subject.ticket.key}{/if}.
      {/if}
      {line}
    </p>
  </div>
  <div class="acts">
    <button type="button" class="btn ghost" onclick={() => onopen(null)}>Open full run</button>
    {#if primary}
      <button type="button" class="btn" data-testid="inbox-run-action" onclick={primary.go}>{primary.label}</button>
    {:else if runState === 'queued'}
      <button type="button" class="btn" onclick={() => void cancelQueued(run.id)}>Cancel run</button>
    {:else if runState === 'running' || runState === 'waiting'}
      <button type="button" class="btn danger" onclick={() => void stopRun(run.id)}><Icon name="stop" size={12} /> Stop run…</button>
    {/if}
  </div>
</header>

  {#if says}<p class="says" dir="auto">{says}</p>{/if}
  <NeedsYouStack {run} {runState} {sync} {now} {nodeName} failure={false} onopenstep={(id, tab) => onopen(id, tab)} />
  <StateCards {run} {runState} {sync} {criteria} />
  {#if defError}
    <LoadState what="the workflow definition" errorTitle="Workflow definition unavailable" variant="compact" loading={defRetrying} error={defError} empty onretry={onretrydef} />
  {/if}
{#if runState === 'failed' && !parts.shown.some((s) => s.node.status === 'error')}
  <p class="lost" dir="auto">{ov?.failed_step?.error ?? run.error ?? 'The run failed.'}</p>
{/if}
<div>
<ol class="steps">
  {#each parts.shown as s (s.id)}{@render step(s)}{/each}
</ol>
{#if parts.rest.length}
  <button type="button" class="fold" aria-expanded={restOpen} data-testid="inbox-steps-rest" onclick={() => (restOpen = !restOpen)}>
    <span class="chev" class:open={restOpen}><Icon name="chevronRight" size={12} /></span>{restWords(parts.rest.length, live)}
  </button>
  {#if restOpen}<ol class="steps">{#each parts.rest as s (s.id)}{@render step(s)}{/each}</ol>{/if}
{/if}
</div>
</div>

<style>
  .sum { display: flex; flex-direction: column; gap: var(--sp-5); min-inline-size: 0; }
  .head { display: flex; flex-wrap: wrap; align-items: flex-start; gap: var(--sp-4) var(--sp-5); }
  .who { flex: 1 1 280px; min-inline-size: 0; }
  .title { margin: 0; font-size: var(--fs-xl); font-weight: 600; line-height: 1.3; overflow-wrap: anywhere; }
  .sub { margin: var(--sp-1) 0 0; color: var(--text-dim); font-size: var(--fs-m); overflow-wrap: anywhere; }
  .sub a { color: var(--accent-text); text-decoration: none; }
  .acts { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-3); }
  .says, .lost { margin: 0; font-size: var(--fs-m); overflow-wrap: anywhere; }
  .lost { color: var(--danger); }
  .steps { margin: 0; padding: 0; list-style: none; }
  .step { border-block-end: 1px solid var(--separator); }
  .line {
    display: flex; align-items: center; gap: var(--sp-4); inline-size: 100%; min-block-size: 36px;
    padding: 0; border: 0; border-radius: var(--radius-s); background: transparent; color: var(--text); font: inherit; font-size: var(--fs-m); text-align: start; cursor: pointer;
  }
  .line:hover { background: var(--hover); }
  .line:focus-visible { outline-offset: -2px; }
  .g { display: inline-flex; flex: none; color: var(--text-dim); }
  .g.success { color: var(--success); }
  .g.danger { color: var(--danger); }
  .g.warning { color: var(--warning); }
  .name { flex: 0 1 auto; min-inline-size: 0; }
  .broken .name { font-weight: 600; }
  .doing { flex: 1 1 0; min-inline-size: 0; color: var(--text-dim); font-size: var(--fs-s); }
  .time { flex: none; margin-inline-start: auto; color: var(--text-dim); font-size: var(--fs-s); font-variant-numeric: tabular-nums; }
  .fold {
    display: inline-flex; align-items: center; gap: var(--sp-3); min-block-size: 36px; padding: 0; border: 0;
    background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-m); cursor: pointer;
  }
  .fold:hover { color: var(--text); }
  .chev { display: inline-flex; }
  .chev:dir(rtl) { scale: -1 1; }
  .chev.open { rotate: 90deg; }
  @media (pointer: coarse) { .line, .fold { min-block-size: var(--hit-min); } }
</style>
