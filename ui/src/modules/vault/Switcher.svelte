<script lang="ts">
  import { formatNumber } from '../../lib/intlCache';
  // The one find field (⌘O / ⌘P inside the vault): notes by title first
  // (server-side fuzzy over title/aliases/path), then the notes whose text
  // matches, with the search operators. Enter opens, ⌘Enter opens in a new tab,
  // Shift+Enter creates. "Keep as a list" puts the results in the list pane.
  import { onDestroy, tick } from 'svelte';
  import { vaultSearch } from '../../lib/api/vault';
  import type { VaultSearchHit, VaultSwitchHit } from '../../lib/api/types';
  import { vault } from './vault.svelte';
  import { extractSearchMatchText, orderSwitcherWithRecents } from './vaultNavigation';
  import { clearRecentSearches, loadRecentSearches, recordRecentSearch } from './recentSearches';
  import { searchIndexNotice } from './searchIndex';
  import { activePredicates } from './searchPredicates';
  import { renderSnippet } from './searchSnippet';
  import SearchFilters from './SearchFilters.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { announce } from '../../lib/announce.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';

  const MAX_SHOWN = 30;
  const MAX_TEXT = 20;
  let query = $state('');
  let hits = $state.raw<VaultSwitchHit[]>([]);
  let sel = $state(0);
  let input = $state<HTMLInputElement | undefined>();
  let seq = 0;
  let loading = $state(false);
  let lookupError = $state('');
  interface OpenError { title: string; message: string; retry: () => void }
  let openError = $state.raw<OpenError | null>(null);
  function setOpenError(next: OpenError | null): void {
    openError = next;
  }
  let resolvedQuery = $state<string | null>(null);
  let debounceTimer: ReturnType<typeof setTimeout> | null = null;
  let activeAbort: AbortController | null = null;
  // The text half: its own request, a beat after the titles.
  let textHits = $state.raw<VaultSearchHit[]>([]);
  let textMore = $state(false);
  let textFor = $state<string | null>(null);
  let textError = $state('');
  let textTimer: ReturnType<typeof setTimeout> | null = null;
  let recentSearches = $state<string[]>(loadRecentSearches());
  const recentSet = $derived(new Set(vault.recentPaths));
  const shownHits = $derived(hits.slice(0, MAX_SHOWN));
  const resultsStale = $derived(
    loading || (query.trim().length > 0 ? resolvedQuery !== query : resolvedQuery !== null && resolvedQuery !== query),
  );
  // An operator (tag:, status:…) narrows the text search; no title answers it.
  const filtered = $derived(activePredicates(query).length > 0);
  const textPending = $derived(!!query.trim() && textFor !== query);
  const textRows = $derived.by(() => {
    if (textFor !== query) return [];
    const titles = new Set(shownHits.map((h) => h.path));
    return textHits.filter((h) => !titles.has(h.path));
  });
  const rowCount = $derived(shownHits.length + textRows.length);
  const canCreate = $derived(!loading && !lookupError && resolvedQuery === query && hits.length === 0 && !textPending && textRows.length === 0 && !filtered && !!query.trim());
  const emptyVault = $derived(!loading && !lookupError && resolvedQuery === '' && hits.length === 0 && !query.trim());

  $effect(() => {
    if (vault.switcherOpen) {
      query = '';
      sel = 0;
      lookupError = '';
      openError = null;
      resolvedQuery = null;
      if (vault.recentPaths.length > 0) {
        hits = orderSwitcherWithRecents([], vault.recentPaths, '');
      }
      scheduleRefresh('', 0);
      const raf = requestAnimationFrame(() => input?.focus());
      return () => cancelAnimationFrame(raf);
    } else {
      cancelPending();
    }
  });

  onDestroy(cancelPending);

  function cancelPending(): void {
    if (debounceTimer) { clearTimeout(debounceTimer); debounceTimer = null; }
    if (textTimer) { clearTimeout(textTimer); textTimer = null; }
    activeAbort?.abort();
    activeAbort = null;
  }

  function scheduleRefresh(q: string, delayMs = 80): void {
    cancelPending();
    const ctl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    activeAbort = ctl;
    if (q.trim()) textTimer = setTimeout(() => void refreshText(q, ctl?.signal), delayMs + 120);
    if (activePredicates(q).length > 0) {
      seq++;
      hits = []; sel = 0; loading = false; lookupError = ''; resolvedQuery = q;
      return;
    }
    const run = () => void refresh(q, ctl?.signal);
    if (delayMs <= 0) run();
    else debounceTimer = setTimeout(run, delayMs);
  }

  async function refreshText(q: string, signal?: AbortSignal): Promise<void> {
    const v = vault.current, workspace = vault.wsId, generation = vault.lookupGeneration;
    if (!v) return;
    const current = () => !signal?.aborted && query === q && vault.switcherOpen && vault.current?.id === v.id && vault.wsId === workspace && vault.lookupGeneration === generation;
    try {
      // Search has no total: only an extra row proves there are more.
      const got = await vaultSearch(workspace, v.id, { query: q.trim(), limit: MAX_TEXT + 1 });
      if (!current()) return;
      textHits = got.slice(0, MAX_TEXT);
      textMore = got.length > MAX_TEXT;
      textError = '';
      textFor = q;
    } catch (e) {
      if (!current()) return;
      textHits = [];
      textMore = false;
      textError = loadErrorText(e);
      textFor = q;
    }
  }

  async function refresh(q: string, signal?: AbortSignal): Promise<void> {
    const my = ++seq;
    const id = vault.current?.id, workspace = vault.wsId, generation = vault.lookupGeneration;
    const current = () => !signal?.aborted && my === seq && query === q && vault.switcherOpen && vault.current?.id === id && vault.wsId === workspace && vault.lookupGeneration === generation;
    loading = true; lookupError = ''; resolvedQuery = null;
    try {
      const got = await vault.switcherQuery(q, signal);
      if (current()) {
        const recents = Array.isArray(vault.recentPaths) ? vault.recentPaths : [];
        hits = typeof orderSwitcherWithRecents === 'function' ? orderSwitcherWithRecents(got, recents, q) : got;
        sel = 0;
        resolvedQuery = q;
      }
    } catch (e) {
      if (current()) { lookupError = loadErrorText(e); announce(`Couldn’t search notes. ${lookupError}`, { assertive: true }); }
    } finally {
      if (current()) loading = false;
    }
  }

  function close(): void {
    vault.switcherOpen = false;
  }

  async function pick(h: VaultSwitchHit | undefined, newTab = false): Promise<void> {
    if (!h || loading || (query.trim().length > 0 ? resolvedQuery !== query : resolvedQuery !== null && resolvedQuery !== query)) return;
    if (typeof setOpenError === 'function') setOpenError(null);
    await (newTab ? vault.open(h.path, { newTab: true }) : vault.open(h.path));
    if (vault.notePath === h.path) {
      close();
    } else if (vault.noteOpenError?.path === h.path && typeof setOpenError === 'function') {
      setOpenError({ title: h.title, message: vault.noteOpenError.message, retry: () => void pick(h, newTab) });
      if (typeof announce === 'function') announce(`Couldn’t open ${h.title}. ${vault.noteOpenError.message}`, { assertive: true });
    }
  }

  /** A note found by its text: open it at the match. */
  async function openText(h: VaultSearchHit | undefined, newTab = false): Promise<void> {
    if (!h) return;
    setOpenError(null);
    recentSearches = recordRecentSearch(recentSearches, query);
    await vault.open(h.path, { newTab, matchText: extractSearchMatchText(h.snippet, query) || undefined });
    if (vault.notePath === h.path) close();
    else if (vault.noteOpenError?.path === h.path) {
      setOpenError({ title: h.title, message: vault.noteOpenError.message, retry: () => void openText(h, newTab) });
      announce(`Couldn’t open ${h.title}. ${vault.noteOpenError.message}`, { assertive: true });
    }
  }

  function keepAsList(): void {
    recentSearches = recordRecentSearch(recentSearches, query);
    vault.searchQuery = query.trim();
    vault.leftMode = 'search';
    vault.listRevealSeq += 1;
    vault.searchFocusSeq += 1;
    void vault.runSearch();
    close();
  }

  async function applyQuery(next: string, caret?: number): Promise<void> {
    query = next;
    openError = null;
    scheduleRefresh(next, 0);
    await tick();
    input?.focus();
    if (caret !== undefined) input?.setSelectionRange(caret, caret);
  }

  function createFromQuery(explicit = false): void {
    const name = query.trim();
    if (!name) return;
    if (!explicit && (loading || lookupError || resolvedQuery !== query || hits.length > 0 || textPending || textRows.length > 0 || filtered)) return;
    close();
    void vault.createNote(name.endsWith('.md') ? name : `${name}.md`, `# ${name}\n\n`);
  }

  function onKey(e: KeyboardEvent): void {
    const titles = Math.min(hits.length, 30);
    const visibleCount = titles + textRows.length;
    if (e.key === 'Escape') {
      e.preventDefault();
      close();
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      sel = Math.max(0, Math.min(sel + 1, visibleCount - 1));
      if (typeof document !== 'undefined') document.getElementById(`vs-opt-${sel}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      sel = Math.max(0, Math.min(sel - 1, visibleCount - 1));
      if (typeof document !== 'undefined') document.getElementById(`vs-opt-${sel}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Home' && visibleCount > 0) {
      e.preventDefault();
      sel = 0;
      if (typeof document !== 'undefined') document.getElementById('vs-opt-0')?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'End' && visibleCount > 0) {
      e.preventDefault();
      sel = visibleCount - 1;
      if (typeof document !== 'undefined') document.getElementById(`vs-opt-${sel}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      if (e.shiftKey) createFromQuery(true);
      else if (!loading && textRows.length > 0 && sel >= titles) void openText(textRows[Math.min(sel, visibleCount - 1) - titles], Boolean(e.metaKey || e.ctrlKey));
      else if (loading || lookupError || resolvedQuery !== query) return;
      else if (visibleCount === 0) createFromQuery();
      else void pick(hits[Math.min(sel, titles - 1)], Boolean(e.metaKey || e.ctrlKey));
    }
  }
</script>

{#if vault.switcherOpen}
  <Modal title="Find a note or search text" width={620} onclose={close}>
    <div class="vs-body">
      <input dir="auto"
        bind:this={input}
        bind:value={query}
        class="vs-input"
        placeholder="Find a note or search text"
        aria-label="Find a note or search text"
        role="combobox"
        aria-autocomplete="list"
        aria-controls="vs-list"
        aria-expanded={rowCount > 0 || canCreate}
        aria-activedescendant={rowCount > 0 ? `vs-opt-${sel}` : canCreate ? 'vs-opt-create' : undefined}
        oninput={() => { openError = null; scheduleRefresh(query, 80); }}
        onkeydown={onKey}
      />
      <div class="vs-filters"><SearchFilters {query} onchange={(q, caret) => void applyQuery(q, caret)} /></div>
      {#if openError}
        <LoadState what={openError.title} errorTitle="Couldn’t open note" variant="compact" error={openError.message} onretry={openError.retry} />
      {/if}
      {#if loading && hits.length === 0}
        <div class="vs-status">Searching notes…</div>
      {:else if lookupError}
        <LoadState what="notes" errorTitle="Couldn’t search notes" variant="compact" error={lookupError} empty onretry={() => scheduleRefresh(query, 0)} />
      {:else if emptyVault}
        <div class="vs-empty">No notes in this vault yet. Type a name and press Enter to create one.</div>
      {/if}
      {#if !query.trim() && recentSearches.length > 0}
        <div class="recent" role="group" aria-label="Recent searches">
          <span class="vs-group">Recent searches</span>
          {#each recentSearches as rq (rq)}<button type="button" class="recent-action" onclick={() => void applyQuery(rq)}><Badge label={rq} title={rq} /></button>{/each}
          <button type="button" class="vs-link" onclick={() => (recentSearches = clearRecentSearches())}>Clear</button>
        </div>
      {/if}
      <!-- Combobox + listbox: focus stays in the input, ↑/↓ move the active
           option (aria-activedescendant); options are clickable too. -->
      <div class="hits" class:refreshing={resultsStale} aria-busy={resultsStale} id="vs-list" role="listbox" aria-label="Matching notes">
        {#each shownHits as h, i (h.path + (h.alias ?? ''))}
          <button type="button" class="hit" class:sel={i === sel} id="vs-opt-{i}" role="option" aria-selected={i === sel} aria-disabled={resultsStale} tabindex="-1" onmouseenter={() => { if (!resultsStale) sel = i; }} onclick={(e) => void pick(h, Boolean(e.metaKey || e.ctrlKey))}>
            <span class="t">{h.alias ?? h.title}</span>
            {#if !query.trim() && recentSet.has(h.path)}
              <Badge tone="neutral" label="Recent" />
            {/if}
            {#if h.alias}<span class="via">→ {h.title}</span>{/if}
            <span class="p" title={h.path}>{h.path}</span>
          </button>
        {/each}
        {#if textRows.length}
          <div class="vs-group in-text" role="presentation">In the text</div>
          {#each textRows as h, j (h.path)}
            {@const i = shownHits.length + j}
            <button type="button" class="hit text-hit" class:sel={i === sel} id="vs-opt-{i}" role="option" aria-selected={i === sel} tabindex="-1" onmouseenter={() => { if (!resultsStale) sel = i; }} onclick={(e) => void openText(h, Boolean(e.metaKey || e.ctrlKey))}>
              <span class="t">{h.title}</span>
              <span class="p" title={h.path}>{h.path}</span>
              {#if h.snippet}<span class="snip">{@html renderSnippet(h.snippet)}</span>{/if}
            </button>
          {/each}
        {/if}
        {#if canCreate}
          <button type="button" class="hit create-btn sel" id="vs-opt-create" role="option" aria-selected="true" tabindex="-1" onclick={() => createFromQuery()}>
            <span class="t">Create “{query.trim()}”</span>
            <span class="p">New note · Enter</span>
          </button>
        {/if}
      </div>
      {#if textError && !textPending}
        <LoadState what="matching text" errorTitle="Couldn’t search the text" variant="compact" error={textError} empty onretry={() => scheduleRefresh(query, 0)} />
      {:else if textPending && !loading}
        <div class="vs-status">Searching the text…</div>
      {:else if filtered && textRows.length === 0}
        <div class="vs-empty">No notes match “{query.trim()}”.</div>
      {/if}
      {#if vault.status?.search_index && query.trim()}
        <div class="vs-status"><Icon name="info" size={12} /> {searchIndexNotice(vault.status.search_index)}</div>
      {/if}
      <div class="vs-foot">
        <span>{#if hits.length > MAX_SHOWN}Showing {MAX_SHOWN} of {formatNumber(hits.length)} matches · keep typing to narrow{:else if textMore && !textPending}First {MAX_TEXT} notes with this text · keep typing to narrow{:else}↵ open · ⌘↵ new tab · ⇧↵ create{/if}</span>
        {#if query.trim()}<button type="button" class="vs-link" title="Keep these results in the list beside the notes (⌘⇧F)" onclick={keepAsList}>Keep as a list</button>{/if}
      </div>
    </div>
  </Modal>
{/if}

<style>
  .vs-body {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .vs-input {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-l);
    padding: 8px 10px;
    outline: none;
  }
  .vs-input:focus {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .vs-status, .vs-empty, .vs-foot {
    padding: 6px 2px 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .vs-foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 4px 12px;
    border-top: 1px solid var(--border);
    margin-top: 4px;
  }
  .vs-filters { padding-block-start: 8px; }
  .vs-group { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .in-text { padding: 8px 10px 2px; }
  .vs-link { padding: 0; border: 0; background: none; color: var(--accent-text); font: inherit; font-size: var(--fs-xs); cursor: pointer; }
  .vs-link:hover { text-decoration: underline; }
  .recent { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 6px; padding-block-start: 10px; }
  .recent-action { min-inline-size: 0; padding: 0; border: 0; background: none; cursor: pointer; }
  .text-hit { flex-wrap: wrap; }
  .text-hit .t { flex: 1; min-width: 0; }
  .snip {
    flex: 1 0 100%;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .snip :global(mark) { background: var(--accent-line); color: var(--text); border-radius: var(--radius-s); padding: 0 1px; }
  .hits {
    padding: 6px 0 0;
    max-block-size: 360px;
    overflow-y: auto;
  }
  .hits.refreshing {
    opacity: 0.65;
    pointer-events: none;
  }
  .hit {
    display: flex;
    gap: 8px;
    align-items: baseline;
    width: 100%;
    text-align: start;
    background: none;
    border: none;
    border-radius: var(--radius-s);
    padding: 6px 10px;
    cursor: pointer;
    color: var(--text);
  }
  .hit.sel {
    background: var(--accent-soft);
  }
  .hit:hover:not(.sel) {
    background: var(--hover);
  }
  .t {
    font-size: var(--fs-m);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .via {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .p {
    margin-inline-start: auto;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 45%;
  }
  .create-btn .t {
    color: var(--accent-text);
  }
  @media (pointer: coarse), (max-width: 640px) {
    .hit, .vs-link, .recent-action { min-block-size: var(--hit-min); }
  }
</style>
