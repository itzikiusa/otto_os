<script module lang="ts">
  import { getCollator } from '../../../lib/intlCache';
  const FLOW_TASK_COLLATOR = getCollator();
</script>

<script lang="ts">
  // Flow Monitor › Tasks: the live task board — semantic status, owned files,
  // who works it, a jump into the worker's thread, its linked checks, skill/eval
  // checks, review notes; in sections by task group when there are two or more.
  import type { FlowRunSnapshot, FlowTaskStatus, ThreadFlowTask } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import FlowThreadLink from './FlowThreadLink.svelte';
  import { taskProgress } from './flowCapacity';
  import { BET, TASK_STATUS, betLedger, betOutcome, compactNumber, taskMeta, taskCheckState, timesLabel } from './flowModel';
  import { harnessLabel, modelLabel } from './flowProviders';
  import { plural } from '../../../lib/plural';

  let { snap }: { snap: FlowRunSnapshot } = $props();
  let filter = $state<FlowTaskStatus | ''>('');
  const tasks = $derived(filter ? snap.tasks.filter((t) => t.status === filter) : snap.tasks);
  // Per-status counts, so the filter says where the work is before it's opened.
  const metric = $derived(betLedger(snap).metric);
  /** Task groups (services or feature slices), shown as sections when there are two or more. */
  const groupNames = $derived(
    [...new Set(snap.tasks.map((t) => t.group?.trim() || 'Other'))].sort(
      (a, b) => Number(a === 'Other') - Number(b === 'Other') || FLOW_TASK_COLLATOR.compare(a, b),
    ),
  );
  const tasksByGroup = $derived.by(() => {
    const map = new Map<string, ThreadFlowTask[]>();
    for (const t of tasks) {
      const g = t.group?.trim() || 'Other';
      const bucket = map.get(g);
      if (bucket) bucket.push(t);
      else map.set(g, [t]);
    }
    return map;
  });
  const progress = $derived(taskProgress(snap));
  const byStatus = $derived(snap.tasks.reduce<Record<string, number>>((n, t) => ((n[t.status] = (n[t.status] ?? 0) + 1), n), {}));
</script>

