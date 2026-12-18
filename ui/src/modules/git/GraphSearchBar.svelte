<script lang="ts">
  import { formatDate } from '../../lib/intlCache';
  import { createRafCoalescer } from '../../lib/rafCoalesce';
  // Commit search above the graph. ⌘/Ctrl+F focuses the box; typing runs
  // `log --all --grep=<q>` (or `--author`, a path, `-S`) on the daemon after a 250 ms
  // debounce, and clicking a hit asks the graph to select that commit through
  // `gitBridge` (no prop path from here into GraphView).
  //
  // The search is SERVER-backed rather than a filter of the rows the graph
  // happens to have loaded: the daemon is local, `--fixed-strings` matching is
  // cheap, and it finds commits outside the loaded page — "search all history"
  // with no second mode to toggle.
  import type { CommitInfo } from '../../lib/api/types';
  import { api, isAbortError } from '../../lib/api/client';
  import { loadErrorText } from '../../lib/loadError';
  import { gitBridge } from '../../lib/diff/gitBridge.svelte';
  import { keyContext } from '../../lib/keys';
  import { ui } from '../../lib/stores/ui.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';

  interface Props {
    repoId: string;
    /** History scope (G-160): every branch, or only the checked-out one. */
    scope?: 'all' | 'head';
    onscope?: (scope: 'all' | 'head') => void;
  }
  let { repoId, scope = 'all', onscope }: Props = $props();

  let q = $state('');
  /** What the term matches: the message, the AUTHOR, a changed PATH, or
   *  code a commit added or removed (`-S`, G-336). */
  type Mode = 'grep' | 'author' | 'path' | 'pickaxe';
  let mode = $state<Mode>('grep');
  const MODE_TEXT: Record<Mode, string> = { grep: 'commit messages', author: 'commits by author', path: 'commits by changed path', pickaxe: 'code added or removed' };
  let results = $state.raw<CommitInfo[]>([]);
  let nextOffset = 0;
  let savedScroll = 0;
  /** The last page came back full: older matches exist (no 200-hit stop). */
  let moreHits = $state(false);
  let loadingMoreHits = $state(false);
  let searching = $state(false);
  /** The query `results` belong to ('' = no active search). */
  let ran = $state('');
  /** Which mode produced `results`. */
  let ranMode = $state<Mode>('grep');
  /** Inline error when the last search failed (offers Retry instead of 0 matches). */
  let searchError = $state<string | null>(null);
  /** Keyboard-highlighted result SHA (↑/↓ navigation). */
  let activeSha = $state<string | null>(null);
  let listOpen = $state(false);
  const listId = $props.id();
  let rootEl = $state<HTMLDivElement | null>(null);
  let listEl = $state<HTMLDivElement | null>(null);
  /** Result-list height cap: the room under the bar in the window (not a fixed
   *  50vh), re-measured when open or resized. */
  let listMaxH = $state(320);
  function measureListMaxH(): void {
    if (!rootEl) return;
    const vv = window.visualViewport;
    const bottom = vv ? vv.offsetTop + vv.height : window.innerHeight;
    const next = Math.max(0, Math.min(480, Math.floor(bottom - rootEl.getBoundingClientRect().bottom - 12)));
    if (next !== listMaxH) listMaxH = next;
  }
  $effect(() => {
    if (!listOpen || !rootEl) return;
    const root = rootEl;
    const outside = (event: PointerEvent) => {
      if (!event.composedPath().includes(root)) hideResults();
    };
    const scheduleMeasure = createRafCoalescer(measureListMaxH);
    const observer = new ResizeObserver(scheduleMeasure);
    observer.observe(root);
    measureListMaxH();
    const vv = window.visualViewport;
    vv?.addEventListener('resize', scheduleMeasure);
    vv?.addEventListener('scroll', scheduleMeasure);
    window.addEventListener('resize', scheduleMeasure);
    window.addEventListener('pointerdown', outside, true);
    return () => {
      scheduleMeasure.cancel();
      observer.disconnect();
      vv?.removeEventListener('resize', scheduleMeasure);
      vv?.removeEventListener('scroll', scheduleMeasure);
      window.removeEventListener('resize', scheduleMeasure);
      window.removeEventListener('pointerdown', outside, true);
    };
  });
  const activeIndex = $derived(activeSha ? results.findIndex((c) => c.sha === activeSha) : -1);
  let inputEl = $state<HTMLInputElement | null>(null);
  let timer: ReturnType<typeof setTimeout> | null = null;
  let inflight: AbortController | null = null;

  const queryComplete = $derived(
    !searching && !searchError && ran !== '' && ran === q.trim() && ranMode === mode,
  );

  // Re-running a repo switch must not leave another repo's hits on screen.
  $effect(() => {
    void repoId;
    return () => clear();
  });

  // Coordinate ⌘F through `keyContext.pageFind` so `routeFind` focuses commit
  // search cleanly instead of popping `FindInPage` over it.
  $effect(() => {
    const claim = (): boolean => {
      if (ui.overlayOpen || !inputEl || inputEl.getClientRects().length === 0) return false;
      inputEl.focus();
      inputEl.select();
      showResults();
      return true;
    };
    keyContext.pageFind = claim;
    return () => {
      if (keyContext.pageFind === claim) keyContext.pageFind = null;
    };
  });

  function hideResults(): void {
    if (listEl) savedScroll = listEl.scrollTop;
    listOpen = false;
  }

  function showResults(): void {
    if (results.length || searching) listOpen = true;
  }

  $effect(() => {
    if (listEl && savedScroll) listEl.scrollTop = savedScroll;
  });

  function cancelPending(): void {
    if (timer) clearTimeout(timer);
    timer = null;
    inflight?.abort();
    inflight = null;
    loadingMoreHits = false;
  }

  function clear(): void {
    cancelPending();
    savedScroll = 0;
    q = '';
    ran = '';
    searchError = null;
    activeSha = null;
    results = [];
    searching = false;
    listOpen = false;
  }

  function schedule(): void {
    const term = q.trim();
    if (!term) return clear();
    cancelPending();
    searchError = null;
    searching = true;
    listOpen = true;
    timer = setTimeout(() => void run(term), 250);
  }

  async function run(term: string): Promise<void> {
    cancelPending();
    const ac = new AbortController();
    inflight = ac;
    const field = mode;
    searching = true;
    searchError = null;
    try {
      const rows = await api.get<CommitInfo[]>(
        searchUrl(field, term, 0),
        ac.signal,
      );
      if (ac !== inflight) return; // a newer query already won
      savedScroll = 0;
      if (listEl) listEl.scrollTop = 0;
      results = rows;
      nextOffset = rows.length;
      moreHits = rows.length >= PAGE_HITS;
      ran = term;
      ranMode = field;
      searchError = null;
      activeSha = rows[0]?.sha ?? null;
    } catch (e) {
      if (ac !== inflight || isAbortError(e)) return;
      results = [];
      ran = term;
      ranMode = field;
      activeSha = null;
      searchError = loadErrorText(e);
    } finally {
      if (ac === inflight) {
        searching = false;
        inflight = null;
      }
    }
  }

  const PAGE_HITS = 200;
  const searchUrl = (field: string, term: string, skip: number): string =>
    `/repos/${repoId}/log?all=${scope !== 'head'}&limit=${PAGE_HITS}&skip=${skip}&${field}=${encodeURIComponent(term)}`;

  /** A pasted commit sha (7–64 hex) jumps straight to that commit (G-335). */
  const SHA_RE = /^[0-9a-f]{7,64}$/i;

  /** The next 200 matches of the settled query, appended. */
  async function loadMoreHits(): Promise<void> {
    if (!queryComplete || !moreHits || loadingMoreHits) return;
    const ac = new AbortController();
    inflight = ac;
    loadingMoreHits = true;
    try {
      const rows = await api.get<CommitInfo[]>(searchUrl(ranMode, ran, nextOffset), ac.signal);
      if (ac !== inflight) return;
      // A ref can move between pages. Advance by raw rows, including overlaps.
      nextOffset += rows.length;
      const seen = new Set(results.map((c) => c.sha));
      results = results.concat(rows.filter((c) => !seen.has(c.sha)));
      moreHits = rows.length >= PAGE_HITS;
    } catch (e) {
      if (ac === inflight && !isAbortError(e)) searchError = loadErrorText(e);
    } finally {
      if (ac === inflight) {
        loadingMoreHits = false;
        inflight = null;
      }
    }
  }

  function pick(c: CommitInfo): void {
    // Gate pointer/keyboard activation on a settled query so clicking a stale
    // row while the next search is debouncing/in-flight never jumps to it.
    if (!queryComplete) return;
    activeSha = c.sha;
    inputEl?.focus({ preventScroll: true });
    hideResults();
    gitBridge.focusCommit(repoId, c.sha);
  }

  function moveActive(delta: 1 | -1): void {
    if (!queryComplete || !results.length) return;
    listOpen = true;
    const idx = activeSha ? results.findIndex((c) => c.sha === activeSha) : -1;
    const nextIdx = idx < 0
      ? (delta > 0 ? 0 : results.length - 1)
      : (idx + delta + results.length) % results.length;
    const next = results[nextIdx];
    activeSha = next.sha;
    queueMicrotask(() => {
      listEl?.querySelector<HTMLElement>(`[data-gsb-sha="${CSS.escape(next.sha)}"]`)?.scrollIntoView({ block: 'nearest' });
    });
  }

  function onInputKeydown(e: KeyboardEvent): void {
    if (e.isComposing) return;
    if (e.key === 'Escape') {
      e.stopPropagation();
      if (listOpen && results.length > 0) hideResults();
      else clear();
    } else if (e.key === 'ArrowDown') {
      if (results.length > 0) {
        e.preventDefault();
        moveActive(1);
      }
    } else if (e.key === 'ArrowUp') {
      if (results.length > 0) {
        e.preventDefault();
        moveActive(-1);
      }
    } else if (e.key === 'Enter') {
      const term = q.trim();
      if (!term) return;
      if (mode === 'grep' && SHA_RE.test(term)) {
        e.preventDefault();
        clear();
        gitBridge.focusCommit(repoId, term.toLowerCase());
      } else if (queryComplete && results.length > 0) {
        e.preventDefault();
        const target = (activeSha ? results.find((c) => c.sha === activeSha) : null) ?? results[0];
        if (target) pick(target);
      } else if (timer !== null) {
        // Flush pending debounce immediately rather than jumping to stale results.
        e.preventDefault();
        void run(term);
      }
    }
  }

  function short(date: string): string {
    const d = new Date(date);
    return Number.isNaN(d.getTime()) ? '' : formatDate(d);
  }
