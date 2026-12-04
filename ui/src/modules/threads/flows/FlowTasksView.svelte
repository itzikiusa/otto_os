<script lang="ts">
  // Flow Monitor › Tasks: the live task board — semantic status, owned files,
  // who works it, a jump into the worker's thread, skill/eval checks, review notes.
  import type { FlowRunSnapshot, FlowTaskStatus } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { threads } from '../threadsStore.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import { TASK_STATUS, compactNumber, taskMeta } from './flowModel';
  import { harnessLabel, modelLabel } from './flowProviders';
  import { runtimeThreads } from '../runtime/runtimeThreads.svelte';
  import { plural } from '../../../lib/plural';

  let { snap }: { snap: FlowRunSnapshot } = $props();
  let filter = $state<FlowTaskStatus | ''>('');
  const tasks = $derived(filter ? snap.tasks.filter((t) => t.status === filter) : snap.tasks);
  // Per-status counts, so the filter says where the work is before it's opened.
  const byStatus = $derived(snap.tasks.reduce<Record<string, number>>((n, t) => ((n[t.status] = (n[t.status] ?? 0) + 1), n), {}));

  /** A worker thread may not be in the list yet (a flow spawns it): load, then open. */
  async function openWorker(sid: string): Promise<void> {
    await runtimeThreads.loadOne(sid).catch(() => undefined);
    threads.selectThread(sid);
  }
</script>

{#if snap.tasks.length === 0}
  <EmptyState icon="listCheck" title="No tasks yet" body="Tasks appear here as soon as the plan is split into work." />
{:else}
  <label class="ftv-filter">
    <span>Status</span>
    <select class="input" bind:value={filter} data-testid="flow-tasks-filter">
      <option value="">All ({snap.tasks.length})</option>
      {#each Object.entries(TASK_STATUS) as [k, m] (k)}<option value={k}>{m.label}{byStatus[k] ? ` (${byStatus[k]})` : ''}</option>{/each}
    </select>
  </label>
  <ul class="ftv" data-testid="flow-tasks">
    {#each tasks as t (t.id)}
      <li class="ftv-card" data-testid="flow-task-{t.id}" data-status={t.status}>
        <div class="ftv-top">
          <span class="ftv-seq">#{t.seq}</span>
          <strong class="ftv-title">{t.title}</strong>
          <FlowBadge meta={taskMeta(t.status)} testid="flow-task-status-{t.id}" />
        </div>
        {#if t.description}<p class="ftv-desc">{t.description}</p>{/if}
        {#if t.owned_files.length > 0}
          <div class="ftv-files">
            {#each t.owned_files as f (f)}<code class="ftv-file" title={f}>{f.replace(/\/+$/, '').split('/').pop() || f}</code>{/each}
          </div>
        {/if}
        <div class="ftv-meta">
          {#if t.assigned_provider}<span>{harnessLabel(t.assigned_provider)}{t.assigned_model ? ` · ${modelLabel(t.assigned_provider, t.assigned_model)}` : ''}</span>{/if}
          {#if t.fix_attempts > 0}<span>{plural(t.fix_attempts, 'fix attempt')}</span>{/if}
          {#if t.tokens_used}<span>{compactNumber(t.tokens_used)} tokens</span>{/if}
          {#if t.assigned_session_id}
            {@const sid = t.assigned_session_id}
            <button type="button" class="ftv-link" data-testid="flow-task-open-{t.id}" onclick={() => void openWorker(sid)}>
              <Icon name="external" size={12} />Open worker thread
            </button>
          {/if}
        </div>
        {#if t.skill_checks.length > 0 || t.required_skills.length > 0}
          <div class="ftv-checks" aria-label="Skill and eval checks">
            {#each t.skill_checks as c (c.skill + (c.kind ?? ''))}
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
    {:else}
      <li class="ftv-none">No tasks with this status.</li>
    {/each}
  </ul>
{/if}

<style>
  .ftv-filter {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-block-end: 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ftv {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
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
  .ftv-link {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  .ftv-link:hover {
    text-decoration: underline;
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
  .ftv-none {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
