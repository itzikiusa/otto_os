<script lang="ts">
  // Top stats, search filter, collapse-all, wrap, and layout mode bar for `DiffViewer.svelte`.
  import Icon from '../components/Icon.svelte';
  import { plural } from '../plural';

  interface Props {
    fileCount: number;
    matchCount: number;
    totalAdded: number;
    totalDeleted: number;
    showLargeDiffNote: boolean;
    rawSearch: string;
    search: string;
    allCollapsed: boolean;
    isMobile: boolean;
    mode: 'unified' | 'split';
    wrapLines?: boolean;
    onsearchchange: (next: string) => void;
    ontoggleallcollapsed: () => void;
    onmodechange: (next: 'unified' | 'split') => void;
    ontogglewrap?: () => void;
  }

  let {
    fileCount,
    matchCount,
    totalAdded,
    totalDeleted,
    showLargeDiffNote,
    rawSearch,
    search,
    allCollapsed,
    isMobile,
    mode,
    wrapLines = true,
    onsearchchange,
    ontoggleallcollapsed,
    onmodechange,
    ontogglewrap,
  }: Props = $props();
</script>

<div class="diff-toolbar">
  <span class="diff-stats">
    {#if search}
      <span>{matchCount} / {plural(fileCount, 'file')}</span>
    {:else}
      {plural(fileCount, 'file')}
    {/if}
    <span class="add">+{totalAdded}</span>
    <span class="del">−{totalDeleted}</span>
    {#if showLargeDiffNote}
      <span
        class="diff-note"
        title="The diff is too large to send at once; open a file to load its lines."
      >
        Large diff — some files load on demand
      </span>
    {/if}
  </span>
  <span class="grow"></span>
  <div class="toolbar-search-wrap">
    <input
      dir="auto"
      class="toolbar-search input"
      class:has-match-count={!!search}
      type="text"
      placeholder="Search files & diff…"
      value={rawSearch}
      oninput={(e) => onsearchchange(e.currentTarget.value)}
      onkeydown={(e) => { if (e.key === 'Escape' && rawSearch) { e.preventDefault(); onsearchchange(''); } }}
      aria-label="Search files and diff content"
    />
    {#if search}
      <span class="toolbar-match-count">{matchCount} match{matchCount === 1 ? '' : 'es'}</span>
    {/if}
    {#if rawSearch}
      <button
        type="button"
        class="toolbar-search-clear"
        aria-label="Clear search"
        title="Clear search"
        onclick={() => onsearchchange('')}
      ><Icon name="x" size={12} /></button>
    {/if}
  </div>
  {#if fileCount > 1}
    <button
      type="button"
      class="btn small ghost"
      onclick={ontoggleallcollapsed}
      title={allCollapsed
        ? 'Expand every file (only the rows on screen render)'
        : 'Collapse every file'}
    >{allCollapsed ? 'Expand all' : 'Collapse all'}</button>
  {/if}
  {#if !isMobile}
    {#if ontogglewrap}
      <button
        type="button"
        class="icon-btn wrap-tog"
        aria-pressed={wrapLines}
        aria-label="Wrap long lines"
        title={wrapLines ? 'Long lines wrap — click to scroll horizontally' : 'Long lines scroll horizontally — click to wrap'}
        onclick={ontogglewrap}
      ><Icon name="wrap" size={14} /></button>
    {/if}
    <div class="segmented" role="group" aria-label="Diff layout">
      <button
        type="button"
        class:active={mode === 'unified'}
        aria-pressed={mode === 'unified'}
        onclick={() => onmodechange('unified')}
      >Unified</button>
      <button
        type="button"
        class:active={mode === 'split'}
        aria-pressed={mode === 'split'}
        onclick={() => onmodechange('split')}
      >Side by side</button>
    </div>
  {/if}
</div>

<style>
  .diff-toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .diff-stats {
    font-size: var(--fs-s);
    color: var(--text-dim);
    display: inline-flex;
    gap: 8px;
    align-items: center;
  }
  .diff-stats .add {
    color: var(--success);
    font-weight: 600;
    font-size: var(--fs-xs);
  }
  .diff-stats .del {
    color: var(--danger);
    font-weight: 600;
    font-size: var(--fs-xs);
  }
  .diff-note {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .toolbar-search-wrap {
    position: relative;
    display: flex;
    align-items: center;
  }
  .toolbar-search {
    font-size: var(--fs-xs);
    block-size: 26px;
    padding-block: 0;
    padding-inline: 8px 28px;
    inline-size: 180px;
  }
  .toolbar-search.has-match-count {
    padding-inline-end: 96px;
  }
  .toolbar-match-count {
    position: absolute;
    inset-inline-end: 24px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    pointer-events: none;
    white-space: nowrap;
  }
  .toolbar-search-clear {
    position: absolute;
    inset-inline-end: 4px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    inline-size: 18px;
    block-size: 18px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    padding: 0;
  }
  .toolbar-search-clear:hover {
    background: var(--hover);
    color: var(--text);
  }
  .wrap-tog[aria-pressed='true'] {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  @media (max-width: 1024px) {
    .diff-toolbar {
      flex-wrap: wrap;
      gap: 8px;
    }
    .toolbar-search-wrap {
      flex: 1;
      min-inline-size: 120px;
    }
    .diff-stats {
      font-size: var(--fs-m);
    }
    .diff-stats :is(.add, .del) {
      font-size: var(--fs-m);
    }
    .toolbar-search {
      font-size: var(--fs-m);
      block-size: 32px;
      inline-size: 100%;
    }
  }
</style>
