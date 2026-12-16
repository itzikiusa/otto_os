<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import type { DirectoryColumn, DirectoryOrder, LibraryView } from './connectionRows';

  let { order, hasQuery, view, onsort }: {
    order: DirectoryOrder | null;
    hasQuery: boolean;
    view: LibraryView;
    onsort(next: DirectoryOrder | null): void;
  } = $props();
  import { directoryColumns as columns } from './connectionRows';
  const current = $derived(order?.column ?? (!hasQuery && view !== 'recent' ? 'name' : null));
  function sort(column: DirectoryColumn) {
    if (column === current && order?.descending) onsort(null);
    else onsort({ column, descending: column === current });
  }
</script>

<div class="heading">
  {#each columns as [key, name]}
    <button aria-label="Sort by {name}{current === key ? order?.descending ? ', descending' : ', ascending' : ''}"
      class:active={key === current} onclick={() => sort(key)}>
      {name}
      {#if current === key}<Icon name={order?.descending ? 'arrowDown' : 'arrowUp'} size={12} />{/if}
    </button>
  {/each}
</div>
<style>
  .heading { color: var(--text-dim); font-size: var(--fs-s); }
  .heading { display: none; align-items: center; margin-inline-end: var(--directory-actions); grid-template-columns: var(--directory-grid); padding-inline-start: var(--sp-4); }
  button { display: flex; gap: var(--sp-2); align-items: center; font: inherit; color: inherit; background: none; border: none; padding: 0; min-block-size: 34px; cursor: pointer; }
  button:hover, .active { color: var(--text); }
  @media (min-width: 1025px) and (min-height: 540px) {
    .heading { position: sticky; inset-block-start: var(--toolbar-height); background: var(--bg); z-index: 1; margin-inline-end: 0; padding-inline-end: var(--directory-actions); }
  }
  @media (min-width: 1025px) {
    @container directory (min-width: 780px) {
      .heading { display: grid; }
    }
  }
</style>
