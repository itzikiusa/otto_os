<script lang="ts">
  // DiffViewer's PR-mode toolbar (the T3-style Code tab): ONE compact row —
  // the host's lead control (the "All commits ▾" picker), file / viewed /
  // hidden-tests counts, the inline search, then icon toggles: file tree,
  // unified / side by side, wrap, expand / collapse all, hide whitespace,
  // hide test files. Wraps instead of overflowing ≤1024px, where the file
  // stepper (DiffFileStepper) gets a row of its own. State lives in DiffViewer.
  import { tick, type Snippet } from 'svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import DiffFileStepper from './DiffFileStepper.svelte';

  interface Props {
    lead?: Snippet;
    reader: string | null;
    unresolved: number;
    onreturn: (path: string, close: boolean) => void;
    unfilteredCount: number;
    totalFiles: number;
    /** Files matching the active search (shown only while `searching`). */
    matchCount: number;
    searching: boolean;
    viewedCount: number;
    hideTests: boolean;
    hiddenTests: number;
    add: number;
    del: number;
    /** Some files load on demand (a truncated / summary diff without a loader). */
    largeNote: boolean;
    rawSearch: string;
    isMobile: boolean;
    mode: 'unified' | 'split';
    wrapLines: boolean;
    canFold: boolean;
    allCollapsed: boolean;
    ontogglewrap: () => void;
    ontoggletests: () => void;
    onfold: () => void;
    /** The PR files feed (prFilesBridge) the phone's file stepper drives. */
    feedKey?: string | null;
    /** The host can ask the forge for a whitespace-ignoring diff. */
    canWs?: boolean;
    ignoreWs?: boolean;
    /** Asked, but this forge can't (the response's `whitespace_ignored: false`). */
    wsUnsupported?: boolean;
    ontogglews?: () => void;
    /** A content search still covers only this many of `searchOf` files
     *  (null = all of them, or no search). */
    searchDone?: number | null;
    searchOf?: number;
    /** Search the files past the search load cap too. */
    onsearchall?: () => void;
    /** Inline AI review findings count (hidden when 0). */
    aiCount?: number;
    /** Whether inline AI review finding cards are visible on diff lines. */
    aiOpen?: boolean;
    ontoggleai?: () => void;
  }
  let {
    lead, reader, unresolved, onreturn, unfilteredCount,
    totalFiles,
    matchCount,
    searching,
    viewedCount,
    hideTests,
    hiddenTests,
    add,
    del,
    largeNote,
    rawSearch = $bindable(),
    isMobile,
    mode = $bindable(),
    wrapLines,
    canFold,
    allCollapsed,
    ontogglewrap,
    ontoggletests,
    onfold,
    feedKey = null,
    canWs = false,
    ignoreWs = false,
    wsUnsupported = false,
    ontogglews,
    searchDone = null,
    searchOf = 0,
    onsearchall,
    aiCount = 0,
    aiOpen = true,
    ontoggleai,
  }: Props = $props();

  // Its height, for the diff's file headers to land BELOW it on a jump
  // (diff-pr.css: `scroll-margin-top`) rather than under the pinned toolbar.
  let el: HTMLDivElement | undefined = $state();
  let height = $state(0);
  let finding = $state(false);
  let field = $state<HTMLInputElement>();
  const scoped = $derived(matchCount !== unfilteredCount);
  async function toggleSearch(path: string): Promise<void> {
    finding = !finding;
    if (!finding) { onreturn(path, false); return; }
    await tick();
    field?.focus();
  }
  $effect(() => { if (!reader) finding = false; });
  $effect(() => {
    el?.parentElement?.style.setProperty('--pr-toolbar-h', `${height}px`);
  });
</script>

