<script module lang="ts">
  import type { AttentionRef, Criterion, WorkflowRun, RunState } from '../../../lib/api/types';

  /** Which card the run shows (ux.md §4.3): exactly one or none. */
  export type CardKind = 'error' | 'approval' | 'question' | 'limit' | 'verify' | 'hold' | 'delivered' | 'goal' | null;

  /** The oldest person-wait of the run (the overview's, else a step's own). */
  export function oldestWait(run: WorkflowRun): AttentionRef | null {
    const a = run.overview?.attention?.[0];
    if (a) return a;
    for (const n of run.nodes) if (n.status === 'running' && n.attention) return { ...n.attention, node_id: n.node_id, name: n.node_id };
    return null;
  }

  export function cardKind(run: WorkflowRun, runState: RunState): CardKind {
    if (runState === 'failed') return 'error';
    if (runState === 'blocked' || runState === 'exhausted') return 'hold';
    if (runState === 'needs_you') {
      const kind = oldestWait(run)?.kind;
      if (kind === 'question') return 'question';
      if (kind === 'usage_limit') return 'limit';
      if (kind === 'verify') return 'verify';
      return 'approval';
    }
    if (runState === 'succeeded' && run.overview?.deliverables?.length) return 'delivered';
    if (run.overview?.goal) return 'goal';
    return null;
  }
</script>

<script lang="ts">
  // The run's one state card (ux.md §4.3) for what is not a wait on a person
  // (those are the "Needs you" stack, NeedsYouStack.svelte): a held goal
  // (Resume, Extend and resume…), what the run delivered, or a goal run's
  // criteria.
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { elapsed } from '../../../lib/statusWords';
  import type { RunSync } from '../runSync.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { extendProblem, extendProposal } from '../goal/goalExtend';
  import type { ScopedCriterion } from '../goal/goalCheck';
  import { resumeRun, steerRun } from './runActions';
  import { isHttpUrl } from '../../../lib/browserDeepLink';
  import { deliverablesInOrder, deliverableWord } from './runWords';
  import GoalCard from './GoalCard.svelte';

  interface Props {
    run: WorkflowRun;
    runState: RunState;
    sync: RunSync;
    criteria?: readonly (Criterion | ScopedCriterion)[];
  }
  let { run, runState, sync, criteria = [] }: Props = $props();

  const kind = $derived.by(() => {
    const k = cardKind(run, runState);
    return k === 'hold' || k === 'delivered' || k === 'goal' ? k : null;
  });

  const holdSummary = $derived.by(() => {
    const g = run.overview?.goal;
    if (!g) return '';
    const parts = [
      g.criteria_total ? `Criteria ${g.criteria_met ?? 0} of ${g.criteria_total} met` : '',
      `Iteration ${g.iteration} of ${g.max_iterations}`,
      `${elapsed(g.active_ms)}${g.max_active_ms ? ` of ${elapsed(g.max_active_ms)}` : ''} active`,
    ];
    return parts.filter(Boolean).join(' · ');
  });

  // Hold: Extend and resume… (caps +50 %, never at or below what is used).
  let extending = $state(false);
  let actionBusy = $state<'extend' | 'resume' | null>(null);
  let iterations = $state(0);
  let minutes = $state(0);
  const extendBlocked = $derived(extendProblem(run.overview?.goal, iterations, minutes));
  function openExtend(): void {
    ({ iterations, minutes } = extendProposal(run.overview?.goal));
    extending = true;
  }
  async function extend(): Promise<void> {
    if (extendBlocked || actionBusy) return;
    actionBusy = 'extend';
    try {
      if (await resumeRun(run.id, { iterations, active_s: minutes * 60 })) extending = false;
    } finally {
      actionBusy = null;
    }
  }
  async function resumeHeld(): Promise<void> {
    if (actionBusy) return;
    actionBusy = 'resume';
    try {
      await resumeRun(run.id);
    } finally {
      actionBusy = null;
    }
  }
</script>

