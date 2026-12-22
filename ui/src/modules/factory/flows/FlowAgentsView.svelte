<script lang="ts">
  // Flow Monitor › Steps: the phases and how each went. Every agent and its
  // thread is in the flow's story, the root thread's body (FlowStory).
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import FlowBadge from './FlowBadge.svelte';
  import { flowRunState } from './flowRunState.svelte';
  import FlowThreadLink from './FlowThreadLink.svelte';
  import { flowActivity, taskProgress } from './flowCapacity';
  import { durationLabel, isTaskStep, stagesShown, stepMeta } from './flowModel';

  let { snap }: { snap: FlowRunSnapshot } = $props();
  const stages = $derived(stagesShown(snap.steps));
  const activity = $derived(flowActivity(snap));
  const progress = $derived(taskProgress(snap));
</script>

<p class="fav-story"><span>{activity || 'Every agent’s thread is in the flow’s history.'}</span><FlowThreadLink sessionId={snap.run.root_session_id} label="Open history" testid="flow-open-story" beforeopen={() => flowRunState.show(snap.run.id, 'history')} /></p>

{#if stages.shown.length > 0}
  <h4 class="fav-h">Steps</h4>
  <ol class="fav-steps" data-testid="flow-steps">
    {#each stages.shown as s (s.id)}
      <li class="fav-step" class:now={s.id === snap.run.current_step_id}>
        <span class="fav-step-title ellipsis" title={s.title}>{s.title}{s.iteration > 0 ? ` · round ${s.iteration}` : ''}</span>
        {#if s.active_secs > 0}<span class="fav-dim">{durationLabel(s.active_secs)}</span>{/if}
        {#if progress && s.id === snap.run.current_step_id && isTaskStep(snap.run, s.step_key)}<span class="fav-dim" data-testid="flow-step-progress">{progress.step}</span>{/if}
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
{#if stages.dropped.length > 0}
  <details class="fav-dropped" data-testid="flow-steps-dropped">
    <summary>{stages.dropped.length} not needed</summary>
    <ul>
      {#each stages.dropped as s (s.id)}<li dir="auto"><strong>{s.title}</strong>{s.output_summary ? ` — ${s.output_summary}` : ''}</li>{/each}
    </ul>
  </details>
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
  .fav-dropped {
    margin: -6px 0 12px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fav-dropped summary {
    cursor: pointer;
    padding: 2px 6px;
  }
  .fav-dropped ul {
    margin: 2px 0 0;
    padding-inline-start: 24px;
    overflow-wrap: anywhere;
  }
  .fav-story {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    margin: 0 0 10px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
