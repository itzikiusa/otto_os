<script lang="ts">
  // The row above the changed files: the filter, and beside a grouped (large)
  // list "Include all" and "By folder". A plain list has those two in the
  // commit card's ⋯ (WipPanel's fileActions).
  import { plural } from '../../../lib/plural';
  import { INT_FMT } from '../../../lib/dateFmt';
  import Icon from '../../../lib/components/Icon.svelte';
  import ChangedFileFilter from './ChangedFileFilter.svelte';
  import type { sumLines } from './wipTree';

  interface Props {
    /** "3 files changed", where no tab says how many there are. */
    total?: number;
    totals: ReturnType<typeof sumLines>;
    showFilter: boolean;
    filter: string;
    hiddenIncluded: number;
    plain: boolean;
    /** Files left to include (0 = no button) and how many of them the filter shows. */
    open: number;
    shown: number;
    locked: boolean;
    oninclude: () => void;
    folders: number;
    treeView: boolean;
    ontoggleview: () => void;
    onclose?: () => void;
  }
  let { total, totals, showFilter, filter = $bindable(), hiddenIncluded, plain, open, shown, locked, oninclude, folders, treeView, ontoggleview, onclose }: Props = $props();
</script>

{#if total !== undefined || (!plain && (open > 0 || folders > 1)) || onclose || showFilter}
  <div class="wp-head" class:plain>
    {#if total !== undefined}<span class="wp-count">{plural(total, 'file')} changed</span>{/if}
    {#if totals?.incomplete}
      <span class="wp-count">Incomplete line count</span>
    {:else if totals}
      <span class="wp-totals" title="{INT_FMT.format(totals.added)} lines added, {INT_FMT.format(totals.deleted)} deleted">
        <span class="wp-add">+{INT_FMT.format(totals.added)}</span>
        <span class="wp-del">−{INT_FMT.format(totals.deleted)}</span>
      </span>
    {/if}
    {#if showFilter}<ChangedFileFilter bind:filter {hiddenIncluded} />{/if}
    {#if !plain || !showFilter}<span class="grow"></span>{/if}
    {#if !plain && open > 0}
      <button
        type="button"
        class="btn ghost small wp-stage-all" disabled={locked || !shown}
        title={filter.trim() ? 'Include only the matching changed and new files' : 'Include every changed and new file in the commit'}
        onclick={oninclude}
      >{filter.trim() ? 'Include shown' : 'Include all'}</button>
    {/if}
    <!-- Grouping helps only when the changes span folders. -->
    {#if !plain && folders > 1}<button type="button" class="btn ghost small wp-view-btn" aria-pressed={treeView} onclick={ontoggleview} title={treeView ? 'Show the files as one list' : 'Group the files by folder'}>By folder</button>{/if}
    {#if onclose}<button class="icon-btn wp-close" onclick={onclose} title="Close the changes panel" aria-label="Close the changes panel"><Icon name="x" size={14} /></button>{/if}
  </div>
{/if}

<style>
  .wp-head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 8px;
    min-height: 40px;
    padding-block: 4px;
    padding-inline: 14px 8px;
    border-block-end: 1px solid var(--border);
    flex-shrink: 0;
    min-width: 0;
  }
  .wp-head.plain { padding-block: 8px 2px; padding-inline: 8px; border-block-end: 0; }
  .wp-head.plain :global(.wp-filter-box) { max-inline-size: none; }
  .wp-head.plain > .wp-count:first-child { padding-inline-start: 8px; }
  .wp-count { font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; }
  .wp-totals {
    display: inline-flex; gap: 4px; white-space: nowrap;
    font-family: var(--font-mono); font-size: var(--fs-xs); font-variant-numeric: tabular-nums;
  }
  .wp-add { color: var(--success); }
  .wp-del { color: var(--danger); }
  .wp-stage-all { flex-shrink: 0; }
  .wp-view-btn[aria-pressed='true'] {
    color: var(--accent-text);
    background: var(--accent-soft);
  }
  /* .icon-btn; only placement is local. */
  .wp-close { flex-shrink: 0; }
  .grow { flex: 1; }
  @container wip (max-width: 420px) {
    .wp-totals {
      display: none;
    }
  }
  @media (pointer: coarse) {
    .wp-head { padding-block: 0; }
    .wp-view-btn, .wp-stage-all { min-block-size: 44px; }
  }
  /* A phone on its side: the height goes to the file rows. */
  @media (max-width: 1024px) and (max-height: 500px) {
    .wp-head.plain { padding-block: 0; }
  }
</style>
