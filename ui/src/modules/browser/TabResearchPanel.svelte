<script lang="ts">
  import { plural } from '../../lib/plural';
  import Icon from '../../lib/components/Icon.svelte';
  import { browser } from '../../lib/stores/browser.svelte';
  import { toastError } from '../../lib/toastError';
  import {
    detectDuplicateCanonicalTabs,
    searchVisibleTextAcrossTabs,
  } from './tabResearch';

  let {
    scopeKey = '',
    visibleTextByTabId = {},
    indexedTextByKey,
    canonicalByUrl = {},
    onselecttab,
    onclose,
  }: {
    scopeKey?: string;
    visibleTextByTabId?: Record<string, string>;
    indexedTextByKey?: Record<string, string>;
    canonicalByUrl?: Record<string, string>;
    onselecttab: (tabId: string) => void;
    onclose: () => void;
  } = $props();

  let query = $state('');
  let excludedTabIds = $state<Record<string, boolean>>({});

  const selectedTabIds = $derived(
    browser.tabs.filter((t) => !excludedTabIds[t.id]).map((t) => t.id),
  );

  const searchResult = $derived(
    searchVisibleTextAcrossTabs({
      query,
      tabs: browser.tabs,
      selectedTabIds,
      visibleTextByTabId,
      ...(indexedTextByKey ? { indexedTextByKey, scopeKey } : {}),
    }),
  );

  const duplicates = $derived(detectDuplicateCanonicalTabs(browser.tabs, canonicalByUrl));

  function toggleTabSelection(tabId: string): void {
    excludedTabIds = { ...excludedTabIds, [tabId]: !excludedTabIds[tabId] };
  }

  async function closeDuplicate(tabId: string): Promise<void> {
    try {
      await browser.closeTab(tabId);
    } catch (e) {
      toastError('Couldn’t close duplicate tab', e);
    }
  }
</script>

<div class="tr-panel" data-testid="tab-research-panel">
  <div class="tr-head">
    <div class="tr-search">
      <Icon name="search" size={12} />
      <input
        class="tr-input"
        type="search"
        dir="auto"
        bind:value={query}
        placeholder="Search visible text across selected research tabs…"
        aria-label="Search visible text across selected research tabs"
        data-testid="tab-research-query"
      />
    </div>
    <button
      type="button"
      class="icon-btn"
      aria-label="Close tab research search"
      title="Close tab research search"
      onclick={onclose}
    >
      <Icon name="x" size={12} />
    </button>
  </div>

  <div class="tr-tabs">
    <span class="tr-label">Search scope ({plural(selectedTabIds.length, 'tab')}):</span>
    {#each browser.tabs as tab (tab.id)}
      <label class="tr-tab-opt">
        <input
          type="checkbox"
          checked={!excludedTabIds[tab.id]}
          onchange={() => toggleTabSelection(tab.id)}
        />
        <span class="tr-tab-name" dir="auto">{tab.title || tab.url}</span>
      </label>
    {/each}
  </div>

  {#if query.trim()}
    <div class="tr-results" data-testid="tab-research-results">
      {#if searchResult.unavailableTabIds.length > 0}
        <p class="tr-dim" data-testid="tab-research-unavailable">
          {plural(searchResult.unavailableTabIds.length, 'selected tab')} unavailable for text search (no indexed Reader snapshot for its current URL).
        </p>
      {/if}
      {#if searchResult.hits.length === 0}
        <p class="tr-dim">No visible text matches “{query.trim()}” in the {plural(searchResult.searchedTabIds.length, 'searched tab')}.</p>
      {:else}
        <div class="tr-dim">
          {plural(searchResult.totalMatches, 'match')} across {plural(searchResult.hits.length, 'tab')} ({plural(searchResult.searchedTabIds.length, 'tab')} searched)
        </div>
        <ul class="tr-list">
          {#each searchResult.hits as hit (hit.tabId)}
            <li>
              <button
                type="button"
                class="tr-hit"
                onclick={() => onselecttab(hit.tabId)}
              >
                <div class="tr-hit-head">
                  <span class="tr-hit-title">{hit.title}</span>
                  <span class="tr-dim">{plural(hit.matchCount, 'match')}</span>
                </div>
                <span class="tr-hit-url" dir="ltr">{hit.url}</span>
                <span class="tr-hit-snippet" dir="auto">{hit.snippet}</span>
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}

  {#if duplicates.groups.length > 0}
    <div class="tr-dups" data-testid="tab-canonical-duplicates">
      <div class="tr-dup-head">
        <Icon name="layers" size={12} />
        <strong>Duplicate tabs pointing to the same canonical document ({duplicates.duplicateTabCount})</strong>
      </div>
      {#each duplicates.groups as grp (grp.canonicalUrl)}
        <div class="tr-dup-group">
          <code class="tr-hit-url" dir="ltr">{grp.canonicalUrl}</code>
          <div class="tr-dup-tabs">
            {#each grp.tabs as t, idx (t.id)}
              <div class="tr-dup-item">
                <button type="button" class="tr-link" onclick={() => onselecttab(t.id)}>
                  {idx === 0 ? 'Primary: ' : 'Duplicate: '}{t.title}
                </button>
                {#if idx > 0}
                  <button
                    type="button"
                    class="icon-btn"
                    aria-label="Close duplicate tab {t.title}"
                    title="Close duplicate tab {t.title}"
                    onclick={() => void closeDuplicate(t.id)}
                  >
                    <Icon name="x" size={12} />
                  </button>
                {/if}
              </div>
            {/each}
          </div>
        </div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .tr-panel {
    padding-block: 8px;
    padding-inline: 12px;
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: 8px;
    font-size: var(--fs-xs);
  }
  .tr-head {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .tr-search {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 4px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
  }
  .tr-search:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .tr-input {
    flex: 1;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    outline: none;
  }
  .tr-tabs {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .tr-label {
    color: var(--text-dim);
    font-weight: 500;
  }
  .tr-tab-opt {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--text);
    cursor: pointer;
  }
  .tr-tab-name {
    max-inline-size: 160px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tr-results {
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-block-size: 200px;
    overflow-y: auto;
  }
  .tr-dim {
    margin: 0;
    color: var(--text-dim);
  }
  .tr-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .tr-hit {
    inline-size: 100%;
    text-align: start;
    padding-block: 6px;
    padding-inline: 8px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    display: flex;
    flex-direction: column;
    gap: 2px;
    cursor: pointer;
  }
  .tr-hit:hover {
    border-color: var(--accent-text);
  }
  .tr-hit-head {
    display: flex;
    justify-content: space-between;
    gap: 8px;
  }
  .tr-hit-title {
    font-weight: 500;
  }
  .tr-hit-url {
    font-family: var(--font-mono);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .tr-hit-snippet {
    color: var(--text);
  }
  .tr-dups {
    padding-block-start: 6px;
    border-block-start: 1px solid var(--separator);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .tr-dup-head {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--warning);
  }
  .tr-dup-head strong {
    font-weight: 600;
  }
  .tr-dup-group {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .tr-dup-tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .tr-dup-item {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding-block: 2px;
    padding-inline: 6px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    background: var(--bg);
  }
  .tr-link {
    border: 0;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    padding: 0;
  }
</style>
