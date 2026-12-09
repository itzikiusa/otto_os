<script lang="ts">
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
  const byAuthor = $derived(mode === 'author');
  const MODE_TEXT: Record<Mode, string> = { grep: 'commit messages', author: 'commits by author', path: 'commits by changed path', pickaxe: 'code added or removed' };
  let results = $state<CommitInfo[]>([]);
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
  let listEl = $state<HTMLUListElement | null>(null);
  /** Result-list height cap: the room under the bar in the window (not a fixed
   *  50vh), re-measured when open or resized. */
  let listMaxH = $state(320);
  function measureListMaxH(): void {
    if (!rootEl) return;
    listMaxH = Math.max(120, Math.min(480, window.innerHeight - rootEl.getBoundingClientRect().bottom - 12));
  }
  $effect(() => {
    if (!listOpen || !rootEl) return;
    void results.length;
    void searching;
    measureListMaxH();
    window.addEventListener('resize', measureListMaxH);
    return () => window.removeEventListener('resize', measureListMaxH);
  });
  const activeIndex = $derived(activeSha ? results.findIndex((c) => c.sha === activeSha) : -1);
  let inputEl: HTMLInputElement | null = null;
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
      return true;
    };
    keyContext.pageFind = claim;
    return () => {
      if (keyContext.pageFind === claim) keyContext.pageFind = null;
    };
  });

  function clear(): void {
    if (timer) clearTimeout(timer);
    timer = null;
    inflight?.abort();
    inflight = null;
    q = '';
    ran = '';
    searchError = null;
    activeSha = null;
    results = [];
    searching = false;
    listOpen = false;
  }

  function schedule(): void {
    if (timer) clearTimeout(timer);
    const term = q.trim();
    searchError = null;
    if (!term) {
      inflight?.abort();
      inflight = null;
      results = [];
      ran = '';
      activeSha = null;
      searching = false;
      listOpen = false;
      return;
    }
    searching = true;
    listOpen = true;
    timer = setTimeout(() => void run(term), 250);
  }

  async function run(term: string): Promise<void> {
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
    inflight?.abort();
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
      results = rows;
      moreHits = rows.length >= PAGE_HITS;
      ran = term;
      ranMode = field;
      searchError = null;
      activeSha = rows[0]?.sha ?? null;
    } catch (e) {
      if (isAbortError(e)) return;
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
    if (!queryComplete || loadingMoreHits) return;
    const term = ran;
    const field = ranMode;
    loadingMoreHits = true;
    try {
      const rows = await api.get<CommitInfo[]>(searchUrl(field, term, results.length));
      if (term !== ran) return;
      const seen = new Set(results.map((c) => c.sha));
      results = results.concat(rows.filter((c) => !seen.has(c.sha)));
      moreHits = rows.length >= PAGE_HITS;
    } catch (e) {
      searchError = loadErrorText(e);
    } finally {
      loadingMoreHits = false;
    }
  }

  function toggleAuthor(): void {
    toggleMode('author');
  }
  function toggleMode(m: Mode): void {
    mode = mode === m ? 'grep' : m;
    if (q.trim()) schedule();
  }

  function pick(c: CommitInfo): void {
    // Gate pointer/keyboard activation on a settled query so clicking a stale
    // row while the next search is debouncing/in-flight never jumps to it.
    if (!queryComplete) return;
    activeSha = c.sha;
    listOpen = false;
    gitBridge.focusCommit(repoId, c.sha);
  }

  function moveActive(delta: 1 | -1): void {
    if (results.length === 0) return;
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
    if (e.key === 'Escape') {
      e.stopPropagation();
      if (listOpen && results.length > 0) listOpen = false;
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
        listOpen = false;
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
    return Number.isNaN(d.getTime()) ? '' : d.toLocaleDateString();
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
        onfocus={() => (listOpen = results.length > 0)}
        role="combobox"
        aria-autocomplete="list"
        aria-expanded={listOpen && results.length > 0}
        aria-controls={listId}
        aria-activedescendant={listOpen && activeIndex >= 0 ? `${listId}-opt-${activeIndex}` : undefined}
        placeholder={mode === 'grep' ? 'Search messages, or paste a SHA — ⌘F' : `Search ${MODE_TEXT[mode]} — ⌘F`}
        aria-label={`Search ${MODE_TEXT[mode]}`}
        spellcheck="false"
      />
      <button
        class="chip gsb-author-toggle"
        aria-pressed={byAuthor}
        onclick={toggleAuthor}
        title={byAuthor ? 'Matching the author — click to search commit messages instead' : 'Match the author instead of the commit message'}
      >
        Author
      </button>
      <button class="chip gsb-author-toggle" aria-pressed={mode === 'path'} onclick={() => toggleMode('path')} title="Match commits that changed this path (a file or a folder)">Path</button>
      <button class="chip gsb-author-toggle" aria-pressed={mode === 'pickaxe'} onclick={() => toggleMode('pickaxe')} title="Match commits that added or removed this exact text">Code</button>
      {#if q}
        <button class="gsb-x" onclick={clear} aria-label="Clear search" title="Clear search">
          <Icon name="x" size={12} />
        </button>
      {/if}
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
        <button type="button" class="gsb-link" onclick={clear}>Clear</button>
      </div>
    {/if}
  </div>

  {#if listOpen && results.length > 0}
    <!-- Anchored to the input (not free coordinates) and height-capped, so a
         200-row result set stays scrollable inside the viewport. -->
    <ul id={listId} class="gsb-results" class:stale={!queryComplete} bind:this={listEl} style="max-height:{listMaxH}px" role="listbox" aria-label="Matching commits">
      {#each results as c, i (c.sha)}
        {@const isActive = activeSha === c.sha}
        <li id={`${listId}-opt-${i}`} role="option" aria-selected={isActive}>
          <button
            type="button"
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
        </li>
      {/each}
    </ul>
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
    min-width: min(100%, 300px); /* room for the input beside Author · Path · Code */
    max-width: 460px;
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .gsb-box:focus-within {
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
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
    font-size: var(--fs-xs);
    padding: 2px 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .gsb-x {
    border: none;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    display: inline-flex;
    padding: 1px;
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
    grid-template-columns: 72px 1fr auto auto;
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
  .gsb-author,
  .gsb-date {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    white-space: nowrap;
  }
  @media (pointer: coarse) {
    .gsb-author-toggle { min-block-size: var(--hit-min); }
  }
  @media (max-width: 640px) {
    .gsb-result {
      grid-template-columns: 60px 1fr;
    }
    .gsb-author,
    .gsb-date {
      display: none;
    }
  }
</style>