<div class="diff-toolbar pr-toolbar" bind:this={el} bind:offsetHeight={height}>
  {#if reader}
    {@const path = reader}
    <div class="pr-reading">
      <button class="btn ghost" onclick={() => onreturn(path, true)} aria-label="Return to files"><Icon name="chevronLeft" size={14} />Files</button>
      <bdi dir="ltr" title={path}>{path.split('/').pop()}</bdi>
      <span>{unresolved} unresolved</span>
      <button class="icon-btn" title={finding ? 'Close search' : 'Search diff'} aria-label={finding ? 'Close search' : 'Search diff'} onclick={() => void toggleSearch(path)}>
        <Icon name={finding ? 'x' : 'search'} size={16} />
      </button>
    </div>
  {/if}
  {#if !reader || finding}
  {#if lead}{@render lead()}{/if}
  <span class="pt-stats">
    {#if scoped}
      <span>{matchCount} of {plural(unfilteredCount, 'file')}</span>
    {:else}
      <span>{plural(totalFiles, 'file')}</span>
    {/if}
    <span class="pt-dot" aria-hidden="true">·</span>
    <span class="pt-viewed">{viewedCount} / {matchCount} viewed{scoped ? ' in filter' : ''}</span>
    {#if hideTests && hiddenTests > 0}
      <span class="pt-dot" aria-hidden="true">·</span>
      <span class="pt-hidden">{plural(hiddenTests, 'test file')} hidden</span>
    {/if}
    <span class="pt-add" title={scoped ? 'Lines added in filter' : 'Total added lines'}>+{add}</span>
    <span class="pt-del" title={scoped ? 'Lines removed in filter' : 'Total removed lines'}>−{del}</span>
    {#if largeNote}
      <span class="pt-note" title="The diff is too large to send at once; open a file to load its lines.">
        Large diff — some files load on demand
      </span>
    {/if}
    {#if wsUnsupported}
      <span class="pt-note" title="This forge’s API has no whitespace-ignoring diff; the normal diff is shown.">Whitespace changes can’t be hidden here</span>
    {/if}
  </span>
  <span class="grow"></span>
  <div class="pt-search-wrap">
      <input bind:this={field} dir="auto"
        class="toolbar-search input"
        type="text"
        placeholder="Search files & diff…"
        bind:value={rawSearch}
        aria-label="Search files and diff content"
        onkeydown={(e) => { if (e.key === 'Escape' && rawSearch) { e.preventDefault(); rawSearch = ''; } }}
      />
      {#if searching}
        <span class="pt-match">{matchCount} match{matchCount === 1 ? '' : 'es'}</span>
      {/if}
      {#if rawSearch}
        <button
          type="button"
          class="pt-search-clear"
          aria-label="Clear search"
          title="Clear search"
          onclick={() => (rawSearch = '')}
        ><Icon name="x" size={12} /></button>
      {/if}
    </div>
  {#if searching && searchDone !== null}
    <!-- Content search covers files whose lines are loaded; the rest load in
         the background (diff-prefetch.ts) up to a cap. -->
    <span class="pt-searchnote">
      Searched {searchDone} of {plural(searchOf, 'file')}
      {#if onsearchall}<button class="pt-link" onclick={onsearchall}>Load the rest</button>{/if}
    </span>
  {/if}
  {#if aiCount > 0 && ontoggleai}
    <button
      type="button"
      class="btn small pt-ai-toggle"
      data-testid="diff-ai-overlay-toggle"
      aria-pressed={aiOpen}
      title={aiOpen ? 'Hide inline AI review findings' : 'Show inline AI review findings on matching lines'}
      onclick={ontoggleai}
    ><Icon name="sparkle" size={12} /> AI findings ({aiCount})</button>
  {/if}
  <div class="pt-icons" role="group" aria-label="Diff view options">
    {#if !isMobile}
      <!-- Side by side is desktop-only; ≤1024 always renders unified. -->
      <div class="segmented pt-seg" role="group" aria-label="Diff layout">
        <button class:active={mode === 'unified'} aria-pressed={mode === 'unified'} aria-label="Unified" title="Unified" onclick={() => (mode = 'unified')}><Icon name="unified" size={14} /></button>
        <button class:active={mode === 'split'} aria-pressed={mode === 'split'} aria-label="Side by side" title="Side by side" onclick={() => (mode = 'split')}><Icon name="columns" size={14} /></button>
      </div>
      <button
        class="icon-btn pt-tog"
        aria-pressed={wrapLines}
        aria-label="Wrap long lines"
        title={wrapLines ? 'Long lines wrap — click to scroll them sideways instead' : 'Long lines scroll sideways — click to wrap them'}
        onclick={ontogglewrap}
      ><Icon name="wrap" size={14} /></button>
    {/if}
    {#if canWs}
      <button
        class="icon-btn pt-tog"
        aria-pressed={ignoreWs}
        aria-label="Hide whitespace changes"
        title={ignoreWs ? 'Whitespace-only changes hidden — click to show them' : 'Hide whitespace-only changes'}
        onclick={ontogglews}
      ><Icon name="format" size={14} /></button>
    {/if}
    {#if canFold}
      <button
        class="icon-btn pt-tog"
        aria-label={allCollapsed ? 'Expand all' : 'Collapse all'}
        title={allCollapsed ? 'Expand every file (only the rows on screen render)' : 'Collapse every file'}
        onclick={onfold}
      ><Icon name={allCollapsed ? 'unfold' : 'fold'} size={14} /></button>
    {/if}
    <button
      class="icon-btn pt-tog"
      aria-pressed={hideTests}
      aria-label="Hide test files"
      title={hideTests
        ? `Code only — ${plural(hiddenTests, 'test file')} hidden. Click to show tests.`
        : 'Hide test files (*.spec.ts, *_test.go, test_*.py, src/test/, …)'}
      onclick={ontoggletests}
    ><Icon name="flask" size={14} /></button>
  </div>
  {#if viewport.navDrawer && feedKey && !reader}<DiffFileStepper {feedKey} />{/if}
  {/if}
</div>

<style>
  /* Pinned to the top of whatever scrolls the diff (the PR pane on desktop,
     the diff itself on a phone), so commits / viewed / search / view toggles
     stay at hand on a long PR. `flex: none`: in the phone's flex-column
     scroller a shrinkable toolbar collapsed to one row and its wrapped
     search row slid under the first file. */
  .pr-toolbar {
    display: flex;
    align-items: center;
    gap: 6px 8px;
    min-height: 30px;
    flex: none;
    position: sticky;
    top: 0;
    z-index: var(--z-sticky);
    background: var(--surface);
  }
  .pr-reading {
    display: flex;
    align-items: center;
    gap: 6px;
    inline-size: 100%;
    min-inline-size: 0;
    flex: none;
    font-size: var(--fs-s);
  }
  .pr-reading bdi { font-weight: 600; flex: 1; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .pr-reading span { color: var(--text-dim); }
  .pr-reading button { min-block-size: 44px; min-inline-size: 44px; flex: none; }
  .pt-stats {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .pt-dot {
    opacity: 0.6;
  }
  .pt-hidden {
    color: var(--warning);
  }
  .pt-add {
    color: var(--success);
    font-weight: 600;
  }
  .pt-del {
    color: var(--danger);
    font-weight: 600;
  }
  .pt-note {
    color: var(--text-dim);
  }
  .pt-searchnote {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .pt-link {
    padding: 0;
    border: none;
    background: none;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    text-decoration: underline;
  }
  .pt-search-wrap {
    position: relative;
    display: flex;
    align-items: center;
  }
  .toolbar-search {
    font-size: var(--fs-xs);
    height: 26px;
    padding-block: 0;
    padding-inline: 8px 28px;
    width: 200px;
  }
  .pt-match {
    order: -1;
    margin-inline-end: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    pointer-events: none;
    white-space: nowrap;
  }
  .pt-search-clear {
    position: absolute;
    inset-inline-end: 4px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 24px;
    height: 24px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    padding: 0;
  }
  .pt-search-clear:hover {
    background: var(--hover);
    color: var(--text);
  }
  .pt-ai-toggle {
    border-radius: 999px;
    gap: 4px;
    white-space: nowrap;
  }
  .pt-ai-toggle[aria-pressed='true'] {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--accent-text);
  }
  .pt-icons {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  .pt-seg {
    margin-inline: 2px;
  }
  .pt-seg > button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }
  .pt-tog[aria-pressed='true'] {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .pt-tog:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }

  /* The PR between two sidebars can be narrower than a tablet. Let
     search and view controls share a line below the scope and counts. */
  @container (max-width: 780px) {
    .pr-toolbar { flex-wrap: wrap; padding: 6px 10px; }
    .pt-stats { flex: 1 1 60%; white-space: normal; font-size: var(--fs-s); }
    .pt-search-wrap { flex: 1 1 180px; min-width: 0; }
    .toolbar-search { min-width: 0; width: 100%; font-size: var(--fs-s); height: 30px; }
    .pt-match { display: none; }
    .pt-note, .pt-searchnote { white-space: normal; }
  }

  @media (max-width: 1024px) {
    .pr-toolbar {
      flex-wrap: wrap;
    }
    .pt-stats {
      flex-wrap: wrap;
      white-space: normal;
      font-size: var(--fs-s);
    }
    .pt-match { display: none; } /* The stats row already shows matches. */
    .pt-search-wrap {
      flex: 1;
      min-width: 120px;
    }
    .toolbar-search {
      font-size: var(--fs-m);
      height: 32px;
      width: 100%;
    }
    .pt-tog {
      width: 36px;
      height: 36px;
    }
    .pt-searchnote {
      font-size: var(--fs-s);
      white-space: normal;
    }
    .pt-link {
      min-height: 36px;
    }
  }
  /* A phone in landscape (~380 px tall, most of it app and PR chrome): ONE
     pinned row, so the code keeps the height. The stepper sits inline (its
     counter keeps "12 / 54"; the file name shows in the file header), and
     the counts row gives way — the PR header carries files and +/−, the
     stepper the position, the picker the Viewed marks. */
  @media (max-width: 1024px) and (max-height: 500px) {
    .pr-toolbar {
      gap: 4px;
      min-height: 0;
    }
    .pt-stats {
      display: none;
    }
    .pt-search-wrap {
      flex: 1 1 0;
      min-width: 64px;
    }
    .toolbar-search {
      height: 36px;
    }
    .pt-icons {
      gap: 0;
    }
  }
</style>
