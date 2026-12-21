<script lang="ts">
  // The top of the run column (ux.md §4.1, §2.3): the ring, the engine's
  // one-sentence headline (an always-mounted polite live region: only its
  // text changes) and the UI's ticking sub line, the facts line in names
  // (who, where, the PR and ticket, when, which version), then the one runState card.
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { elapsed } from '../../../lib/statusWords';
  import type { Criterion, RunState, WorkflowGraph, WorkflowRun } from '../../../lib/api/types';
  import type { RunSync } from '../runSync.svelte';
  import { runOrigin } from '../runRoute';
  import RunOrbit from './RunOrbit.svelte';
  import StateCards from './StateCards.svelte';
  import { ago, clockTime, headline, orbitTime, originIds, originLabel, originLink, subLine } from './runWords';
  import { isHttpUrl } from '../../../lib/browserDeepLink';
  /** An outside link only when it is http(s): these come from integrations and step outputs. */
  const web = (u: string | null | undefined): u is string => !!u && isHttpUrl(u);
  import type { StepEntry } from './stepOrder';

  import RunEvidence from './RunEvidence.svelte';

  interface Props {
    graph: WorkflowGraph;
    run: WorkflowRun;
    runState: RunState;
    word: string;
    waitingOwner?: string;
    entries: readonly StepEntry[];
    sync: RunSync;
    now: number;
    nodeName: (id: string) => string;
    criteria?: readonly Criterion[];
    onopenstep: (nodeId: string, tab?: string) => void;
    /** Live updates stopped: when the page last heard of the run (ux.md §4.6). */
    staleSince?: number | null;
    /** The run's exact workflow version could not be fetched; showing current definition instead. */
    fellBackToCurrentDef?: boolean;
    /** Both historical and current workflow definitions failed to load. */
    defUnavailable?: boolean;
    defError?: string | null;
    defRetrying?: boolean;
    onretrydef?: () => void;
  }
  let { graph, run, runState, word, waitingOwner = '', entries, sync, now, nodeName, criteria = [], onopenstep, staleSince = null, fellBackToCurrentDef = false, defUnavailable = false, defError = null, defRetrying = false, onretrydef }: Props = $props();

  const ov = $derived(run.overview ?? null);
  const live = $derived(run.status === 'pending' || run.status === 'running');
  const started = $derived(Date.parse(run.started_at));
  const total = $derived((run.finished_at ? Date.parse(run.finished_at) : now) - started);
  const failed = $derived(ov?.failed_step?.node_id ?? run.nodes.find(n => n.status === 'error')?.node_id);
  // The error and recovery actions live in StateCards, just below.
  const text = $derived(runState === 'failed' ? (failed ? `Stopped at ${nodeName(failed)}` : 'Run failed') : headline({ overview: ov, state: runState, currentStep: null, error: run.error ?? null, durationMs: run.finished_at ? total : null }) || nodeName(run.nodes.find((n) => n.status === 'running')?.node_id ?? '') || word);
  const sub = $derived(
    staleSince != null ? `Last update ${ago(now - staleSince)}`
    : waitingOwner ? 'The run continues when the owner decides.'
    : runState === 'failed' && run.finished_at ? `Finished ${ago(now - Date.parse(run.finished_at))}${ov?.typical_ms ? ` · usually about ${elapsed(ov.typical_ms)}` : ''}`
    : ov
      ? subLine(ov, { startedAt: run.started_at, finishedAt: run.finished_at, now, waitingSteps: run.nodes.filter((n) => n.phase === 'waiting').length })
      : run.finished_at ? `Finished ${ago(now - Date.parse(run.finished_at))}` : `Started at ${clockTime(run.started_at)}`,
  );
  const span = $derived(elapsed(total));
  const typicalSpan = $derived(ov?.typical_ms ? elapsed(ov.typical_ms) : undefined);
  const time = $derived(orbitTime(runState, span, typicalSpan));
  const chat = $derived(runOrigin(run.input));
  const origin = $derived(ov?.origin);
  const originText = $derived(originLabel(origin));
  const originUrl = $derived(originLink(origin));
  const subject = $derived(ov?.subject);
  /** A run from before Workflows moved to threads: no phases, no threads. */
  const older = $derived(!live && !ov && run.nodes.every((n) => !n.phases?.length && !n.thread));
