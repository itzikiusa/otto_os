<script lang="ts">
  // "Needs you" (the top of the run page and of the inbox preview): every
  // wait of the run, each actionable where it is shown — the failure first
  // (its cause, Retry step, Edit & re-run…, Copy error), then approvals,
  // questions answered in place, checks to record and usage limits with the
  // time Otto continues, oldest first (runWaits.ts).
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { elapsed } from '../../../lib/statusWords';
  import type { RunState, WorkflowRun } from '../../../lib/api/types';
  import type { RunSync } from '../runSync.svelte';
  import ApprovalGate from './ApprovalGate.svelte';
  import GateCard from './GateCard.svelte';
  import QuestionGate from './QuestionGate.svelte';
  import VerifyGate from './VerifyGate.svelte';
  import { retryStep } from './runActions';
  import { clockTime, errorParts } from './runWords';
  import { runWaits } from './runWaits';

  interface Props {
    run: WorkflowRun;
    runState: RunState;
    sync: RunSync;
    now: number;
    nodeName: (id: string) => string;
    onopenstep: (nodeId: string, tab?: string) => void;
    /** "Edit & re-run…": the start form, pre-filled from this run. */
    onrunagain?: (run: WorkflowRun) => void;
  }
  let { run, runState, sync, now, nodeName, onopenstep, onrunagain }: Props = $props();

  const waits = $derived(runWaits(run, runState, nodeName));
  const people = $derived(waits.filter((w) => w.kind !== 'failure').length);
  const waited = (since: number): string => (since > 0 && now > since ? `waiting ${elapsed(now - since)}` : '');

  function failureEndedIso(startedAt: string | null | undefined, durationMs: number | null | undefined, fallback: string | null | undefined): string | null | undefined {
    const endedMs = startedAt && durationMs != null ? Date.parse(startedAt) + durationMs : NaN;
    const endedDt = Number.isFinite(endedMs) ? new Date(endedMs) : null;
    return endedDt && !Number.isNaN(endedDt.getTime()) ? endedDt.toISOString() : fallback;
  }

  const failure = $derived.by(() => {
    const fs = run.overview?.failed_step;
    const node = run.nodes.find((n) => n.node_id === fs?.node_id) ?? run.nodes.find((n) => n.status === 'error');
    const error = fs?.error ?? node?.error ?? run.error ?? 'The run failed.';
    const child = node?.children?.find((c) => c.status === 'error');
    const ended = failureEndedIso(node?.started_at, node?.duration_ms, run.finished_at);
    const meta = [node ? nodeName(node.node_id) : fs?.name, child?.label, child ? null : node?.thread?.provider, ended ? `failed at ${clockTime(ended)}` : null];
    return { ...errorParts(error), raw: error, meta: meta.filter(Boolean).join(' · ') };
  });
</script>

{#if waits.length}
  <div class="stack" role="region" aria-label="Needs you" data-testid="wf-needs-you">
    {#if people > 1}<h3 class="head">Needs you · {people}</h3>{/if}
    {#each waits as w (w.key)}
      {#if w.kind === 'failure'}
        <GateCard kind="error" tone="danger" icon="x" title={failure.title}>
          {#if failure.body}<p class="g-body" dir="auto">{failure.body}</p>{/if}
          {#if failure.meta}<p class="g-meta" dir="auto">{failure.meta}</p>{/if}
          <div class="g-actions">
            <button type="button" class="btn small" onclick={() => void copyWithToast(failure.raw, 'Error')}><Icon name="copy" size={12} />Copy error</button>
            {#if w.nodeId}
              {@const id = w.nodeId}
              <button type="button" class="btn small" onclick={() => onopenstep(id, 'conversation')}><Icon name="chevronRight" size={12} />Jump to failed step</button>
              {#if onrunagain}<button type="button" class="btn small" data-testid="wf-failure-rerun" onclick={() => onrunagain(run)}><Icon name="edit" size={12} />Edit &amp; re-run…</button>{/if}
              <button type="button" class="btn small" data-testid="wf-failure-retry" onclick={() => void retryStep(run.id, id, true, { stepName: w.name, canRetryOnly: true })}><Icon name="refresh" size={12} />Re-run from “{w.name}”…</button>
            {/if}
          </div>
        </GateCard>
      {:else if w.kind === 'approval'}
        <ApprovalGate {run} wait={w} {sync} aside={waited(w.since)} {onopenstep} />
      {:else if w.kind === 'question'}
        <QuestionGate wait={w} aside={waited(w.since)} {onopenstep} />
      {:else if w.kind === 'verify'}
        <VerifyGate {run} wait={w} aside={waited(w.since)} />
      {:else}
        <GateCard kind="limit" icon="clock" title={w.ref?.text || `The usage limit stopped ${w.name}.`} aside={waited(w.since)}>
          {#if w.ref?.resets_at}<p class="g-body">Otto continues it at {clockTime(w.ref.resets_at)}, when the limit resets.</p>
          {:else}<p class="g-meta">The provider did not say when the limit resets. Stop the run, or wait and retry the step.</p>{/if}
        </GateCard>
      {/if}
    {/each}
  </div>
{/if}

<style>
  .stack {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .head {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--warning);
  }
</style>
