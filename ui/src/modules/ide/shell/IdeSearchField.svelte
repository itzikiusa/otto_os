<script lang="ts">
  // The header's search: opens Search everywhere (files, symbols, actions). A button drawn as
  // a field; only its icon when the row is short of room.
  import Icon from '../../../lib/components/Icon.svelte';
  import { ide } from '../ideStore.svelte';
  import { openSearchEverywhereAll } from '../search/ideQuickOpen.svelte';
  import { ideLayout } from './ideLayout.svelte';
  import { ideShortcutLabel } from './ideShortcuts';

  let { compact = false }: { compact?: boolean } = $props();
  /** Below this page width the project, the launch group and a 260 px field don't share a row. */
  const FIELD_MIN_PAGE = 1040;
  const iconOnly = $derived(compact || (ideLayout.width > 0 && ideLayout.width < FIELD_MIN_PAGE));
  const key = $derived(ideShortcutLabel('searchEverywhere', ide.keymapPreset));
  const hint = $derived(key === 'Double ⇧' ? '⇧⇧' : key);
</script>

<button
  type="button"
  class={iconOnly ? 'icon-btn search-icon' : 'search-field'}
  data-keep
  data-icon="search"
  aria-label={iconOnly ? 'Search files, symbols and actions' : 'Search: Files, symbols, actions'}
  title={key ? `Search everywhere (${key})` : 'Search everywhere'}
  onclick={() => openSearchEverywhereAll()}
  data-testid="ide-search-field"
>
  <Icon name="search" size={iconOnly ? 14 : 13} />
  {#if !iconOnly}
    <span class="search-text">Files, symbols, actions</span>
    {#if hint}<span class="search-key" aria-hidden="true">{hint}</span>{/if}
  {/if}
</button>

<style>
  /* Between the project and the launch group, in the middle of what they leave. */
  .search-field {
    display: inline-flex; align-items: center; gap: var(--sp-3); inline-size: 260px; block-size: var(--chrome-control-h);
    margin-inline: auto; padding-inline: 10px; border: 0; border-radius: var(--radius-m); background: var(--field-fill);
    color: var(--text-dim); font-size: var(--fs-s); cursor: text;
  }
  .search-field:hover { color: var(--text); }
  .search-icon { margin-inline-start: auto; }
  .search-text { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; text-align: start; }
  .search-key { flex: none; font-size: var(--fs-xs); }
</style>
