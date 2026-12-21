<script lang="ts">
  import { plural } from '../../lib/plural';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import type { Task, Status } from './plan_parse';
  import {
    partitionDesignImpacts,
    partitionTaskImpacts,
    partitionTestImpacts,
    reviewStatusLabel,
    type PlanImpactReport,
    type TaskImpact,
  } from './planImpact';
  import { splitProvenanceItems, type ProvenanceReport } from './provenance';

  let {
    planImpact,
    provenance,
    provenanceLoading,
    impactExpanded = $bindable(),
    provenanceExpanded = $bindable(),
    assumptionNotes = $bindable(),
    confirmingId,
    decideAssumption,
    tasks,
    saving,
    cycleItem,
    nextStatus,
  }: {
    planImpact: PlanImpactReport | null;
    provenance: ProvenanceReport | null;
    provenanceLoading: boolean;
    impactExpanded: boolean;
    provenanceExpanded: boolean;
    assumptionNotes: Record<string, string>;
    confirmingId: string | null;
    decideAssumption: (id: string, text: string, confirmed: boolean) => Promise<void>;
    tasks: Task[];
    saving: boolean;
    cycleItem: (line: number, status: Status) => Promise<void>;
    nextStatus: Record<Status, Status>;
  } = $props();

  const impactPartition = $derived(
    planImpact ? partitionTaskImpacts(planImpact) : { affected: [], preserved: [] },
  );
  const testImpactPartition = $derived(
    planImpact ? partitionTestImpacts(planImpact) : { affected: [], preserved: [] },
  );
  const designImpactPartition = $derived(
    planImpact ? partitionDesignImpacts(planImpact) : { affected: [], preserved: [] },
  );
  const impactByLine = $derived.by(() => {
    const map = new Map<number, TaskImpact>();
    if (!planImpact) return map;
    for (const t of planImpact.tasks) map.set(t.line_index, t);
    return map;
  });
  const provenanceSplit = $derived(
    provenance
      ? splitProvenanceItems(provenance)
      : { supported: [], assumptions: [], blocking: [] },
  );

  function statusLabel(s: Status): string {
    if (s === 'done') return 'done';
    if (s === 'in_progress') return 'in progress';
    return 'todo';
  }

  function taskCount(t: Task): string {
    const done = t.items.filter((i) => i.status === 'done').length;
    return `${done}/${t.items.length}`;
  }
</script>