{#if snap.tasks.length === 0}
  <EmptyState icon="listCheck" title="No tasks yet" body="Tasks appear here as soon as the plan is split into work." />
{:else}
  <div class="ftv-filter">
    <label>
      <span>Status</span>
      <select class="input" bind:value={filter} data-testid="flow-tasks-filter">
        <option value="">All ({snap.tasks.length})</option>
        {#each Object.entries(TASK_STATUS) as [k, m] (k)}<option value={k}>{m.label}{byStatus[k] ? ` (${byStatus[k]})` : ''}</option>{/each}
      </select>
    </label>
    {#if progress}<span class="ftv-progress" data-testid="flow-tasks-progress">{progress.summary}</span>{/if}
  </div>
  {#if groupNames.length > 1}
    {#each groupNames as name (name)}
      {@const list = tasksByGroup.get(name) ?? []}
      {#if list.length}
        <section class="ftv-group" data-testid="flow-task-group">
          <h4 class="ftv-h"><span dir="auto">{name}</span> <span class="num">{list.length}</span></h4>
          <ul class="ftv">{#each list as t (t.id)}{@render card(t)}{/each}</ul>
        </section>
      {/if}
    {/each}
    {#if !tasks.length}<p class="ftv-none">No tasks with this status.</p>{/if}
  {:else}
    <ul class="ftv" data-testid="flow-tasks">
      {#each tasks as t (t.id)}{@render card(t)}{:else}<li class="ftv-none">No tasks with this status.</li>{/each}
    </ul>
  {/if}
{/if}

{#snippet card(t: ThreadFlowTask)}
  {@const cs = taskCheckState(snap.checks ?? [], t.id)}
  <li class="ftv-card" data-testid="flow-task-{t.id}" data-status={t.status}>
    <div class="ftv-top">
      <span class="ftv-seq">#{t.seq}</span>
      <strong class="ftv-title">{t.title}</strong>
      <FlowBadge meta={taskMeta(t.status)} testid="flow-task-status-{t.id}" />
    </div>
    {#if t.description}<p class="ftv-desc">{t.description}</p>{/if}
    {#if t.bet}
      {@const b = t.bet}
      <div class="ftv-bet" data-testid="flow-task-bet-{t.id}">
        <span class="ftv-bet-h" dir="auto"><Icon name="target" size={12} />{b.hypothesis || 'Bet'}</span>
        <span class="ftv-bet-n">
          {#if b.expected}<span>expected {b.expected}</span>{/if}
          {#if b.measured != null}<span>measured {b.measured}{metric?.unit ?? ''}{timesLabel(b.measured, metric) ? ` · ${timesLabel(b.measured, metric)}` : ''}</span>{/if}
          {#if b.kept != null}<FlowBadge meta={BET[betOutcome(b.kept)]} testid="flow-task-bet-outcome-{t.id}" />{/if}
        </span>
        {#if b.note}<span class="ftv-bet-why" dir="auto">{b.note}</span>{/if}
      </div>
    {/if}
    {#if t.owned_files.length > 0}
      <div class="ftv-files">
        {#each t.owned_files as f (f)}<code class="ftv-file" title={f}>{f.replace(/\/+$/, '').split('/').pop() || f}</code>{/each}
      </div>
    {/if}
    <div class="ftv-meta">
      {#if t.assigned_provider}<span>{harnessLabel(t.assigned_provider)}{t.assigned_model ? ` · ${modelLabel(t.assigned_provider, t.assigned_model)}` : ''}</span>{/if}
      {#if cs.total}<span class="ftv-state" class:fail={cs.failing > 0} data-testid="flow-task-checks-{t.id}">{cs.passed} of {plural(cs.total, 'check')} passed{cs.failing ? ` · ${cs.failing} failing` : ''}</span>{/if}
    {#if t.fix_attempts > 0}<span>{plural(t.fix_attempts, 'fix attempt')}</span>{/if}
      {#if t.tokens_used}<span>{compactNumber(t.tokens_used)} tokens</span>{/if}
      <FlowThreadLink sessionId={t.assigned_session_id} testid="flow-task-open-{t.id}" />
    </div>
    {#if t.skill_checks.length > 0 || t.required_skills.length > 0}
      <div class="ftv-checks" aria-label="Skill and eval checks">
        <!-- By position: a PATCHed task may list one skill twice (a key clash crashes the board). -->
        {#each t.skill_checks as c, i (i)}
          <span class="ftv-check" class:pass={c.passed === true} class:fail={c.passed === false} title="{c.passed === true ? 'Passed' : c.passed === false ? 'Failed' : 'Pending'}{c.detail ? ` — ${c.detail}` : ''}" data-state={c.passed === true ? 'passed' : c.passed === false ? 'failed' : 'pending'}>
            <Icon name={c.passed === true ? 'check' : c.passed === false ? 'x' : 'clock'} size={12} />{c.kind === 'eval' ? 'eval · ' : ''}{c.skill}
          </span>
        {/each}
        {#each t.required_skills.filter((s) => !t.skill_checks.some((c) => c.skill === s)) as s (s)}
          <span class="ftv-check"><Icon name="clock" size={12} />{s}</span>
        {/each}
      </div>
    {/if}
    {#if t.review_notes}<p class="ftv-notes"><Icon name="comment" size={12} />{t.review_notes}</p>{/if}
  </li>
{/snippet}

<style>
  .ftv-filter,
  .ftv-filter label {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 6px;
  }
  .ftv-filter {
    column-gap: 12px;
    margin-block-end: 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ftv-progress {
    font-variant-numeric: tabular-nums;
  }
  .ftv {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  /* A wide run page: cards side by side, each as tall as its row. */
  @container flow-monitor (min-width: 860px) {
    .ftv {
      display: grid;
      grid-template-columns: repeat(auto-fill, minmax(400px, 1fr));
    }
  }
  .ftv-group {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-block-end: 10px;
  }
  .ftv-h {
    margin: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .ftv-state.fail {
    color: var(--danger);
  }
  .ftv-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .ftv-card[data-status='skipped'] {
    opacity: 0.7;
  }
  .ftv-top {
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  .ftv-seq {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .ftv-title {
    flex: 1;
    min-inline-size: 0;
    font-size: var(--fs-s);
    font-weight: 500;
    overflow-wrap: anywhere;
  }
  .ftv-desc,
  .ftv-notes {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .ftv-notes {
    display: flex;
    gap: 4px;
    color: var(--text);
  }
  .ftv-files,
  .ftv-checks,
  .ftv-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ftv-file {
    max-inline-size: 180px;
    overflow: hidden;
    text-overflow: ellipsis;
    padding: 2px 6px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  .ftv-check {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 6px;
    border-radius: 999px;
    background: var(--surface-2);
  }
  .ftv-check.pass {
    background: var(--success-soft);
    color: var(--success);
  }
  .ftv-check.fail {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .ftv-bet {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .ftv-bet-h {
    display: flex;
    gap: 4px;
    align-items: baseline;
    overflow-wrap: anywhere;
  }
  .ftv-bet-n {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 10px;
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .ftv-bet-why {
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .ftv-none {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
