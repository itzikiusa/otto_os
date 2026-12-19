<script lang="ts">
  // Design Hall lobby: one prompt line (studio ▾ · brief · ⋯ · Generate — the
  // page's one primary action), then "All designs" — a server-paged grid you
  // group by Recent · Story · Project and filter by studio, status, Mine and
  // Archived (the one place archived designs can be found and restored) —
  // and a rail with only what needs a person: Needs review and Agent
  // activity. A workspace with no designs yet gets a calm start: a heading,
  // the prompt and "Import a file". Brand Kit and Team design rules live in
  // the header ⋯; the studios are the prompt's picker and the Studio chip.
  import { untrack } from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ProductModeTabs from '../../lib/components/ProductModeTabs.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { router } from '../../lib/router.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { canViewAudio } from '../../lib/design/audioAccess';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { designBus } from '../../lib/events.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { search as searchApi } from '../../lib/api/design';
  import { isAbortError } from '../../lib/api/client';
  import type { DesignSearchHit } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';
  import ArtifactCard from './ArtifactCard.svelte';
  import DesignGrid from './DesignGrid.svelte';
  import GridFilterBar from './GridFilterBar.svelte';
  import LobbyPrompt from './LobbyPrompt.svelte';
  import LobbyRail from './LobbyRail.svelte';
  import Provider3DManagerModal from './studio3d/Provider3DManagerModal.svelte';
  import { library } from './library.svelte';
  import { NO_FILTERS, type GridFilters, type GroupBy } from './designGrid';

  interface Props {
    onnew: (e: MouseEvent) => void;
    onimport: () => void;
    onnewproject: () => void;
  }
  let { onnew, onimport, onnewproject }: Props = $props();
  const canEdit = $derived(auth.can('design', 'edit'));
  const isPageActive = usePageActive();

  // ── Library (rail, project + story names) + live refresh ─────────────────
  let initialLoaded = false;
  let dirtyResync = false;
  let lastResync = untrack(() => designBus.resyncTick);
  $effect(() => {
    const active = isPageActive();
    const tick = designBus.resyncTick;
    untrack(() => {
      if (tick !== lastResync) {
        lastResync = tick;
        dirtyResync = true;
      }
      if (!active) return;
      if (!initialLoaded || dirtyResync) {
        initialLoaded = true;
        dirtyResync = false;
        void library.load();
      }
    });
  });
  let seen = designBus.seq;
  $effect(() => {
    const active = isPageActive();
    const now = designBus.seq;
    if (!active) return;
    untrack(() => {
      const evs = designBus.since(seen);
      seen = now;
      library.applyEvents(evs); // patch one card, or a debounced full reload
    });
  });

  // ── All designs ──────────────────────────────────────────────────────────
  let filters = $state<GridFilters>({ ...NO_FILTERS });
  let groupBy = $state<GroupBy>('recent');
  const projects = $derived(library.projects.filter((p) => !p.archived));
  /** First run: nothing in the library, and no filter asked for archived ones. */
  const firstRun = $derived(library.loaded && !library.error && library.hits.length === 0 && !filters.archived);

  function showReview(): void {
    filters = { ...NO_FILTERS, status: 'review' };
    groupBy = 'recent';
    document.getElementById('dh-all-h')?.scrollIntoView({ block: 'start' });
  }

  let providers3dOpen = $state(false);
  function moreMenu(): MenuItem[] {
    return [
      ...(canViewAudio() ? [{ label: 'Voice Studio (TTS)', icon: 'volume' as const, action: () => router.go('design/tts') }] : []),
      { label: '3D generation providers…', icon: 'box', action: () => (providers3dOpen = true) },
      { separator: true },
      { label: 'Brand Kit', icon: 'palette', action: () => router.go('design/brand') },
      { label: 'Team design rules', icon: 'bulb', action: () => router.go('design/learned') },
      { separator: true },
      {
        label: 'Archived designs',
        checked: filters.archived,
        title: 'Show only archived designs, to find or restore one',
        action: () => (filters = { ...filters, archived: !filters.archived, status: '' }),
      },
    ];
  }

  // ── Global search (header field) ─────────────────────────────────────────
  const SEARCH_PAGE = 60;
  let q = $state('');
  const searchActive = $derived(q.trim().length > 0);
  let searchInput: HTMLInputElement;
  let lobby: HTMLDivElement;
  let browseTop = 0;
  // Keep the paged grid mounted. Switching to search must not reset the loaded
  // window or the prompt, and clearing should restore the same reading point.
  $effect.pre(() => {
    const searchingNow = searchActive;
    const pane = lobby?.closest('.page-body');
    if (!pane) return;
    if (searchingNow) browseTop = pane.scrollTop;
    const frame = requestAnimationFrame(() => { pane.scrollTop = searchingNow ? 0 : browseTop; });
    return () => cancelAnimationFrame(frame);
  });
  let results = $state.raw<DesignSearchHit[]>([]);
  let searching = $state(false);
  let searchError = $state<string | null>(null);
  let searchHasMore = $state(false);
  let loadingMore = $state(false);
  let moreError = $state<string | null>(null);
  let searchOffset = $state(0);
  let ctl: AbortController | null = null;
  let moreCtl: AbortController | null = null;
  let debounce: ReturnType<typeof setTimeout> | null = null;

  $effect(() => {
    const term = q.trim();
    untrack(() => {
      if (debounce) clearTimeout(debounce);
      moreCtl?.abort();
      moreCtl = null;
      loadingMore = false;
      moreError = null;
      if (!term) {
        ctl?.abort();
        results = [];
        searching = false;
        searchError = null;
        searchHasMore = false;
        searchOffset = 0;
        return;
      }
      searching = true;
      searchHasMore = false;
      searchOffset = 0;
      debounce = setTimeout(() => void runSearch(term), 220);
    });
  });
  $effect(() => () => {
    if (debounce) {
      clearTimeout(debounce);
      debounce = null;
    }
    ctl?.abort();
    ctl = null;
    moreCtl?.abort();
    moreCtl = null;
  });

  async function runSearch(term: string): Promise<void> {
    ctl?.abort();
    moreCtl?.abort();
    moreCtl = null;
    loadingMore = false;
    moreError = null;
    const mine = (ctl = new AbortController());
    searching = true;
    try {
      const hits = await searchApi(term, { limit: SEARCH_PAGE, offset: 0 }, mine.signal);
      if (ctl !== mine) return;
      results = hits;
      searchOffset = hits.length;
      searchHasMore = hits.length === SEARCH_PAGE;
      searchError = null;
    } catch (e) {
      if (isAbortError(e) || ctl !== mine) return;
      searchError = loadErrorText(e);
    } finally {
      if (ctl === mine) searching = false;
    }
  }

  async function loadMoreSearch(): Promise<void> {
    const term = q.trim();
    if (!term || loadingMore || searching || !searchHasMore) return;
    moreCtl?.abort();
    const mine = (moreCtl = new AbortController());
    loadingMore = true;
    moreError = null;
    try {
      const hits = await searchApi(term, { limit: SEARCH_PAGE, offset: searchOffset }, mine.signal);
      if (moreCtl !== mine || q.trim() !== term) return;
      const seenIds = new Set(results.map((r) => r.artifact.id));
      const added = hits.filter((h) => !seenIds.has(h.artifact.id));
      results = [...results, ...added];
      searchOffset += hits.length;
      searchHasMore = hits.length === SEARCH_PAGE && added.length > 0;
    } catch (e) {
      if (isAbortError(e) || moreCtl !== mine) return;
      moreError = loadErrorText(e);
    } finally {
      if (moreCtl === mine) loadingMore = false;
    }
  }

  function onSearchKey(e: KeyboardEvent): void {
    if (e.key === 'Escape' && q) {
      e.preventDefault();
      q = '';
    }
  }
