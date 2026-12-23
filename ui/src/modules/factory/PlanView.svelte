<script lang="ts">
  // Plan: the approach, the tasks with what each does, touches and has to
  // pass, the checks of the whole change and the risks the lead named.
  // Read-only; changing the plan goes through "Tell the lead…" (with "Rethink
  // the plan") or the plan's own gate.
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Markdown from '../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import type { FactoryItemDetail, FlowRunSnapshot } from '../../lib/api/types';
  import { expected } from './factoryRun';
  import TaskList from './TaskList.svelte';

  let { item, run = null }: { item: FactoryItemDetail; run?: FlowRunSnapshot | null } = $props();
  const planned = $derived(!!item.plan.approach || item.plan.tasks.length > 0);
  /** A check of one task shows with that task. */
  const whole = $derived(item.checks.filter((c) => c.task_ids.length !== 1 || !item.plan.tasks.some((t) => t.id === c.task_ids[0])));
</script>

<div class="plan" data-testid="view-plan">
  {#if !planned}
    <EmptyState variant="panel" icon="note" title="No plan yet" body="The lead writes the plan once the spec is agreed." headingLevel={2} />
  {:else}
    {#if item.plan.approach}
      <section class="block">
        <h2 class="h">Approach</h2>
        <Markdown md={item.plan.approach} emoji={false} />
      </section>
    {/if}
    {#if item.plan.tasks.length}
      <section class="block">
        <h2 class="h">Tasks</h2>
        <TaskList {item} {run} />
      </section>
    {/if}
    {#if whole.length}
      <section class="block">
        <h2 class="h">{whole.length < item.checks.length ? 'What the whole change has to pass' : 'What has to pass'}</h2>
        <ul class="checks" data-testid="plan-checks">
          {#each whole as c (c.id)}
            {@const what = expected(run, c.id)}
            <li><span dir="auto">{c.title}</span>{#if c.command}<code class="mono" dir="ltr">{c.command}</code>{/if}{#if what}<span class="expect" dir="auto">{what}</span>{/if}</li>
          {/each}
        </ul>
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
  .checks {
    margin: 0;
    padding-inline-start: var(--sp-6);
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    font-size: var(--fs-m);
  }
  .checks :is(code, .expect) {
    display: block;
    font-size: var(--fs-s);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .risks {
    margin: 0;
    padding-inline-start: var(--sp-7);
    font-size: var(--fs-m);
    line-height: 1.5;
  }
</style>
