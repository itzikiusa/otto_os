<script lang="ts">
  // A run's jobs graph (DESIGN §3 for GitHub Actions): the DAG from the
  // workflow file's `needs` — one column per level, a matrix's instances one
  // node with their count — and each node opens to its jobs and their steps
  // (status and duration, live while the run goes). Picking a job shows its
  // log; picking a step shows the job's log at that step. On a phone the
  // columns stack into one vertical list. Status is an icon and a word in the
  // accessible name, never colour alone.
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  import { now } from '../../../lib/stores/now.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import type { GhaGraph, GhaJob, GhaStep } from '../../../lib/api/types';
  import { durationText } from '../jenkins/jenkinsModel';
  import { ghaStatus, graphColumns, partMs } from './ghaModel';

  interface Props {
    graph: GhaGraph;
    jobs: GhaJob[];
    /** The job whose log is shown. */
    job: number | null;
    /** Nodes opened to their jobs / steps. */
    open: ReadonlySet<string>;
    ontoggle: (key: string) => void;
    onjob: (j: GhaJob) => void;
    onstep: (j: GhaJob, s: GhaStep) => void;
  }
  let { graph, jobs, job, open, ontoggle, onjob, onstep }: Props = $props();

  const byId = $derived(new Map(jobs.map((j) => [j.id, j])));
  const cols = $derived(graphColumns(graph.nodes));
  const ICON: Record<string, IconName> = { succeeded: 'check', failed: 'x', waiting: 'hand', cancelled: 'stop', queued: 'clock', skipped: 'minus' };
  const took = (p: { duration_ms?: number; started_at?: string; status: string }) => {
    const ms = partMs(p, now());
    // GitHub times steps in whole seconds: one that began and ended in the same second took "<1 s".
    return ms === null ? '' : ms < 1000 ? '<1 s' : durationText(ms);
  };
</script>

{#snippet glyph(s: { status: string; conclusion?: GhaJob['conclusion'] })}
  {@const st = ghaStatus(s)}
  {#if st.live}<span class="spinner" style:--spinner-size="12px" aria-hidden="true"></span>{:else}<span class="ic tone-{st.tone}"><Icon name={ICON[st.key] ?? 'dot'} size={12} /></span>{/if}
{/snippet}

{#snippet steps(j: GhaJob)}
  <ol class="steps" aria-label="Steps of {j.name}">
    {#each j.steps as s (s.number)}
      {@const st = ghaStatus(s)}
      <li>
        <button type="button" class="step" aria-label="{s.name}: {st.label}{took(s) ? `, ${took(s)}` : ''}" title="{s.name} · {st.label}" onclick={() => onstep(j, s)} data-testid="gha-step">
          {@render glyph(s)}<span class="nm" dir="auto">{s.name}</span><span class="dur">{took(s)}</span>
        </button>
      </li>
    {/each}
  </ol>
{/snippet}

<div class="graph" class:phone={viewport.isPhone} role="group" aria-label="Jobs" data-testid="gha-graph">
  {#each cols as col, i (i)}
    {#if i > 0}<span class="link" aria-hidden="true"></span>{/if}
    <div class="col">
      {#each col as n (n.key)}
        {@const st = ghaStatus(n)}
        {@const mine = n.jobs.map((id) => byId.get(id)).filter((j): j is GhaJob => !!j)}
        {@const isOpen = open.has(n.key)}
        {@const shown = mine.some((j) => j.id === job)}
        <div class="node tone-{st.tone}" class:sel={shown} data-testid="gha-node" data-node={n.key} data-status={st.key}>
          <button
            type="button"
            class="head"
            aria-expanded={isOpen}
            aria-label="{n.name}: {st.label}{n.matrix ? `, ${mine.length} jobs` : ''}"
            title="{n.name} · {st.label}{n.uses ? ` · uses ${n.uses}` : ''}"
            onclick={() => {
              ontoggle(n.key);
              if (!n.matrix && mine[0]) onjob(mine[0]);
            }}
          >
            {@render glyph(n)}
            <span class="nm" dir="auto">{n.name}</span>
            {#if n.matrix}<span class="count">{mine.length}</span>{/if}
            {#if !n.matrix && mine[0]}<span class="dur">{took(mine[0])}</span>{/if}
            <Icon name={isOpen ? 'chevronUp' : 'chevronDown'} size={12} />
          </button>
          {#if isOpen}
            {#if n.matrix}
              <ul class="jobs">
                {#each mine as j (j.id)}
                  {@const js = ghaStatus(j)}
                  <li>
                    <button type="button" class="job" class:sel={j.id === job} aria-pressed={j.id === job} aria-label="{j.name}: {js.label}" onclick={() => onjob(j)} data-testid="gha-job">
                      {@render glyph(j)}<span class="nm" dir="auto">{j.name}</span><span class="dur">{took(j)}</span>
                    </button>
                    {#if j.id === job}{@render steps(j)}{/if}
                  </li>
                {/each}
              </ul>
            {:else if mine[0]}
              {@render steps(mine[0])}
            {/if}
          {/if}
        </div>
      {/each}
    </div>
  {/each}
</div>
{#if graph.error}<p class="note">Jobs shown without their order: {graph.error}</p>{/if}

<style>
  .graph {
    display: flex;
    align-items: flex-start;
    overflow-x: auto;
    padding: 8px 16px 10px;
    scrollbar-width: thin;
    max-block-size: 45vh;
    overflow-y: auto;
  }
  .graph.phone {
    flex-direction: column;
    align-items: stretch;
    gap: 6px;
  }
  .col {
    display: flex;
    flex-direction: column;
    gap: 6px;
    flex: none;
    inline-size: 220px;
  }
  .phone .col {
    inline-size: auto;
  }
  .link {
    flex: none;
    inline-size: 16px;
    block-size: 1px;
    margin-block-start: 16px;
    background: var(--border);
  }
  .phone .link {
    display: none;
  }
  .node {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    min-inline-size: 0;
  }
  .node.sel {
    border-color: var(--accent-line);
    box-shadow: 0 0 0 1px var(--accent-line);
  }
  .node.tone-danger {
    border-inline-start: 3px solid var(--danger);
  }
  .node.tone-warning {
    border-inline-start: 3px solid var(--warning);
  }
  .head,
  .job,
  .step {
    display: flex;
    align-items: center;
    gap: 6px;
    inline-size: 100%;
    min-block-size: 30px;
    padding: 0 8px;
    border: 0;
    background: none;
    color: var(--text);
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
    border-radius: var(--radius-s);
  }
  .phone .head,
  .phone .job,
  .phone .step {
    min-block-size: 44px;
  }
  .head:hover,
  .job:hover,
  .step:hover {
    background: var(--hover);
  }
  .job.sel {
    background: var(--accent-soft);
  }
  .nm {
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .head .nm {
    font-weight: 500;
  }
  .dur,
  .count {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .count {
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: 999px;
  }
  .jobs,
  .steps {
    list-style: none;
    margin: 0;
    padding: 0 0 4px;
  }
  .steps {
    padding-inline-start: 12px;
  }
  .step {
    font-size: var(--fs-xs);
    min-block-size: 24px;
  }
  .ic {
    display: inline-flex;
    color: var(--text-dim);
  }
  .ic.tone-success {
    color: var(--success);
  }
  .ic.tone-danger {
    color: var(--danger);
  }
  .ic.tone-warning {
    color: var(--warning);
  }
  .note {
    margin: 0;
    padding: 0 16px 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
