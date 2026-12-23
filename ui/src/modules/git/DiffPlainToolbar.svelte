<script lang="ts">
  // The toolbar above a diff that isn't a pull request's (commits, compares,
  // history, an untracked folder): files and totals, search, fold, layout and
  // the view options. A single file in Changes has its own header instead
  // (wip/WipDiffPane.svelte).
  import type { Snippet } from 'svelte';
  import { plural } from '../../lib/plural';
  import Icon from '../../lib/components/Icon.svelte';

  interface Props {
    fileCount: number;
    searching: boolean;
    matchCount: number;
    add: number;
    del: number;
    largeNote: boolean;
    rawSearch: string;
    onclear: () => void;
    allCollapsed: boolean;
    onfold: () => void;
    isMobile: boolean;
    mode: 'unified' | 'split';
    wrapLines: boolean;
    ontogglewrap: () => void;
    canWs: boolean;
    ignoreWs: boolean;
    ontogglews: () => void;
    lead?: Snippet;
  }
  let {
    fileCount, searching, matchCount, add, del, largeNote, rawSearch = $bindable(), onclear, allCollapsed, onfold,
    isMobile, mode = $bindable(), wrapLines, ontogglewrap, canWs, ignoreWs, ontogglews, lead,
  }: Props = $props();
</script>

<div class="diff-toolbar">
  <span class="diff-stats">
    {#if searching}
      <span>{matchCount} / {plural(fileCount, 'file')}</span>
    {:else if fileCount !== 1}
      {plural(fileCount, 'file')}
    {/if}
    <!-- One file: its own header already names it with its counts. -->
    {#if fileCount !== 1}<span class="add">+{add}</span> <span class="del">−{del}</span>{/if}
    {#if largeNote}
      <span class="diff-note" title="The diff is too large to send at once; open a file to load its lines.">
        Large diff — some files load on demand
      </span>
    {/if}
  </span>
  <span class="grow"></span>
  <div class="toolbar-search-wrap">
    <input dir="auto" class="toolbar-search input" class:has-match-count={searching} type="search" placeholder={fileCount === 1 ? 'Find in diff' : 'Search files & diff…'} bind:value={rawSearch} aria-label="Search files and diff content"
      onkeydown={(e) => { if (e.key === 'Escape' && rawSearch) { e.preventDefault(); onclear(); } }} />
    {#if searching}<span class="toolbar-match-count">{matchCount} match{matchCount === 1 ? '' : 'es'}</span>{/if}
    {#if rawSearch}<button type="button" class="toolbar-search-clear" aria-label="Clear search" title="Clear search" onclick={onclear}><Icon name="x" size={12} /></button>{/if}
  </div>
  {#if fileCount > 1}<button class="btn small ghost" onclick={onfold} title={allCollapsed ? 'Expand every file (only the rows on screen render)' : 'Collapse every file'}>{allCollapsed ? 'Expand all' : 'Collapse all'}</button>{/if}
  {#if !isMobile}
    <div class="segmented" role="group" aria-label="Diff layout">
      <button class:active={mode === 'unified'} aria-pressed={mode === 'unified'} onclick={() => (mode = 'unified')}>Unified</button>
      <button class:active={mode === 'split'} aria-pressed={mode === 'split'} onclick={() => (mode = 'split')}>Side by side</button>
    </div>
    <button class="icon-btn" aria-pressed={wrapLines} aria-label="Wrap long lines" title={wrapLines ? 'Long lines wrap (w) — click to scroll them sideways instead' : 'Long lines scroll sideways (w) — click to wrap them'} onclick={ontogglewrap}><Icon name="wrap" size={14} /></button>
  {/if}
  {#if canWs}<button class="icon-btn" aria-pressed={ignoreWs} aria-label="Hide whitespace changes" title={ignoreWs ? 'Whitespace-only changes hidden, parts can’t be included or left out (i) — click to show them' : 'Hide whitespace-only changes (i)'} onclick={ontogglews}><Icon name="format" size={14} /></button>{/if}
  {@render lead?.()}
</div>

<style>
  .diff-toolbar { display: flex; align-items: center; gap: 10px; }
  .grow { flex: 1; }
  .diff-stats { font-size: var(--fs-s); color: var(--text-dim); display: inline-flex; gap: 8px; align-items: center; }
  .diff-stats :is(.add, .del) { font-weight: 600; font-size: var(--fs-xs); }
  .diff-stats .add { color: var(--success); }
  .diff-stats .del { color: var(--danger); }
  .diff-note { font-size: var(--fs-xs); color: var(--text-dim); }
  .toolbar-search-wrap { position: relative; display: flex; align-items: center; }
  .toolbar-search { font-size: var(--fs-s); height: 28px; padding-inline-end: 28px; width: 180px; }
  .toolbar-search::-webkit-search-cancel-button { display: none; }
  .toolbar-search.has-match-count { padding-inline-end: 96px; }
  .toolbar-match-count { position: absolute; inset-inline-end: 24px; font-size: var(--fs-xs); color: var(--text-dim); pointer-events: none; white-space: nowrap; }
  .toolbar-search-clear { position: absolute; inset-inline-end: 4px; display: inline-flex; align-items: center; justify-content: center; width: 18px; height: 18px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; padding: 0; }
  .toolbar-search-clear:hover { background: var(--hover); color: var(--text); }
  @media (max-width: 1024px) {
    .diff-toolbar { flex-wrap: wrap; gap: 8px; }
    .toolbar-search-wrap { flex: 1; min-width: 120px; }
    .diff-stats, .diff-stats :is(.add, .del) { font-size: var(--fs-m); }
    .toolbar-search { font-size: var(--fs-m); height: 32px; width: 100%; }
  }
</style>
