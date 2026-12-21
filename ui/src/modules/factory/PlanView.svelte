<script lang="ts">
  // Plan: the approach, the tasks (title, files, owner, status) and the risks
  // the lead named. Read-only; changing the plan goes through "Tell the lead…"
  // (with "Rethink the plan") or the plan's own gate.
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import type { FactoryItemDetail, FactoryTask } from '../../lib/api/types';

  let { item }: { item: FactoryItemDetail } = $props();
  const TASK: Record<FactoryTask['status'], { word: string; glyph: 'success' | 'failed' | 'running' | 'queued' | 'needs' | 'idle'; tone: string }> = {
    pending: { word: 'Not started', glyph: 'queued', tone: '' },
    running: { word: 'Working', glyph: 'running', tone: '' },
    done: { word: 'Done', glyph: 'success', tone: 'success' },
    failed: { word: 'Failed', glyph: 'failed', tone: 'danger' },
    blocked: { word: 'Blocked', glyph: 'needs', tone: 'warning' },
    skipped: { word: 'Skipped', glyph: 'idle', tone: '' },
  };
  const planned = $derived(!!item.plan.approach || item.plan.tasks.length > 0);
</script>

<div class="plan" data-testid="view-plan">
  {#if !planned}
    <EmptyState variant="panel" icon="note" title="No plan yet" body="The lead writes the plan once the spec is agreed." headingLevel={2} />
  {:else}
    {#if item.plan.approach}
      <section class="block">
        <h2 class="h">Approach</h2>
        <p class="approach" dir="auto">{item.plan.approach}</p>
      </section>
    {/if}
    {#if item.plan.tasks.length}
      <section class="block">
        <h2 class="h">Tasks</h2>
        <ol class="tasks">
          {#each item.plan.tasks as t (t.id)}
            {@const w = TASK[t.status]}
            <li class="task" data-testid="task-{t.id}">
              <div class="t-head">
                <span class="t-title" dir="auto">{t.title}</span>
                <span class="t-state {w.tone}"><StatusGlyph status={w.glyph} size={14} />{w.word}</span>
              </div>
              <div class="t-meta">{t.owner}{t.provider ? ` · ${t.provider}` : ''}</div>
              {#if t.files.length}
                <ul class="t-files">{#each t.files as f (f)}<li class="mono" dir="ltr">{f}</li>{/each}</ul>
              {/if}
            </li>
          {/each}
        </ol>
      </section>
    {/if}
    {#if item.plan.risks.length}
      <section class="block">
        <h2 class="h">Risks</h2>
        <ul class="risks">{#each item.plan.risks as r, i (i)}<li dir="auto">{r}</li>{/each}</ul>
      </section>
    {/if}
  {/if}
</div>

<style>
  .plan {
    display: flex;
    flex-direction: column;
    gap: var(--sp-7);
    max-inline-size: var(--read-col);
  }
  .block {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .h {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .approach {
    margin: 0;
    font-size: var(--fs-l);
    line-height: 1.6;
    white-space: pre-wrap;
  }
  .tasks {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .task {
    padding: var(--sp-4) var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .t-head {
    display: flex;
    justify-content: space-between;
    gap: var(--sp-4);
    align-items: baseline;
  }
  .t-title {
    font-weight: 500;
    font-size: var(--fs-m);
  }
  .t-state {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .t-state.success {
    color: var(--success);
  }
  .t-state.danger {
    color: var(--danger);
  }
  .t-state.warning {
    color: var(--warning);
  }
  .t-meta {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .t-files {
    list-style: none;
    margin: 0;
    padding: 0;
    font-size: var(--fs-s);
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    overflow-wrap: anywhere;
  }
  .risks {
    margin: 0;
    padding-inline-start: var(--sp-7);
    font-size: var(--fs-m);
    line-height: 1.5;
  }
</style>
