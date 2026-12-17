<script lang="ts">
  // The Vault's Tags view — a ListPane (design.md §3): every tag with its
  // count; a row runs a tag search (the Search view opens with it).
  import type { Snippet } from 'svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import type { IconName } from '../../lib/components/Icon.svelte';
  import { vault } from './vault.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { VAULT_COLLATOR } from './graphTruncation';

  interface Props {
    views: Snippet;
    primary?: { icon: IconName; label: string; onclick: () => void };
  }
  let { views, primary }: Props = $props();

  let filter = $state('');
  let sortBy = $state<'count' | 'alpha'>('count');
  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    const list = q ? vault.tags.filter((t) => t.tag.toLowerCase().includes(q)) : [...vault.tags];
    if (sortBy === 'alpha') {
      list.sort((a, b) => VAULT_COLLATOR.compare(a.tag, b.tag));
    } else {
      list.sort((a, b) => b.count - a.count || VAULT_COLLATOR.compare(a.tag, b.tag));
    }
    return list;
  });
</script>

<ListPane {views} {primary} count={vault.tags.length || null} testid="vault-tags">
  {#snippet searchRow()}
    <div class="tag-search-row">
      <input
        dir="ltr"
        class="input"
        type="search"
        bind:value={filter}
        placeholder="Filter tags…"
        aria-label="Filter tags"
        onkeydown={(e) => { if (e.key === 'Escape' && filter) { e.preventDefault(); filter = ''; } }}
      />
      {#if filter}
        <button type="button" class="btn small ghost" onclick={() => (filter = '')}>Clear</button>
      {/if}
    </div>
  {/snippet}
  {#snippet filterRow()}
    <div class="tag-sort">
      <span class="tag-sort-lbl">Sort</span>
      <div class="segmented" role="group" aria-label="Sort tags">
        <button type="button" class:active={sortBy === 'count'} aria-pressed={sortBy === 'count'} onclick={() => (sortBy = 'count')}>Count</button>
        <button type="button" class:active={sortBy === 'alpha'} aria-pressed={sortBy === 'alpha'} onclick={() => (sortBy = 'alpha')}>A–Z</button>
      </div>
    </div>
  {/snippet}
  <div role="tabpanel" id="vault-left-panel-tags" aria-labelledby="vault-left-tab-tags">
  <LoadState
    what="tags"
    loading={vault.tagsLoading}
    error={vault.tagsError}
    empty={vault.tags.length === 0}
    onretry={() => void vault.loadTags()}
    variant="compact"
  >
    {#snippet emptyView()}
      <div class="dim">No tags yet. Add #tags in a note, or tags: in its frontmatter.</div>
    {/snippet}
    {#if shown.length === 0}
      <div class="dim">
        No tags match “{filter}”.
        <button type="button" class="btn small ghost" onclick={() => (filter = '')}>Clear filter</button>
      </div>
    {/if}
    {#each shown as t (t.tag)}
      <SideRow icon="tag" title="#{t.tag}" testid="vault-tag-row" onclick={() => vault.searchTag(t.tag)}>
        {#snippet trailing()}{t.count}{/snippet}
      </SideRow>
    {/each}
  </LoadState>
  </div>
</ListPane>

<style>
  .tag-search-row { display: flex; align-items: center; gap: 6px; }
  .tag-search-row input { flex: 1; min-width: 0; }
  .tag-sort { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .tag-sort-lbl { font-size: var(--fs-xs); color: var(--text-dim); }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
    padding-block: 4px;
    padding-inline: 8px;
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
</style>
