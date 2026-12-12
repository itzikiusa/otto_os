<script lang="ts">
  import type { GoalLoop } from '../../lib/api/types';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { loopStatusOf } from './loopStatus';
  import RelTime from '../../lib/components/RelTime.svelte';

  let { list, open }: { list: GoalLoop[]; open: (id: string) => void } = $props();
</script>

<ul class="cards">
  {#each list as l (l.id)}
    {@const st = loopStatusOf(l)}
    <li>
      <button type="button" class="loop-card" aria-label={l.name} aria-describedby="{l.id}-st {l.id}-meta" onclick={() => open(l.id)}>
        <span class="card-top">
          <span class="name" title={l.name}>{l.name}</span>
          <span id="{l.id}-st"><StatusBadge status={st} /></span>
        </span>
        {#if l.definition?.summary}<span class="goal" title={l.definition.summary}>{l.definition.summary}</span>{/if}
        <span class="bar" aria-hidden="true"><span class="bar-fill tone-{st.tone}" style:width={`${l.progress_pct}%`}></span></span>
        <span class="card-meta" id="{l.id}-meta">
          <span>{l.config.graph ? 'Engineering graph' : 'Goal loop'}</span>
          <span>Iteration {l.current_iteration} of {l.limits.max_iterations}</span>
          <span>{l.progress_pct}% complete</span>
          {#if l.updated_at}<span class="when">Updated <RelTime iso={l.updated_at} /></span>{/if}
        </span>
      </button>
    </li>
  {/each}
</ul>

<style>
  .cards {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 260px), 1fr));
    gap: 12px;
  }
  .loop-card {
    width: 100%;
    text-align: start;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 12px 14px;
    cursor: pointer;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .loop-card:hover {
    border-color: var(--border-strong);
    background: var(--hover);
  }
  .loop-card:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  .card-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .name {
    font-weight: 600;
    font-size: var(--fs-m);
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .card-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .when {
    margin-inline-start: auto;
  }
  .goal {
    font-size: var(--fs-s);
    color: var(--text-dim);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .bar {
    display: block;
    height: 5px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    overflow: hidden;
  }
  .bar-fill {
    display: block;
    height: 100%;
    background: var(--text-dim);
  }
  .bar-fill.tone-info {
    background: var(--info);
  }
  .bar-fill.tone-warning {
    background: var(--warning);
  }
  .bar-fill.tone-danger {
    background: var(--danger);
  }
  .bar-fill.tone-success {
    background: var(--success);
  }
</style>
