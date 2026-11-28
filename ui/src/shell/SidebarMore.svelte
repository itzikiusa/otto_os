<script lang="ts" generics="M extends { id: string }">
  // The ONE "More" row under the sidebar's shown modules (lib/sidebarMore.ts):
  // it expands the rest in place, and the open state is remembered per device
  // (stores/navUsage). The host renders each row (`row`), so a module looks
  // the same here as above. `rail`: the collapsed icon rail's version.
  // Membership changes only in Customize sidebar (and by usage / badges at
  // load), never on a click: the page you open from More stays in More.
  import { untrack, type Snippet } from 'svelte';
  import Icon from '../lib/components/Icon.svelte';
  import { navUsage } from '../lib/stores/navUsage.svelte';

  let { modules, row, active = '', rail = false }: { modules: M[]; row: Snippet<[M]>; active?: string; rail?: boolean } = $props();
  const open = $derived(navUsage.moreOpen);
  // The page you land on lives here (a click, a deep link, ⌘K "Go to"): open
  // More so its row shows selected in place — it never moves into its group.
  // Only a change of page re-opens it; folding More afterwards is respected.
  $effect(() => {
    const id = active;
    if (untrack(() => modules.some((m) => m.id === id))) navUsage.revealMore();
  });
  const label = $derived(open ? 'Show fewer modules' : `Show ${modules.length} more modules`);
</script>

{#if modules.length > 0}
  <div class="sm" class:rail data-testid="sidebar-more">
    <button
      type="button"
      class="sm-toggle"
      aria-expanded={open}
      aria-label={label}
      title={label}
      data-testid="sidebar-more-toggle"
      onclick={() => navUsage.toggleMore()}
    >
      {#if rail}
        <Icon name={open ? 'chevronUp' : 'more'} />
      {:else}
        <Icon name="more" size={16} />
        <span class="sm-label">More</span>
        <span class="sm-count">{modules.length}</span>
        <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
      {/if}
    </button>
    {#if open}
      {#each modules as m (m.id)}
        {@render row(m)}
      {/each}
    {/if}
  </div>
{/if}

<style>
  .sm {
    display: flex;
    flex-direction: column;
    margin-block-start: var(--sp-5);
  }
  .sm.rail {
    align-items: center;
    margin-block-start: var(--sp-2);
  }
  .sm-toggle {
    display: flex;
    align-items: center;
    gap: 10px;
    inline-size: 100%;
    block-size: 28px;
    padding-inline: var(--sp-4);
    border: none;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .sm-toggle:hover {
    background: var(--hover);
    color: var(--text);
  }
  .sm-toggle:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .sm.rail .sm-toggle {
    justify-content: center;
    inline-size: 32px;
    block-size: 32px;
    padding: 0;
  }
  .sm-label {
    flex: 1;
  }
  .sm-count {
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  @media (pointer: coarse) {
    .sm-toggle {
      min-block-size: var(--hit-min);
    }
  }
</style>