</script>

<div class="gsb" bind:this={rootEl}>
  <div class="gsb-row">
    <div class="gsb-box">
      <Icon name="search" size={12} />
      <input dir="auto"
        class="gsb-input"
        bind:this={inputEl}
        bind:value={q}
        oninput={schedule}
        onkeydown={onInputKeydown}
        onfocus={showResults}
        onclick={showResults}
        role="combobox"
        aria-autocomplete="list"
        aria-expanded={listOpen && results.length > 0}
        aria-controls={listId}
        aria-activedescendant={listOpen && activeIndex >= 0 ? `${listId}-opt-${activeIndex}` : undefined}
        placeholder={mode === 'grep' ? 'Search or paste SHA' : `Search ${MODE_TEXT[mode]}`}
        aria-label={`Search ${MODE_TEXT[mode]}`}
        spellcheck="false"
      />
      <select
        class="gsb-mode"
        aria-label="Search by"
        title={`Search ${MODE_TEXT[mode]}`}
        value={mode}
        onchange={(e) => {
          mode = e.currentTarget.value as Mode;
          if (q.trim()) schedule();
        }}
      >
        <option value="grep">Message</option>
        <option value="author">Author</option>
        <option value="path">Path</option>
        <option value="pickaxe">Code</option>
      </select>
    </div>

    {#if onscope}
      <select
        class="gsb-scope"
        aria-label="History scope"
        title="Which history the graph and search show"
        value={scope}
        onchange={(e) => {
          onscope((e.currentTarget as HTMLSelectElement).value === 'head' ? 'head' : 'all');
          if (q.trim()) schedule();
        }}
      >
        <option value="all">All branches</option>
        <option value="head">Current branch</option>
      </select>
    {/if}

    {#if ran || searching}
      <div class="gsb-banner" class:error={!!searchError}>
        {#if searching}
          Searching…
        {:else if searchError}
          <span title={searchError}>Search failed</span>
          <button type="button" class="gsb-link" onclick={() => void run(q.trim() || ran)}>Retry</button><!-- ui-guards: allow -->
        {:else}
          <!-- A search reads 200 hits a page: a full page says "N+" and
               offers the next page instead of implying those are ALL. -->
          <Badge><span class="num">{moreHits ? `${results.length}+ matches` : `${results.length} match${results.length === 1 ? '' : 'es'}`}</span></Badge>
          <span class="gsb-query" title={ran}>for "{ran}"</span>
          {#if moreHits}
            <button type="button" class="gsb-link" disabled={loadingMoreHits} onclick={() => void loadMoreHits()}>{loadingMoreHits ? 'Loading…' : 'Load more'}</button><!-- ui-guards: allow -->
          {/if}
        {/if}
        <button type="button" class="gsb-link" onclick={() => { clear(); inputEl?.focus(); }}>Clear</button>
      </div>
    {/if}
  </div>

  {#if listOpen && results.length > 0}
    <!-- Anchored to the input (not free coordinates) and height-capped, so a
         200-row result set stays scrollable inside the viewport. -->
    <div id={listId} class="gsb-results" class:stale={!queryComplete} bind:this={listEl} style="max-height:{listMaxH}px" role="listbox" aria-label="Matching commits">
      {#each results as c, i (c.sha)}
        {@const isActive = activeSha === c.sha}
          <button
            type="button" tabindex="-1"
            id={`${listId}-opt-${i}`} role="option" aria-selected={isActive}
            class="gsb-result"
            class:active={isActive}
            disabled={!queryComplete}
            data-gsb-sha={c.sha}
            onmouseenter={() => { if (queryComplete) activeSha = c.sha; }}
            onclick={() => pick(c)}
          >
            <span class="mono gsb-sha">{c.short_sha}</span>
            <span class="gsb-subject" title={c.subject}>{c.subject}</span>
            <span class="gsb-author">{c.author}</span>
            <span class="gsb-date">{short(c.date)}</span>
          </button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .gsb {
    position: relative;
    z-index: var(--z-sticky); /* the results dropdown stays above the graph pane below */
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
  }
  .gsb-row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .gsb-box {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: 1;
    min-width: min(100%, 210px);
    min-block-size: 30px;
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .gsb-box:focus-within {
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  .gsb-input::placeholder { color: var(--text-dim); opacity: 1; }
  .gsb-input {
    flex: 1;
    min-width: 80px;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    padding: 2px 0;
    outline: none;
  }
  .gsb-scope {
    min-block-size: 30px;
    font-size: var(--fs-s);
    padding: 2px 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .gsb-mode {
    flex: none;
    border: none;
    border-inline-start: 1px solid var(--separator);
    color: var(--text);
    background: transparent;
    font-size: var(--fs-s);
  }
  .gsb-banner {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
    max-inline-size: 100%;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .gsb-query { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .gsb-banner.error {
    color: var(--danger);
  }
  .gsb-link {
    border: none;
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-xs);
    cursor: pointer;
    padding: 0;
  }
  .gsb-results {
    position: absolute;
    top: calc(100% - 4px);
    inset-inline: 10px;
    max-width: 640px;
    margin: 0;
    padding: 4px;
    list-style: none;
    overflow-y: auto;
    background: var(--surface);
    border: 1px solid var(--glass-border);
    border-radius: var(--radius-l);
    box-shadow: var(--glass-shadow);
  }
  .gsb-results.stale {
    opacity: 0.6;
  }
  .gsb-result:disabled {
    cursor: default;
  }
  .gsb-result {
    display: grid;
    grid-template-columns: 68px minmax(0, 1fr) minmax(0, 22%) auto;
    min-block-size: 36px;
    gap: 8px;
    align-items: center;
    width: 100%;
    padding: 4px 6px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .gsb-result:hover,
  .gsb-result.active {
    background: var(--hover);
  }
  .gsb-result.active {
    background: var(--accent-soft);
    color: var(--accent-text);
    outline: 1px solid var(--accent-line);
  }
  .gsb-sha {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .gsb-subject {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .gsb-author { max-inline-size: 18ch; overflow: hidden; text-overflow: ellipsis; }
  .gsb-author,
  .gsb-date {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    white-space: nowrap;
  }
  @media (pointer: coarse) {
    .gsb-input { font-size: 16px; /* ui-guards: allow — avoid focus zoom on iOS */ }
    .gsb-mode, .gsb-scope, .gsb-link, .gsb-result { min-block-size: 44px; }
    .gsb-link { min-inline-size: 44px; }
  }
  @container graph (max-width: 560px) {
    .gsb-row { gap: var(--sp-2); }
    .gsb-result { grid-template-columns: 66px minmax(0, 1fr); gap: var(--sp-1) var(--sp-2); padding: 6px; }
    .gsb-subject { grid-column: 1 / -1; grid-row: 1; font-weight: 550; white-space: normal; overflow-wrap: anywhere; }
    .gsb-author { max-inline-size: 100%; }
    .gsb-date { display: none; }
  }
</style>
