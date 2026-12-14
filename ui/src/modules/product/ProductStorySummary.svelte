<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { storyStage } from '../../lib/status';
  import { computeRecentStories, computeStageCounts, sourceIcon } from './productPageHelpers';
  import type { ProductStory } from './types';

  let { stories, selectStory }: {
    stories: ProductStory[];
    selectStory: (story: ProductStory) => Promise<void>;
  } = $props();
  const stageCounts = $derived(computeStageCounts(stories));
  const recentStories = $derived(computeRecentStories(stories));
</script>

<section class="pp-summary" aria-label="Stories summary">
  <h2 class="pp-summary-title">
    {stories.length} {stories.length === 1 ? 'story' : 'stories'}
  </h2>
  {#if stageCounts.length}
    <div class="pp-summary-stages">
      {#each stageCounts as [st, n] (st)}
        <StatusBadge status={storyStage(st)} label="{n} {storyStage(st).label.toLowerCase()}" />
      {/each}
    </div>
  {/if}
  <div class="section-title">Recently updated</div>
  <ul class="pp-recent">
    {#each recentStories as r (r.id)}
      <li>
        <button class="pp-recent-row" onclick={() => selectStory(r)}>
          <Icon name={r.tree_kind === 'doc' ? 'note' : r.tree_kind === 'epic' ? 'folder' : sourceIcon(r.source_kind)} size={13} />
          <span class="pp-recent-title">{r.title}</span>
          <StatusBadge status={storyStage(r.stage)} variant="text" />
          <RelTime iso={r.updated_at} class="pp-recent-time" />
        </button>
      </li>
    {/each}
  </ul>
</section>

<style>
  /* ── Collection summary (no story open) ──────────────────────────── */
  .pp-summary {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-width: 720px;
    width: 100%;
  }
  .pp-summary-title {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .pp-summary-stages {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .pp-recent {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .pp-recent li + li {
    border-top: 1px solid var(--border);
  }
  .pp-recent-row {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: 32px;
    padding: 4px 10px;
    border: none;
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .pp-recent-row:hover {
    background: var(--hover);
  }
  .pp-recent-title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pp-recent-row :global(.pp-recent-time) {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
  }
</style>