</script>

<!-- The search field rides in the header on desktop/tablet; a phone row has
     no room for it (it pushed New off the edge), so it leads the body there. -->
{#snippet searchField()}
  <label class="search" data-keep>
    <Icon name="search" size={14} />
    <input dir="auto"
      type="text" role="searchbox" bind:this={searchInput}
      placeholder="Search designs, stories, references…"
      aria-label="Search all designs"
      bind:value={q}
      onkeydown={onSearchKey}
      data-testid="design-search"
    />
    {#if q}
      <button type="button" class="clear-search" onclick={() => { q = ''; searchInput.focus({ preventScroll: true }); }} aria-label="Clear search" title="Clear search" data-testid="design-search-clear">
        <Icon name="x" size={12} />
      </button>
    {/if}
  </label>
{/snippet}

<PageHeader title="Design Hall" subtitle="Designs, studios and brand kits" class="dh-header" tabsPlacement="start" more={moreMenu}>
  {#snippet tabs()}
    <ProductModeTabs active="design" />
  {/snippet}
  {#snippet actions()}
    {#if !viewport.isPhone}{@render searchField()}{/if}
    <button class="btn small" data-overflow="-1" data-icon="download" onclick={onimport} disabled={!canEdit}>
      <Icon name="download" size={12} /> Import
    </button>
    <button class="btn small" class:primary={searchActive} onclick={onnew} aria-haspopup="menu" data-testid="design-new" data-keep>
      <Icon name="plus" size={12} /> New <Icon name="chevronDown" size={12} />
    </button>
  {/snippet}
</PageHeader>

<PageBody>
  <div bind:this={lobby} class="lobby-wrap" data-testid="design-lobby">
  {#if viewport.isPhone}<div class="phone-search">{@render searchField()}</div>{/if}
  {#if searchActive}
    <section aria-labelledby="dh-results-h">
      <div class="sec-head">
        <h2 id="dh-results-h">Results</h2>
        <span class="dim">{searching ? 'Searching…' : `${results.length} for “${q.trim()}” · shipped first`}</span>

      </div>
      <LoadState
        what="search results"
        errorTitle="Couldn’t search"
        variant="compact"
        loading={searching}
        error={searchError}
        empty={results.length === 0}
        onretry={() => void runSearch(q.trim())}
      >
        {#snippet emptyView()}
          <p class="dim">No designs match “{q.trim()}”. Search looks at titles, tags, text inside designs, linked stories and project names.</p>
        {/snippet}
        <div class="cards">
          {#each results as h (h.artifact.id)}
            <div class="match">
              <ArtifactCard artifact={h.artifact} stories={library.storyKeys(h.artifact.id)} referenceCount={h.reference_count} />
              {#if h.snippet}
                <div class="excerpt">{h.snippet}</div>
              {:else if h.artifact.title.toLowerCase().includes(q.trim().toLowerCase())}
                <div class="excerpt">Title contains “{q.trim()}”</div>
              {/if}
            </div>
          {/each}
        </div>
        {#if moreError}
          <div class="more-row">
            <LoadState what="more results" variant="compact" error={moreError} empty onretry={() => void loadMoreSearch()} />
          </div>
        {:else if searchHasMore}
          <div class="more-row">
            <button class="btn small" onclick={() => void loadMoreSearch()} disabled={loadingMore} data-testid="design-search-more">
              {loadingMore ? 'Loading more results…' : 'Load more'}
            </button>
          </div>
        {/if}
      </LoadState>
    </section>
  {/if}
  <div hidden={searchActive}>
  {#if firstRun}
    <section class="first" aria-labelledby="dh-first-h" data-testid="design-first-run">
      <h2 id="dh-first-h">What do you want to make?</h2>
      <LobbyPrompt {canEdit} />
      <div class="first-import">
        <button class="btn small ghost" onclick={onimport} disabled={!canEdit} data-testid="design-first-import">
          <Icon name="download" size={12} /> Import a file
        </button>
      </div>
    </section>
  {:else}
    <div class="lobby">
      <div class="main">
        <section class="hero" aria-labelledby="dh-hero-h">
          <h2 id="dh-hero-h">What do you want to make?</h2>
          <LobbyPrompt {canEdit} />
        </section>

        <section aria-labelledby="dh-all-h" data-testid="design-all">
          <div class="sec-head">
            <h2 id="dh-all-h">{filters.archived ? 'Archived designs' : 'All designs'}</h2>
          </div>
          <GridFilterBar bind:filters bind:groupBy />
          {#if groupBy === 'project'}
            <div class="projects" role="group" aria-label="Projects">
              {#each projects as p (p.id)}
                <a class="pchip" href={`#/design/p/${encodeURIComponent(p.id)}`}><Icon name="folder" size={12} /> {p.name}</a>
              {/each}
              <button class="pchip" onclick={onnewproject} disabled={!canEdit}><Icon name="plus" size={12} /> New project…</button>
            </div>
          {/if}
          <DesignGrid {filters} {groupBy} page={60} follow onclearfilters={() => (filters = { ...NO_FILTERS })} />
        </section>
      </div>
      <LobbyRail onshowreview={showReview} />
    </div>
  {/if}
  </div>
  </div>
</PageBody>

{#if providers3dOpen}
  <Provider3DManagerModal canAdmin={auth.can('design', 'admin')} onclose={() => (providers3dOpen = false)} />
{/if}

<style>
  /* The rail stacks under the main column when the PAGE BODY is narrow (a
     container query on the wrapper — tablets, split windows, phones). */
  .match { min-inline-size: 0; }
  .excerpt { color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; margin-block-start: var(--sp-1); }
  .lobby-wrap {
    container-type: inline-size;
  }
  .lobby {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 280px;
    gap: 24px;
    align-items: start;
  }
  @container (max-width: 860px) {
    .lobby {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .main {
    display: flex;
    flex-direction: column;
    gap: 24px;
    min-width: 0;
  }
  .sec-head {
    display: flex;
    align-items: baseline;
    gap: 10px;
    margin-block-end: 10px;
    min-width: 0;
  }
  .sec-head h2 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .sec-head .dim {
    font-size: var(--fs-s);
  }
  .hero h2,
  .first h2 {
    margin: 0 0 10px;
    font-size: var(--fs-l);
    font-weight: 600;
    letter-spacing: -0.01em;
  }
  .first {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 12px;
    max-width: 720px;
    margin: 8vh auto 0;
  }
  .first h2 {
    margin: 0;
    font-size: var(--fs-xl);
    text-align: center;
  }
  .first-import {
    display: flex;
    justify-content: center;
  }
  .projects {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-block-end: 14px;
  }
  .pchip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-width: 260px;
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    text-decoration: none;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    cursor: pointer;
  }
  .pchip:hover:not(:disabled) {
    color: var(--text);
    border-color: var(--border-strong);
  }
  .pchip:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .search {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 27px;
    width: min(240px, 26vw);
    padding: 0 8px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    border: 1px solid var(--border);
    color: var(--text-dim);
  }
  .phone-search {
    margin-block-end: 16px;
  }
  .phone-search .search {
    display: flex;
    width: 100%;
    height: 36px;
  }
  .search:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    outline: none;
  }
  .clear-search {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 18px;
    height: 18px;
    padding: 0;
    border: 0;
    border-radius: 50%;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    flex-shrink: 0;
  }
  .clear-search:hover {
    background: var(--hover);
    color: var(--text);
  }
  .more-row {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 10px;
    margin-block-start: 14px;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(240px, 100%), 1fr));
    gap: 12px;
  }
  .dim {
    color: var(--text-dim);
  }
  p.dim {
    margin: 0;
    font-size: var(--fs-s);
  }
  @media (pointer: coarse), (max-width: 640px) {
    .search {
      min-block-size: var(--hit-min);
    }
  }
</style>
