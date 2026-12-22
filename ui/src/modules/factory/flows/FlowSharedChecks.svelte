<script lang="ts">
  import { untrack } from 'svelte';
  import type { ThreadFlowCheck, ThreadFlowTask } from '../../../lib/api/types';
  import { plural } from '../../../lib/plural';
  import { checkMeta, taskMeta } from './flowModel';

  let { tasks, checks, selected, reveal, expanded }: {
    tasks: ThreadFlowTask[];
    checks: ThreadFlowCheck[];
    selected: string;
    reveal: (task: string, check?: string) => void;
    expanded: boolean;
  } = $props();

  // Follow explicit task links. There is no inferred ordering between
  // branches, and a new failure never replaces the check under inspection.
  const shared = $derived(checks.filter((c) => c.task_ids.length > 1));
  const initial = () => shared.find((c) => c.status === 'failed' || c.status === 'needs_decision') ?? shared[0];
  let id = $state(untrack(() => initial()?.id ?? ''));
  const chosen = $derived(shared.find((c) => c.id === id) ?? initial());
  const linked = $derived(tasks.filter((t) => chosen?.task_ids.includes(t.id)));
  const size = 6;
  let offset = $state(0);
  let open = $state(untrack(() => expanded));
  const start = $derived(offset < linked.length ? offset : 0);
  const visible = $derived(linked.slice(start, start + size));
  const focused = $derived(visible.find((t) => t.id === selected) ?? visible[0]);
  const center = (i: number) => (i + .5) * 100 / visible.length;
  $effect(() => {
    if (chosen && id !== chosen.id) id = chosen.id;
  });
</script>

{#if chosen && focused}
  <details class="shared" bind:open data-testid="factory-shared">
    <summary>{plural(shared.length, 'shared check')} · {plural(linked.length, 'task')} linked to {chosen.title}</summary>
    {#if open}
      <div class="controls">
        {#if shared.length > 1}
          <select class="input" aria-label="Shared check" value={chosen.id} onchange={(e) => { id = e.currentTarget.value; offset = 0; }}>
            {#each shared as c (c.id)}<option value={c.id}>{c.title} · {checkMeta(c.status).label}</option>{/each}
          </select>
        {/if}
        {#if linked.length > size}
          <button type="button" class="btn small" disabled={!start} onclick={() => offset = start - size}>Previous</button>
          <span>{start + 1}–{start + visible.length} of {linked.length}</span>
          <button type="button" class="btn small" disabled={start + size >= linked.length} onclick={() => offset = start + size}>Next</button>
        {/if}
      </div>
      <div class="fan" role="group" aria-label="Tasks sharing {chosen.title}">
        <div class="source">{plural(linked.length, 'task')}</div>
        {#snippet lines(reverse: boolean)}
          <svg class:reverse viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
            {#each visible as t, i (t.id)}
              <path d="M0 50 C 44 50, 56 {center(i)}, 100 {center(i)}" vector-effect="non-scaling-stroke" class:current={t.id === selected} />
            {/each}
          </svg>
        {/snippet}
        {@render lines(false)}
        <div class="jobs">
          {#each visible as task (task.id)}
            <button type="button" data-testid="factory-branch-{task.id}" class:selected={task.id === selected} aria-pressed={task.id === selected} title="{task.title} · {taskMeta(task.status).label}" onclick={() => reveal(task.id)}>
              <span class="ellipsis" dir="auto">{task.title}</span>
              <small class="ellipsis">{taskMeta(task.status).label}</small>
            </button>
          {/each}
        </div>
        {@render lines(true)}
        <button class="destination" type="button" data-testid="factory-gate" title={chosen.title} onclick={() => reveal(focused.id, chosen.id)}>
          <strong dir="auto">{chosen.title}</strong>
          <small class:warn={chosen.status === 'failed' || chosen.status === 'needs_decision'}>{checkMeta(chosen.status).label}</small>
          <span>View check</span>
        </button>
      </div>
    {/if}
  </details>
{/if}

<style>
  .shared { border-block: 1px solid var(--separator); margin-block: 6px 12px; }
  summary { padding-block: 10px; cursor: pointer; font-weight: 500; }
  .controls { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  select { min-inline-size: 0; max-inline-size: 100%; }
  .fan { display: grid; grid-template-columns: minmax(0, 1fr) 11% minmax(0, 2.4fr) 11% minmax(0, 1.65fr); align-items: center; padding-block: 8px 12px; }
  .source, .fan button { text-align: center; border: 1px solid var(--border); border-radius: var(--radius-m); color: var(--text); font: inherit; padding: 8px; background: var(--surface); }
  .source { color: var(--text-dim); }
  .fan button { cursor: pointer; display: grid; grid-template-columns: minmax(0, 1fr); gap: 2px; }
  .fan button:hover { background: var(--hover); }
  .fan .selected { background: var(--accent-soft); border-color: var(--accent-solid); }
  .jobs { display: grid; grid-auto-rows: 1fr; padding-block: 4px; gap: 8px; }
  small { color: var(--text-dim); font-size: var(--fs-xs); }
  .warn { color: var(--warning); }
  .destination span { color: var(--accent-text); margin-block-start: 4px; }
  .destination strong { overflow-wrap: anywhere; display: -webkit-box; -webkit-line-clamp: 3; line-clamp: 3; -webkit-box-orient: vertical; overflow: hidden; }
  svg { display: block; align-self: stretch; inline-size: 100%; block-size: 100%; min-inline-size: 0; min-block-size: 0; overflow: visible; }
  svg.reverse, svg:dir(rtl) { transform: scaleX(-1); }
  svg.reverse:dir(rtl) { transform: none; }
  path { fill: none; stroke: var(--text-dim); stroke-opacity: .5; stroke-width: 1.5; }
  path.current { stroke: var(--accent-solid); stroke-opacity: 1; stroke-width: 2; }
  @container factory (max-width: 550px) {
    .fan { grid-template-columns: minmax(0, 1.4fr) 12% minmax(0, 1fr); }
    .source, svg:not(.reverse) { display: none; }
    .fan button { padding: 8px 4px; }
  }
</style>
