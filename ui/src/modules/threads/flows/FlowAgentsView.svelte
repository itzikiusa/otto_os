<script lang="ts">
  // Flow Monitor › Agents: the phases and how each went, then EVERY agent the
  // flow started — conductor, planner, scanner, implementers, reviewers,
  // skeptic, fixer, summarizer — live ones first, each with a jump into its thread.
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import FlowAgentCard from './FlowAgentCard.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import { durationLabel, stepMeta } from './flowModel';

  let { snap }: { snap: FlowRunSnapshot } = $props();
  const LIVE = new Set(['running', 'waiting_lock', 'waiting_input', 'stalled', 'queued']);
  const agents = $derived(
    [...snap.agents].sort((a, b) => Number(LIVE.has(b.status)) - Number(LIVE.has(a.status)) || a.started_at.localeCompare(b.started_at)),
  );
</script>

{#if snap.steps.length > 0}
  <h4 class="fav-h">Steps</h4>
  <ol class="fav-steps" data-testid="flow-steps">
    {#each snap.steps as s (s.id)}
      <li class="fav-step" class:now={s.id === snap.run.current_step_id}>
        <span class="fav-step-title ellipsis" title={s.title}>{s.title}</span>
        {#if s.active_secs > 0}<span class="fav-dim">{durationLabel(s.active_secs)}</span>{/if}
        <FlowBadge meta={stepMeta(s.status)} testid="flow-step-status-{s.step_key}" />
        {#if s.output_summary}
          <!-- A plan's summary can run to KBs: 3 lines, its own line breaks, the rest on a click. -->
          <details class="fav-sum">
            <summary title="Show the whole summary"><span class="fav-sum-text" dir="auto">{s.output_summary}</span></summary>
          </details>
        {/if}
      </li>
    {/each}
  </ol>
{/if}

<h4 class="fav-h">Agents</h4>
{#if agents.length === 0}
  <EmptyState icon="split" title="No agents yet" body="Agents show here as each step starts them." />
{:else}
  <ul class="fav-agents" aria-label="Flow agents" data-testid="flow-agents">
    {#each agents as a (a.id)}<FlowAgentCard {a} />{/each}
  </ul>
{/if}

<style>
  .fav-h {
    margin: 0 0 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .fav-steps {
    list-style: none;
    margin: 0 0 12px;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .fav-step {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 2px 8px;
    padding: 4px 6px;
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
  }
  .fav-step.now {
    background: var(--sel-fill);
  }
  .fav-step-title {
    flex: 1 1 0;
    min-inline-size: 0;
  }
  .fav-dim {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .fav-sum {
    flex-basis: 100%;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fav-sum summary {
    list-style: none;
    cursor: pointer;
  }
  .fav-sum summary::-webkit-details-marker {
    display: none;
  }
  .fav-sum-text {
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .fav-sum[open] .fav-sum-text {
    display: block;
    max-block-size: 240px;
    overflow-y: auto;
    color: var(--text);
  }
  .fav-agents {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
    gap: 6px;
  }
</style>
