<script lang="ts">
  import { VAULT_INT_FMT } from './graphTruncation';
  // Accessible node list for Vault GraphView: keyboard and screen-reader users
  // can browse nodes, open a note, focus its neighborhood, or copy its wikilink.
  import Icon from '../../lib/components/Icon.svelte';

  export interface GraphListItem {
    index: number;
    path: string;
    title: string;
    meta: string;
    degree: number;
    isGroup: boolean;
    isGhost: boolean;
    isTag: boolean;
  }

  interface Props {
    nodeCount: number;
    filter: string;
    readItem: (index: number) => GraphListItem | null;
    onOpen: (item: GraphListItem, newTab: boolean) => void;
    onFocus: (item: GraphListItem) => void;
    onCopy: (item: GraphListItem) => void;
    onHover: (index: number) => void;
  }
  let { nodeCount, filter, readItem, onOpen, onFocus, onCopy, onHover }: Props = $props();

  let expanded = $state(false);
  let limit = $state(50);

  $effect(() => {
    void filter;
    void nodeCount;
    limit = 50;
  });

  const rows = $derived.by(() => {
    if (!expanded || nodeCount === 0) return { items: [] as GraphListItem[], total: 0 };
    const q = filter.trim().toLowerCase();
    const out: GraphListItem[] = [];
    let total = 0;
    for (let i = 0; i < nodeCount; i++) {
      const item = readItem(i);
      if (!item) continue;
      if (q && !item.title.toLowerCase().includes(q) && !item.path.toLowerCase().includes(q)) continue;
      total += 1;
      if (out.length < limit) out.push(item);
    }
    return { items: out, total };
  });
</script>

{#if nodeCount > 0}
  <div class="gal-wrap">
    <button
      type="button"
      class="gal-toggle"
      aria-expanded={expanded}
      onclick={() => (expanded = !expanded)}
    >
      <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} noflip />
      <span>Nodes &amp; connections ({VAULT_INT_FMT.format(nodeCount)})</span>
    </button>
    {#if expanded}
      <ul class="gal-list" aria-label="Graph nodes">
        {#each rows.items as item (item.index)}
          <li
            class="gal-row"
            onmouseenter={() => onHover(item.index)}
            onmouseleave={() => onHover(-1)}
          >
            <div class="gal-info">
              <span class="gal-title" title={item.path}>{item.title}</span>
              <span class="gal-meta">{item.degree} {item.degree === 1 ? 'link' : 'links'}{item.meta ? ` · ${item.meta}` : ''}</span>
            </div>
            <div class="gal-actions">
              <button
                type="button"
                class="gal-btn"
                title={item.isGroup ? `Expand ${item.title}` : item.isTag ? `Search ${item.title}` : item.isGhost ? `Create ${item.title}` : `Open ${item.title}`}
                aria-label={item.isGroup ? `Expand ${item.title}` : item.isTag ? `Search ${item.title}` : item.isGhost ? `Create ${item.title}` : `Open ${item.title}`}
                onclick={(e) => onOpen(item, Boolean(e.metaKey || e.ctrlKey))}
              >
                {item.isGroup ? 'Expand' : item.isTag ? 'Search' : item.isGhost ? 'Create' : 'Open'}
              </button>
              {#if !item.isGroup && !item.isTag}
                <button
                  type="button"
                  class="gal-btn"
                  title={`Focus neighborhood of ${item.title}`}
                  aria-label={`Focus neighborhood of ${item.title}`}
                  onclick={() => onFocus(item)}
                >Focus</button>
                <button
                  type="button"
                  class="gal-btn"
                  title={`Copy wikilink for ${item.title}`}
                  aria-label={`Copy wikilink for ${item.title}`}
                  onclick={() => onCopy(item)}
                >Copy</button>
              {/if}
            </div>
          </li>
        {/each}
      </ul>
      {#if rows.total > rows.items.length}
        <button type="button" class="gal-more" onclick={() => (limit += 50)}>
          Show more ({VAULT_INT_FMT.format(rows.total - rows.items.length)} more)
        </button>
      {/if}
    {/if}
  </div>
{/if}

<style>
  .gal-wrap { border-top: 1px solid var(--border); padding-top: 8px; margin-top: 4px; display: flex; flex-direction: column; gap: 6px; }
  .gal-toggle {
    display: flex; align-items: center; gap: 6px; background: none; border: none; padding: 2px 0;
    color: var(--text); font: inherit; font-size: var(--fs-s); font-weight: 500; cursor: pointer; text-align: start;
  }
  .gal-toggle:hover { color: var(--accent-text); }
  .gal-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 4px; max-height: 260px; overflow-y: auto; }
  .gal-row {
    display: flex; align-items: center; justify-content: space-between; gap: 6px;
    padding: 4px 6px; border-radius: var(--radius-s); background: var(--surface-2);
  }
  .gal-info { min-width: 0; flex: 1; display: flex; flex-direction: column; }
  .gal-title { font-size: var(--fs-xs); font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .gal-meta { font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .gal-actions { display: flex; align-items: center; gap: 4px; flex: none; }
  .gal-btn, .gal-more {
    border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface);
    color: var(--text); font: inherit; font-size: var(--fs-xs); padding: 2px 6px; cursor: pointer;
  }
  .gal-btn:hover, .gal-more:hover { border-color: var(--accent-line); color: var(--accent-text); }
</style>
