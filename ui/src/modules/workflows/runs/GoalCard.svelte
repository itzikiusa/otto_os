<script lang="ts">
  // A goal run's progress (ux.md §4.3, goal.md §3.5): how many criteria are
  // met, one row per criterion with its word, method and evidence (the
  // latest settled check's output), and the loop's budget. On the run page
  // when nothing more urgent has a card; in the Result's Criteria tab otherwise.
  // Reads revision-/generation-aware checkpoints shared through RunSync (ARCH-1).
  import { elapsed } from '../../../lib/statusWords';
  import type { Criterion, GoalProgress, WorkflowCheckpoint, WorkflowRun } from '../../../lib/api/types';
  import GoalEvidence from '../goal/GoalEvidence.svelte';
  import CriteriaTable from '../goal/CriteriaTable.svelte';
  import {
    activeMs,
    checksByStep,
    criterionRows,
    metCount,
    type ScopedCriterion,
  } from '../goal/goalCheck';

  interface Props {
    goal: GoalProgress;
    run: WorkflowRun;
    /** The check step(s)' criteria (from the run's graph). */
    criteria?: readonly (Criterion | ScopedCriterion)[];
    /** Shared live checkpoints from RunSync (falls back to `run.checkpoints`). */
    checkpoints?: readonly WorkflowCheckpoint[];
  }
  let { goal, run, criteria = [], checkpoints: sharedCheckpoints }: Props = $props();

  const checkpoints = $derived(sharedCheckpoints ?? run.checkpoints);
  const checks = $derived(checksByStep(run.nodes, checkpoints, criteria));
  const rows = $derived(criterionRows(criteria, checks, goal.awaiting ?? [], goal, checkpoints));
  const count = $derived(metCount(rows, goal));
  const settled = $derived(run.status !== 'pending' && run.status !== 'running');
  const activeTimeMs = $derived(activeMs(goal, checkpoints));
  const criteriaPct = $derived(count.total > 0 ? Math.min(100, Math.round((count.met / count.total) * 100)) : 0);
  const iterPct = $derived(goal.max_iterations > 0 ? Math.min(100, Math.round((goal.iteration / goal.max_iterations) * 100)) : 0);
  const timePct = $derived(goal.max_active_ms ? Math.min(100, Math.round((activeTimeMs / goal.max_active_ms) * 100)) : 0);
  const budgetPct = $derived(Math.max(iterPct, timePct));
  const kept = $derived.by(() => {
    const input = (run.input ?? {}) as { research_dir?: unknown; repos?: unknown[] };
    if (input.research_dir) return 'Findings are kept in the run’s research folder (Files).';
    return input.repos?.length ? `Work kept on branch otto-wf/${run.id}; nothing was pushed.` : null;
  });
</script>

<h3 class="title">Criteria {count.met} of {count.total} met</h3>
<div class="bars" role="group" aria-label="Goal progress">
  {#if count.total > 0}
    <div class="bar-row">
      <span class="bar-label">Criteria</span>
      <span class="track" role="progressbar" aria-label="Criteria met" aria-valuenow={criteriaPct} aria-valuemin={0} aria-valuemax={100}>
        <span class="fill ok" style:inline-size="{criteriaPct}%"></span>
      </span>
      <span class="bar-val">{count.met}/{count.total}</span>
    </div>
  {/if}
  <div class="bar-row">
    <span class="bar-label">Budget</span>
    <span class="track" role="progressbar" aria-label="Budget used" aria-valuenow={budgetPct} aria-valuemin={0} aria-valuemax={100}>
      <span class="fill" class:warn={budgetPct >= 80} style:inline-size="{budgetPct}%"></span>
    </span>
    <span class="bar-val">{budgetPct}%</span>
  </div>
</div>
{#if rows.length}<CriteriaTable {rows} /><GoalEvidence {run} {rows} {checkpoints} />{/if}
<p class="meta" data-testid="wf-goal-budget">
  Iteration {goal.iteration} of {goal.max_iterations} · {elapsed(activeTimeMs)}{goal.max_active_ms ? ` of ${elapsed(goal.max_active_ms)}` : ''} active
</p>
<p class="meta">Elapsed time includes pauses and waits. Only active attempts use this budget.</p>
{#if settled && kept}<p class="meta" data-testid="wf-goal-kept">{kept}</p>{/if}

<style>
  .title {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .bars {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .bar-row {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .bar-label {
    inline-size: 52px;
    flex: none;
  }
  .track {
    flex: 1;
    block-size: 5px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    overflow: hidden;
  }
  .fill {
    display: block;
    block-size: 100%;
    border-radius: var(--radius-s);
    background: var(--accent);
  }
  .fill.ok {
    background: var(--success);
  }
  .fill.warn {
    background: var(--warning);
  }
  .bar-val {
    flex: none;
    min-inline-size: 30px;
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  .meta {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