{#if kind}
  <section class="scard {kind}" data-testid="wf-run-card" data-kind={kind} aria-label="Run status">
    {#if kind === 'hold'}
      <h3 class="title"><Icon name="pause" size={13} /><span dir="auto">{run.overview?.hold?.reason ?? run.hold?.reason ?? 'The run is held.'}</span></h3>
      {#if holdSummary}<p class="meta">{holdSummary}</p>{/if}
      <div class="actions">
        {#if runState === 'exhausted'}
          <button type="button" class="btn primary" data-testid="wf-hold-extend" disabled={actionBusy !== null} onclick={openExtend}>Extend and resume…</button>
        {:else}
          <button type="button" class="link" data-testid="wf-hold-note" disabled={actionBusy !== null} onclick={() => steerRun(run.id)}>Add a note first</button>
          <button type="button" class="btn primary" data-testid="wf-hold-resume" disabled={actionBusy !== null} onclick={() => void resumeHeld()}>{actionBusy === 'resume' ? 'Resuming…' : 'Resume'}</button>
        {/if}
      </div>
    {:else if kind === 'delivered'}
      <h3 class="title">Delivered</h3>
      <ul class="deliv">
        {#each deliverablesInOrder(run.overview?.deliverables ?? []) as d, i (i)}
          {@const w = deliverableWord(d)}
          <li class={w.tone}>
            <Icon name={d.state === 'done' ? 'check' : d.state === 'failed' ? 'x' : 'clock'} size={13} />
            <span class="dl" dir="auto">{d.label}</span>
            {#if d.url && isHttpUrl(d.url)}<a href={d.url} target="_blank" rel="noreferrer noopener">{w.word}</a>{:else}<span class="dw">{w.word}</span>{/if}
          </li>
        {/each}
      </ul>
    {:else if kind === 'goal' && run.overview?.goal}
      <GoalCard goal={run.overview.goal} {run} {criteria} checkpoints={sync.checkpoints} />
    {/if}
  </section>
{/if}

{#if extending}
  <Modal title="Extend and resume" dismissable={actionBusy !== 'extend'} onclose={() => { if (actionBusy !== 'extend') extending = false; }} bottom>
    <label class="field">Iterations<input class="input" type="number" min={(run.overview?.goal?.iteration ?? 0) + 1} max="50" bind:value={iterations} /></label>
    <label class="field">Active time (minutes)<input class="input" type="number" min="15" max="480" bind:value={minutes} /></label>
    <p class="meta">New totals for the loop that ran out{run.overview?.goal ? `: it used ${run.overview.goal.iteration} iterations and ${elapsed(run.overview.goal.active_ms)}` : ''}.</p>
    {#if extendBlocked}<p class="meta warn" use:announceShown={{ text: extendBlocked, assertive: true }}>{extendBlocked}</p>{/if}
    {#snippet footer()}
      <button type="button" class="btn" disabled={actionBusy === 'extend'} onclick={() => (extending = false)}>Cancel</button>
      <button type="button" class="btn primary" disabled={!!extendBlocked || actionBusy === 'extend'} onclick={() => void extend()}>{actionBusy === 'extend' ? 'Resuming…' : 'Extend and resume'}</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .scard {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding: var(--sp-5) var(--sp-6);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
  }
  .scard.hold {
    border-color: var(--warning);
    background: var(--warning-soft);
  }
  .title {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .title :global(svg) {
    flex: none;
    margin-block-start: var(--sp-1);
  }
  .meta {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    gap: var(--sp-4);
  }
  .link {
    align-self: flex-start;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .deliv {
    display: flex;
    flex-direction: column;
    margin: 0;
    padding: 0;
    list-style: none;
    font-size: var(--fs-m);
  }
  .deliv li {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    padding-block: var(--sp-3);
    border-block-start: 1px solid var(--border);
  }
  .deliv li:first-child {
    border-block-start: 0;
  }
  .deliv li.success :global(svg) {
    color: var(--success);
  }
  .deliv li.danger {
    color: var(--danger);
  }
  .deliv li.warning :global(svg) {
    color: var(--warning);
  }
  .dl {
    flex: 1;
    min-inline-size: 0;
  }
  .dw,
  .deliv a {
    flex: none;
    font-size: var(--fs-s);
  }
  .dw {
    color: var(--text-dim);
  }
  .deliv a {
    color: var(--accent-text);
  }
  .meta.warn {
    color: var(--warning);
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    margin-block-end: var(--sp-5);
    font-size: var(--fs-m);
  }
  /* Phone: the card's buttons are full-width halves, 44 px. */
  @media (max-width: 640px) {
    .actions > :global(*),
    .actions :global(.btn) {
      flex: 1;
      min-block-size: 44px;
    }
  }
</style>