{#if planImpact && planImpact.has_changes}
  <section class="pl-card guard-card" aria-label="Requirement impact review">
    <button
      type="button"
      class="guard-toggle"
      aria-expanded={impactExpanded}
      onclick={() => (impactExpanded = !impactExpanded)}
    >
      <span class="guard-row">
        <Icon name={impactExpanded ? 'chevronDown' : 'chevronRight'} size={14} />
        <span class="guard-title">Requirement revision impact</span>
      </span>
      <span class="guard-row">
        {#if planImpact.summary.needs_replan_tasks > 0}
          <Badge tone="bad" label={`${planImpact.summary.needs_replan_tasks} needs replan`} />
        {/if}
        {#if planImpact.summary.impacted_tasks > 0}
          <Badge tone="warn" label={`${planImpact.summary.impacted_tasks} impacted`} />
        {/if}
        <Badge tone="ok" variant="outline" label={`${impactPartition.preserved.length} preserved`} />
        {#if planImpact.summary.affected_tests > 0}
          <Badge tone="warn" variant="outline" label={`${planImpact.summary.affected_tests} test(s) affected`} />
        {/if}
        {#if planImpact.summary.affected_designs > 0}
          <Badge tone="warn" variant="outline" label={`${planImpact.summary.affected_designs} design(s) affected`} />
        {/if}
      </span>
    </button>
    {#if impactExpanded}
      <div class="guard-body">
        {#each planImpact.changes as ch (ch.id)}
          <div class="guard-item">
            <div class="guard-meta">{ch.id} · {ch.kind} · {ch.section}</div>
            {#if ch.before}<p class="guard-copy">Before: {ch.before}</p>{/if}
            {#if ch.after}<p class="guard-copy">After: {ch.after}</p>{/if}
          </div>
        {/each}
        {#if planImpact.unmapped_added_requirements.length > 0}
          <p class="guard-warn">
            New requirements not yet mapped to any task: {planImpact.unmapped_added_requirements.join(', ')}
          </p>
        {/if}
        {#if testImpactPartition.affected.length > 0}
          <div class="guard-meta">Affected tests ({testImpactPartition.affected.length})</div>
          {#each testImpactPartition.affected as t (t.id)}
            <div class="guard-item" data-testid="impacted-test-item">
              <div class="guard-row">
                <span class="guard-copy">{t.title}</span>
                <Badge
                  tone={t.review_status === 'needs_replan' ? 'bad' : 'warn'}
                  variant="outline"
                  label={reviewStatusLabel(t.review_status)}
                />
              </div>
              <div class="guard-meta">
                {t.category}{t.matched_change_ids.length > 0 ? ` · ${t.matched_change_ids.join(', ')}` : ''}
              </div>
            </div>
          {/each}
        {/if}
        {#if designImpactPartition.affected.length > 0}
          <div class="guard-meta">Affected designs ({designImpactPartition.affected.length})</div>
          {#each designImpactPartition.affected as d (d.id)}
            <div class="guard-item" data-testid="impacted-design-item">
              <div class="guard-row">
                <span class="guard-copy">{d.name}</span>
                <Badge
                  tone={d.review_status === 'needs_replan' ? 'bad' : 'warn'}
                  variant="outline"
                  label={reviewStatusLabel(d.review_status)}
                />
              </div>
              <div class="guard-meta">
                {d.kind}{d.matched_change_ids.length > 0 ? ` · ${d.matched_change_ids.join(', ')}` : ''}
              </div>
            </div>
          {/each}
        {/if}
      </div>
    {/if}
  </section>
{/if}

{#if provenance && provenance.items.length > 0}
  <section class="pl-card guard-card" aria-label="Provenance and readiness gate">
    <button
      type="button"
      class="guard-toggle"
      aria-expanded={provenanceExpanded}
      onclick={() => (provenanceExpanded = !provenanceExpanded)}
    >
      <span class="guard-row">
        <Icon name={provenanceExpanded ? 'chevronDown' : 'chevronRight'} size={14} />
        <span class="guard-title">Provenance &amp; readiness gate</span>
      </span>
      <span class="guard-row">
        {#if provenance.ready_to_start}
          <Badge tone="ok" label="Ready to start" />
        {:else}
          <Badge tone="bad" label={`Blocked · ${plural(provenanceSplit.blocking.length, 'unconfirmed assumption')}`} />
        {/if}
        <Badge tone="neutral" variant="outline" label={`${provenanceSplit.supported.length} supported`} />
        <Badge tone="info" variant="outline" label={`${provenanceSplit.assumptions.length} assumptions`} />
      </span>
    </button>
    {#if provenanceExpanded}
      <div class="guard-body">
        {#if provenanceSplit.assumptions.length > 0}
          <div class="guard-meta">Agent assumptions</div>
          {#each provenanceSplit.assumptions as item (item.id)}
            <div class="guard-item" class:guard-blocking={item.confirmation === 'pending_confirmation'}>
              <div class="guard-row">
                <span class="guard-meta">{item.id} · {item.confirmation}</span>
              </div>
              <p class="guard-copy">{item.text}</p>
              {#if item.rationale}<p class="guard-meta">{item.rationale}</p>{/if}
              {#if item.confirmation === 'pending_confirmation' || item.confirmation === 'rejected'}
                <div class="guard-actions">
                  <input
                    type="text"
                    class="input guard-note-input"
                    dir="auto"
                    aria-label={`Owner decision note for ${item.id}`}
                    placeholder="Owner decision note…"
                    value={assumptionNotes[item.id] ?? ''}
                    oninput={(e) => {
                      assumptionNotes = { ...assumptionNotes, [item.id]: (e.currentTarget as HTMLInputElement).value };
                    }}
                  />
                  <button
                    type="button"
                    class="btn small primary"
                    disabled={confirmingId === item.id || provenanceLoading}
                    onclick={() => void decideAssumption(item.id, item.text, true)}
                  >
                    Confirm
                  </button>
                  <button
                    type="button"
                    class="btn small"
                    disabled={confirmingId === item.id || provenanceLoading}
                    onclick={() => void decideAssumption(item.id, item.text, false)}
                  >
                    Reject
                  </button>
                </div>
              {/if}
            </div>
          {/each}
        {/if}
        {#if provenanceSplit.supported.length > 0}
          <div class="guard-meta">Supported requirements ({provenanceSplit.supported.length})</div>
          {#each provenanceSplit.supported as item (item.id)}
            <div class="guard-item">
              <div class="guard-meta">
                {item.id} · {item.source_refs.map((r) => r.label).join(', ')}
              </div>
              <p class="guard-copy">{item.text}</p>
            </div>
          {/each}
        {/if}
      </div>
    {/if}
  </section>
{/if}

{#if tasks.length === 0}
  <div class="muted">The plan has no recognizable tasks. View the raw markdown to inspect it.</div>
{/if}

<div class="tasks">
  {#each tasks as task (task.lineIndex)}
    {@const taskImpact = impactByLine.get(task.lineIndex) ?? null}
    <section class="pl-card task" class:done={task.status === 'done'}>
      <header class="task-head">
        <span class="task-status status-{task.status}">{statusLabel(task.status)}</span>
        <h3 class="task-title">{task.title}</h3>
        {#if taskImpact && planImpact?.has_changes}
          <Badge
            tone={taskImpact.review_status === 'needs_replan' ? 'bad' : taskImpact.review_status === 'impacted' ? 'warn' : 'ok'}
            variant="outline"
            label={reviewStatusLabel(taskImpact.review_status)}
          />
        {/if}
        <span class="task-count">{taskCount(task)}</span>
      </header>
      <ul class="items">
        {#each task.items as item (item.lineIndex)}
          <li class="item status-{item.status}">
            <button
              class="checkbox status-{item.status}"
              title="Mark {statusLabel(nextStatus[item.status])}"
              aria-label="Toggle: currently {statusLabel(item.status)}"
              onclick={() => cycleItem(item.lineIndex, item.status)}
              disabled={saving}
            >{#if item.status === 'done'}<Icon name="check" size={12} />{:else if item.status === 'in_progress'}<Icon name="dot" size={12} />{/if}</button>
            <span class="item-text">{item.text}</span>
          </li>
        {/each}
      </ul>
    </section>
  {/each}
</div>

<style>
  .muted {
    padding: 24px 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-style: italic;
  }
  .pl-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 12px 14px;
    background: var(--surface);
  }

  /* Tasks */
  .tasks { display: flex; flex-direction: column; gap: 10px; }
  .task { padding: 10px 14px; }
  .task.done { opacity: 0.75; }
  .task-head {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 8px;
  }
  .task-title {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    margin: 0;
    flex: 1;
  }
  .task-count { font-size: var(--fs-s); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .task-status {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 2px 8px;
    border-radius: 999px;
    white-space: nowrap;
  }
  .status-todo { background: var(--surface-2); color: var(--text-dim); }
  .status-in_progress { background: var(--warning-soft); color: var(--warning); }
  .status-done { background: var(--success-soft); color: var(--success); }

  .items { list-style: none; padding: 0; margin: 0; display: flex; flex-direction: column; gap: 4px; }
  .item { display: flex; align-items: flex-start; gap: 8px; font-size: var(--fs-m); line-height: 1.5; }
  .item.status-done .item-text { text-decoration: line-through; color: var(--text-dim); }
  .item-text { color: var(--text); padding-top: 1px; }
  .checkbox {
    flex-shrink: 0;
    width: 18px;
    height: 18px;
    border-radius: var(--radius-s);
    border: 1.5px solid var(--border);
    background: var(--surface);
    color: var(--surface);
    font-size: var(--fs-s);
    line-height: 1;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    padding: 0;
    transition: background var(--dur-fast), border-color var(--dur-fast);
  }
  .checkbox:disabled { cursor: not-allowed; opacity: var(--disabled-opacity); }
  .checkbox.status-done { background: var(--success); border-color: var(--success); }
  .checkbox.status-in_progress { background: var(--warning); border-color: var(--warning); font-weight: 600; }
  .checkbox.status-todo:hover:not(:disabled) { border-color: var(--accent); }

  /* Impact review & provenance gate cards */
  .guard-card { padding: 0; overflow: hidden; }
  .guard-toggle {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-4);
    background: transparent;
    border: 0;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    font-size: var(--fs-s);
  }
  .guard-toggle:hover { background: var(--hover); }
  .guard-row { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; }
  .guard-title { font-weight: 600; font-size: var(--fs-s); }
  .guard-body {
    border-top: 1px solid var(--border);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-4);
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .guard-item {
    padding-inline-start: var(--sp-3);
    border-inline-start: 2px solid var(--border-strong);
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  .guard-blocking { border-inline-start-color: var(--danger); }
  .guard-meta { font-size: var(--fs-xs); color: var(--text-dim); }
  .guard-copy { margin: 0; font-size: var(--fs-s); color: var(--text); }
  .guard-warn { margin: 0; font-size: var(--fs-xs); color: var(--warning); }
  .guard-actions { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; margin-block-start: var(--sp-1); }
  .guard-note-input { flex: 1; min-inline-size: 160px; font-size: var(--fs-s); }
</style>
