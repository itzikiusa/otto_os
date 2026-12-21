<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { safeJsonParse } from '../../lib/safeJson';
  // The Vault's Search view — a ListPane (design.md §3): the query is its
  // search row, the predicate chips its filter row, hits its rows. FTS5 with
  // `tag:` / `path:` / `type:` operators; snippets come highlighted with ‹›
  // markers from bm25.
  import { onDestroy } from 'svelte';
  import type { Snippet } from 'svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import type { IconName } from '../../lib/components/Icon.svelte';
  import type { VaultSearchHit } from '../../lib/api/types';
  import { vault } from './vault.svelte';
  import { extractSearchMatchText, wrapExactPhraseQuery } from './vaultNavigation';
  import { escapeHtml } from '../../lib/html';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  import { plural } from '../../lib/plural';
  import { searchIndexNotice } from './searchIndex';
  import { p5VaultApi, type ApiKnowledgeHit } from './p5Api';
  import { loadErrorText } from '../../lib/loadError';
  import {
    AUDIT_PREDICATES,
    PREFIX_OPERATORS,
    activePredicates,
    clearPredicates,
    hasPredicate,
    insertOperatorPrefix,
    togglePredicate,
  } from './searchPredicates';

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
  // OT-31.26 — Optional unified cross-source search (Vault + Memory + Design)
  // that ranks current decisions strictly ahead of superseded ones.
  let crossKnowledge = $state(false);
  let knowledgeHits = $state<ApiKnowledgeHit[]>([]);
  let knowledgeSearching = $state(false);
  let knowledgeError = $state<string | null>(null);
  let knowledgeSeq = 0;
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

  const RECENT_KEY = 'otto.vault.recentSearches';
  function loadRecentSearches(): string[] {
    try {
      const parsed = safeJsonParse<unknown>(lsGet(RECENT_KEY), []);
      return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === 'string').slice(0, 8) : [];
    } catch { return []; }
  }
  let recentSearches = $state<string[]>(loadRecentSearches());
  function recordRecentSearch(q: string): void {
    const trimmed = q.trim();
    if (!trimmed) return;
    recentSearches = [trimmed, ...recentSearches.filter((x) => x !== trimmed)].slice(0, 8);
    lsSet(RECENT_KEY, JSON.stringify(recentSearches));
  }
  function clearRecentSearches(): void {
    recentSearches = [];
    lsSet(RECENT_KEY, '[]');
  }

  async function runKnowledgeSearch(): Promise<void> {
    const q = vault.searchQuery.trim();
    const wsId = vault.wsId;
    if (!wsId || q.length < 2) {
      knowledgeHits = [];
      knowledgeError = null;
      return;
    }
    const seq = ++knowledgeSeq;
    knowledgeSearching = true;
    knowledgeError = null;
    try {
      const resp = await p5VaultApi.knowledgeSearch(wsId, {
        query: q,
        vault_id: vault.current?.id,
        include_superseded: true,
        limit: 30,
      });
      if (seq === knowledgeSeq) knowledgeHits = resp.hits;
    } catch (e) {
      if (seq === knowledgeSeq) knowledgeError = loadErrorText(e);
    } finally {
      if (seq === knowledgeSeq) knowledgeSearching = false;
    }
  }

  function openKnowledgeHit(h: ApiKnowledgeHit): void {
    if (h.source === 'vault' && h.uri.startsWith('otto://vault/')) {
      const rest = h.uri.slice('otto://vault/'.length);
      const slash = rest.indexOf('/');
      const rel = slash >= 0 ? rest.slice(slash + 1) : rest;
      if (rel) {
        onpick();
        void vault.open(rel);
      }
    }
  }

  function runSearchNow(record = false): void {
    if (debounceTimer) { clearTimeout(debounceTimer); debounceTimer = null; }
    searchCtl?.abort();
    searchCtl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    if (record && vault.searchQuery.trim()) recordRecentSearch(vault.searchQuery);
    if (crossKnowledge) {
      void runKnowledgeSearch();
    } else {
      void vault.runSearch(searchCtl?.signal);
    }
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
    if (q.trim()) recordRecentSearch(q);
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

  const activeCount = $derived(activePredicates(vault.searchQuery).length);

  function onTogglePredicate(token: string, exclusivePrefix?: string): void {
    vault.searchQuery = togglePredicate(vault.searchQuery, token, exclusivePrefix);
    runSearchNow();
  }

  function onInsertPrefix(prefix: string): void {
    vault.searchQuery = insertOperatorPrefix(vault.searchQuery, prefix);
    input?.focus();
    const len = vault.searchQuery.length;
    input?.setSelectionRange?.(len, len);
  }

  function onClearPredicates(): void {
    vault.searchQuery = clearPredicates(vault.searchQuery);
    runSearchNow();
  }

  function onInsertExactPhrase(): void {
    const res = wrapExactPhraseQuery(vault.searchQuery);
    vault.searchQuery = res.next;
    if (res.cursorOffset !== undefined) {
      input?.focus();
      input?.setSelectionRange?.(res.cursorOffset, res.cursorOffset);
    } else {
      runSearchNow();
    }
  }

  function renderSnippet(s: string): string {
    // Server marks matches with ‹ › — escape everything else. Only a
    // balanced ‹…› pair (no nested ‹) becomes a <mark>: a stray literal ‹ or
    // › in the note stays text instead of opening/closing tags (S18-26).
    return escapeHtml(s).replace(/‹([^‹›]*)›/g, '<mark>$1</mark>');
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
      placeholder="Search… (verified:human in:headings in:code tag:)"
      aria-label="Search this vault"
      title="Full-text search. Operators: status:, type:, tag:, path:, stale:true, orphan:true, links-to:, verified:, in:headings, in:code."
      aria-activedescendant={hitsVisible && selIdx >= 0 && selIdx < vault.searchHits.length ? `vsearch-hit-${selIdx}` : undefined}
      oninput={() => scheduleSearch(200)}
      onkeydown={onInputKeydown}
    />
  {/snippet}
  {#snippet filterRow()}
    <div class="predicates" role="group" aria-label="Search filters" data-testid="vault-search-predicates">
      {#each AUDIT_PREDICATES as p (p.id)}
        {@const on = hasPredicate(vault.searchQuery, p.token)}
        <button
          type="button"
          class="chip"
          aria-pressed={on}
          title={p.title}
          data-testid="vault-pred-{p.id}"
          onclick={() => onTogglePredicate(p.token, p.exclusivePrefix)}
        >{p.label}</button>
      {/each}
      {#each PREFIX_OPERATORS as op (op.id)}
        <button
          type="button"
          class="chip"
          title={op.title}
          onclick={() => onInsertPrefix(op.prefix)}
        >{op.label}</button>
      {/each}
      <button
        type="button"
        class="chip"
        title="Wrap in quotes for exact phrase search"
        onclick={onInsertExactPhrase}
      >"Exact phrase"</button>
      <button
        type="button"
        class="chip"
        aria-pressed={crossKnowledge}
        title="Search across Vault notes, approved Memory, and Design decisions (current first)"
        data-testid="vault-search-all-knowledge"
        onclick={() => {
          crossKnowledge = !crossKnowledge;
          runSearchNow();
        }}
      >All Knowledge</button>
      {#if activeCount > 0}
        <button
          type="button"
          class="btn small ghost"
          title="Clear structured filters"
          onclick={onClearPredicates}
        >Clear</button>
      {/if}
    </div>
  {/snippet}
  <div role="tabpanel" id="vault-left-panel-search" aria-labelledby="vault-left-tab-search">
  {#if crossKnowledge}
    {#if knowledgeSearching && knowledgeHits.length === 0}
      <div class="dim">Searching all knowledge…</div>
    {:else if knowledgeError}
      <LoadState variant="compact" what="knowledge search" error={knowledgeError} empty onretry={() => runSearchNow()} />
    {:else if vault.searchQuery.trim().length >= 2 && !knowledgeSearching && knowledgeHits.length === 0}
      <div class="dim">No knowledge records match “{vault.searchQuery.trim()}”.</div>
    {/if}
    {#if knowledgeHits.length > 0}
      <div class="match-summary">{plural(knowledgeHits.length, 'knowledge hit')} (current first)</div>
      <div class="hits-wrap" role="listbox" aria-label="Cross-source knowledge hits" data-testid="vault-knowledge-hits">
        {#each knowledgeHits as kh (kh.uri)}
          <div class="side-row two-line" role="presentation">
            <button
              type="button"
              role="option"
              aria-selected="false"
              class="side-row-main hit"
              data-side-row
              onclick={() => openKnowledgeHit(kh)}
            >
              <span class="side-row-text">
                <span class="side-row-title t kh-head" dir="auto">
                  <span>{kh.title}</span>
                  <Badge label={kh.source} />
                  <Badge label={kh.status === 'superseded' ? 'Superseded' : 'Current'} tone={kh.status === 'superseded' ? 'warn' : 'ok'} />
                </span>
                <span class="side-row-meta" title={kh.uri}>{kh.uri}</span>
                {#if kh.snippet}
                  <span class="s">{kh.snippet}</span>
                {/if}
              </span>
            </button>
          </div>
        {/each}
      </div>
    {/if}
  {:else}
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
        <button type="button" class="recent-clear" onclick={clearRecentSearches}>Clear</button>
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
  .predicates {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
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
  .kh-head {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
  }
</style>
