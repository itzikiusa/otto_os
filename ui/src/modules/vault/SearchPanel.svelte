<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Find results kept as a list — a ListPane (design.md §3): the query is its
  // search row, the predicate chips its filter row, hits its rows. FTS5 with
  // `tag:` / `path:` / `type:` operators; snippets come highlighted with ‹›
  // markers from bm25.
  import { onDestroy, tick } from 'svelte';
  import type { Snippet } from 'svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import type { IconName } from '../../lib/components/Icon.svelte';
  import type { VaultSearchHit } from '../../lib/api/types';
  import { vault } from './vault.svelte';
  import { extractSearchMatchText } from './vaultNavigation';
  import { clearRecentSearches, loadRecentSearches, recordRecentSearch } from './recentSearches';
  import SearchFilters from './SearchFilters.svelte';
  import { renderSnippet } from './searchSnippet';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { plural } from '../../lib/plural';
  import { searchIndexNotice } from './searchIndex';

  interface Props {
    views: Snippet;
    primary?: { icon: IconName; label: string; onclick: () => void };
    /** A hit was opened (a phone pushes it). */
    onpick: () => void;
  }
  let { views, primary, onpick }: Props = $props();

  let input = $state<HTMLInputElement | undefined>();
  let selIdx = $state(-1);
  let debounceTimer: ReturnType<typeof setTimeout> | null = null;
  let searchCtl: AbortController | null = null;
  // While the full-text index rebuilds, results come from the indexed part:
  // say so, and search again once it completes so the list is whole.
  const partial = $derived(vault.status?.search_index ?? null);
  let wasPartial = false;
  $effect(() => {
    const now = !!partial;
    if (wasPartial && !now && vault.searchedQuery && !vault.searching) runSearchNow();
    wasPartial = now;
  });

  $effect(() => {
    void vault.searchFocusSeq;
    if (vault.leftMode === 'search') {
      const raf = requestAnimationFrame(() => {
        input?.focus();
        input?.select();
      });
      return () => cancelAnimationFrame(raf);
    }
  });

  $effect(() => {
    void vault.searchHits;
    selIdx = vault.searchHits.length > 0 ? 0 : -1;
  });

  onDestroy(() => {
    if (debounceTimer) clearTimeout(debounceTimer);
    searchCtl?.abort();
  });

  let recentSearches = $state<string[]>(loadRecentSearches());

  function runSearchNow(record = false): void {
    if (debounceTimer) { clearTimeout(debounceTimer); debounceTimer = null; }
    searchCtl?.abort();
    searchCtl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    if (record) recentSearches = recordRecentSearch(recentSearches, vault.searchQuery);
    void vault.runSearch(searchCtl?.signal);
  }

  function scheduleSearch(delayMs = 200): void {
    if (debounceTimer) clearTimeout(debounceTimer);
    if (!vault.searchQuery.trim()) {
      runSearchNow(false);
      return;
    }
    debounceTimer = setTimeout(() => runSearchNow(false), delayMs);
  }

  function openHit(h: VaultSearchHit, newTab = false): void {
    if (resultsStale) return;
    const q = vault.searchedQuery || vault.searchQuery;
    recentSearches = recordRecentSearch(recentSearches, q);
    const matchText = extractSearchMatchText(h.snippet, q);
    onpick();
    void vault.open(h.path, { newTab, matchText: matchText || undefined });
  }

  function onInputKeydown(e: KeyboardEvent): void {
    const count = vault.searchHits.length;
    if (e.key === 'ArrowDown' && count > 0) {
      e.preventDefault();
      selIdx = selIdx < 0 ? 0 : (selIdx + 1) % count;
      document.getElementById(`vsearch-hit-${selIdx}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'ArrowUp' && count > 0) {
      e.preventDefault();
      selIdx = selIdx <= 0 ? count - 1 : selIdx - 1;
      document.getElementById(`vsearch-hit-${selIdx}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Escape' && vault.searchQuery) {
      e.preventDefault();
      vault.searchQuery = '';
      runSearchNow(false);
    } else if (e.key === 'Enter' && !isImeComposing(e)) {
      e.preventDefault();
      const trimmed = vault.searchQuery.trim();
      if (trimmed && trimmed === vault.searchedQuery && selIdx >= 0 && selIdx < count) {
        openHit(vault.searchHits[selIdx], Boolean(e.metaKey || e.ctrlKey));
      } else {
        runSearchNow(true);
      }
    }
  }

  /** A filter chip rewrote the query: run it, or let the person finish it. */
  async function applyFilter(query: string, caret?: number): Promise<void> {
    vault.searchQuery = query;
    if (caret === undefined) return runSearchNow();
    await tick();
    input?.focus();
    input?.setSelectionRange?.(caret, caret);
  }

  const hitsVisible = $derived(!vault.searchError && vault.searchHits.length > 0 && Boolean(vault.searchQuery.trim()));
  const resultsStale = $derived(vault.searching || (Boolean(vault.searchQuery.trim()) && vault.searchQuery.trim() !== vault.searchedQuery));
  const summary = $derived(resultsStale ? 'Updating results…' : vault.searchHasMore
    ? `Showing the first ${vault.searchHits.length} matching notes`
    : plural(vault.searchHits.length, 'matching note'));
</script>

<ListPane {views} {primary} testid="vault-search">
  {#snippet searchRow()}
    <input dir="auto"
      class="input"
      bind:this={input}
      bind:value={vault.searchQuery}
      type="search"
      role="combobox"
      aria-autocomplete="list"
      aria-controls="vsearch-list"
      aria-expanded={hitsVisible}
      placeholder="Search… (status: stale:true orphan:true tag:)"
      aria-label="Search this vault"
      title="Full-text search. Operators: status:, type:, tag:, path:, stale:true, orphan:true, links-to:."
      aria-activedescendant={hitsVisible && selIdx >= 0 && selIdx < vault.searchHits.length ? `vsearch-hit-${selIdx}` : undefined}
      oninput={() => scheduleSearch(200)}
      onkeydown={onInputKeydown}
    />
  {/snippet}
  {#snippet filterRow()}
    <SearchFilters query={vault.searchQuery} onchange={(q, caret) => void applyFilter(q, caret)} />
  {/snippet}
  <div role="tabpanel" id="vault-left-panel-search" aria-labelledby="vault-left-tab-search">
  <span class="sr-only" role="status">{hitsVisible ? summary : ''}</span>
  {#if vault.searching && vault.searchHits.length === 0}
    <div class="dim">Searching…</div>
  {:else if vault.searchError}
    <LoadState variant="compact" what="search results" error={vault.searchError} empty onretry={runSearchNow} />
  {:else if !vault.searching && vault.searchQuery.trim() && vault.searchQuery.trim() === vault.searchedQuery && vault.searchHits.length === 0}
    <div class="dim">No notes match “{vault.searchQuery.trim()}”.</div>
  {/if}
  {#if partial && vault.searchedQuery && !vault.searchError}
    <div class="partial" use:announceShown={searchIndexNotice(partial)}><Icon name="info" size={12} /> {searchIndexNotice(partial)}</div>
  {/if}
  {#if !vault.searchQuery.trim() && recentSearches.length > 0}
    <div class="recent-wrap">
      <div class="recent-head">
        <span>Recent searches</span>
        <button type="button" class="recent-clear" onclick={() => (recentSearches = clearRecentSearches())}>Clear</button>
      </div>
      <div class="recent-list">
        {#each recentSearches as rq (rq)}
          <button type="button" class="recent-action" onclick={() => { vault.searchQuery = rq; runSearchNow(); }}><Badge label={rq} title={rq} /></button>
        {/each}
      </div>
    </div>
  {/if}
  {#if hitsVisible}
    <div class="match-summary">{summary}</div>
    <div id="vsearch-list" role="listbox" aria-label="Matching notes" aria-busy={resultsStale} class="hits-wrap" class:refreshing={resultsStale}>
    {#each vault.searchHits as h, idx (h.path)}
      {@const open = vault.centerMode === 'note' && vault.notePath === h.path}
      <div class="side-row two-line" role="presentation" class:selected={open} class:kbd-sel={idx === selIdx}>
        <button
          id="vsearch-hit-{idx}"
          type="button"
          role="option"
          aria-selected={idx === selIdx}
          aria-disabled={resultsStale}
          class="side-row-main hit"
          class:reserved={h.reserved}
          data-side-row
          aria-current={open ? 'true' : undefined}
          onmouseenter={() => { if (!resultsStale) selIdx = idx; }}
          onclick={(e) => openHit(h, Boolean(e.metaKey || e.ctrlKey))}
          onauxclick={(e) => {
            if (e.button === 1) { e.preventDefault(); openHit(h, true); }
          }}
        >
          <span class="side-row-text">
            <span class="side-row-title t" dir="auto">{h.title}</span>
            <span class="side-row-meta" title={h.path}>{h.path}</span>
            {#if h.snippet}
              <span class="s">{@html renderSnippet(h.snippet)}</span>
            {/if}
          </span>
        </button>
      </div>
    {/each}
    {#if vault.searchHasMore && !resultsStale}
      <div class="dim cap-note">Narrow with status:, type:, tag:, path:, stale:true, orphan:true, or links-to:.</div>
    {/if}
    </div>
  {/if}
  </div>
</ListPane>

<style>
  .partial {
    display: flex;
    gap: 6px;
    align-items: flex-start;
    margin-block: 6px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    color: var(--text);
    font-size: var(--fs-xs);
    line-height: 1.4;
  }
  .partial :global(svg) {
    flex: none;
    margin-block-start: 2px;
    color: var(--info);
  }
  .recent-action { min-inline-size: 0; padding: 0; border: 0; background: none; cursor: pointer; }
  .recent-action:hover { filter: brightness(1.08); }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
    padding-block: 4px;
    padding-inline: 8px;
  }
  .recent-wrap { padding: 6px 8px; }
  .recent-head { display: flex; align-items: center; justify-content: space-between; font-size: var(--fs-xs); color: var(--text-dim); margin-bottom: 6px; }
  .recent-clear { border: none; background: none; color: var(--accent-text); font: inherit; font-size: var(--fs-xs); cursor: pointer; padding: 0; }
  .recent-list { display: flex; flex-wrap: wrap; gap: 4px; }
  .match-summary { font-size: var(--fs-xs); color: var(--text-dim); padding: 2px 8px 4px; }
  .cap-note {
    font-size: var(--fs-xs);
    padding: 6px 8px;
  }
  .hit.reserved .t {
    color: var(--text-dim);
    font-style: italic;
  }
  .s {
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: normal;
  }
  .hits-wrap.refreshing {
    opacity: 0.6;
    pointer-events: none;
  }
  .kbd-sel {
    outline: 1px solid var(--accent-line);
    outline-offset: -1px;
  }
  .s :global(mark) {
    background: var(--accent-line);
    color: var(--text);
    border-radius: var(--radius-s);
    padding: 0 1px;
  }
</style>