</script>

<div class="top">
  <RunOrbit {entries} {runState} {word} centre={span} sub={time.sub} timeLabel={time.label} />
  <div class="sentence">
    <h2 class="headline" aria-live="polite" data-testid="wf-run-headline" dir="auto">{waitingOwner ? `Waiting for ${waitingOwner}` : text}</h2>
    <p class="sub" data-testid="wf-run-sub">{sub}</p>
  </div>
</div>

<StateCards graph={fellBackToCurrentDef || defUnavailable ? undefined : graph} {run} {runState} {sync} {nodeName} {onopenstep} {criteria} />

<p class="facts">
  {#if originText}
    <span class="fact" title={originIds(origin) || undefined} data-testid="wf-run-origin"><Icon name="user" size={13} /><span dir="auto">{originText}</span>{#if originUrl && web(originUrl.url)}<span class="dim">·</span><a href={originUrl.url} target="_blank" rel="noreferrer noopener" data-testid="wf-run-origin-link">{originUrl.label}</a>{/if}</span>
  {:else if chat}
    <span class="fact"><Icon name="comment" size={13} />Started from {chat.source}</span>
  {/if}
  {#if subject?.pr}
    <span class="fact"><Icon name="pr" size={13} />{#if web(subject.pr.url)}<a href={subject.pr.url} target="_blank" rel="noreferrer noopener">{subject.pr.repo || 'PR'} #{subject.pr.number}</a>{:else}{subject.pr.repo || 'PR'} #{subject.pr.number}{/if}</span>
  {:else if subject?.repo || subject?.branch}
    <span class="fact"><Icon name="branch" size={13} />{[subject.repo, subject.branch].filter(Boolean).join(' · ')}</span>
  {/if}
  {#if subject?.ticket}
    <span class="fact"><Icon name="ticket" size={13} />{#if web(subject.ticket.url)}<a href={subject.ticket.url} target="_blank" rel="noreferrer noopener">{subject.ticket.key}</a>{:else}{subject.ticket.key}{/if}</span>
  {/if}
  <span class="fact"><Icon name="clock" size={13} />Started {clockTime(run.started_at)}{run.workflow_version ? ` · version ${run.workflow_version}` : ''}</span>
  {#if fellBackToCurrentDef}
    <span class="chip" title="Version {run.workflow_version} wasn’t available, so step names come from the workflow’s current definition.">Current steps shown</span>
  {/if}
  {#if run.steering_queued?.length}
    <span class="fact" data-testid="wf-run-notes"><Icon name="note" size={13} />{run.steering_queued.length === 1 ? '1 note waiting' : `${run.steering_queued.length} notes waiting`} for the next step</span>
  {/if}
  {#if (run.resume_attempts ?? 0) > 0}
    <span class="fact"><Icon name="refresh" size={13} />Resumed after Otto restarted</span>
  {/if}
  {#if older}
    <span class="chip" title="This run finished before Workflows moved to threads: phase timings and conversations are not available; logs and outputs are.">Older run</span>
  {/if}
</p>
{#key run.id}
  <RunEvidence {run} graph={run.workflow_version && !fellBackToCurrentDef && !defUnavailable ? graph : null} {nodeName} {onopenstep} />
{/key}
{#if defUnavailable}
  <LoadState
    what="the workflow definition"
    errorTitle="Workflow definition unavailable"
    variant="compact"
    loading={defRetrying}
    error={defError || 'Step names, wiring, and criteria couldn’t be loaded.'}
    empty
    onretry={onretrydef}
  />
{/if}

<style>
  .top {
    display: flex;
    align-items: center;
    gap: var(--sp-6);
  }
  .sentence {
    min-inline-size: 0;
  }
  .headline {
    margin: 0;
    font-size: var(--fs-xl);
    font-weight: 600;
    line-height: 1.3;
    overflow-wrap: anywhere;
  }
  .sub {
    margin: 0;
    margin-block-start: var(--sp-2);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2) var(--sp-6);
    margin: 0;
    font-size: var(--fs-s);
  }
  .fact {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
  }
  .fact :global(svg) {
    color: var(--text-dim);
  }
  .fact a {
    color: var(--accent-text);
    text-decoration: none;
  }
  .dim {
    color: var(--text-dim);
  }
</style>
