<script lang="ts">
  // Help (route `#/walkthroughs`, kept for old links, the native Help menu and
  // ⌘K). A list/detail page of section guides — one README per sidebar module
  // plus the shell-wide Basics — with the single tour film on top of the
  // default view.
  //
  //   #/walkthroughs            film + Getting started (never an empty pane)
  //   #/walkthroughs/<id>       that guide (unknown id → inline "not found")
  //
  // Guides are ./sections/*.md, loaded at build time (./sections.ts) — the
  // rail lists whatever files exist, grouped like the sidebar. The rail is
  // searchable (title, summary, body and shortcut keys, ranked in ./guide.ts)
  // and arrow-key navigable. A guide shows "Watch this part" when a film
  // chapter maps to it; a chapter shows "Read the guide" when its guide exists.
  // The ⌘K "Guide: …" commands are registered app-wide in App.svelte.
  //
  // Phone: push navigation (ListDetail) — the film + list is the page; a
  // guide is pushed with "‹ Guides" in the page header.
  import { scrollBehavior } from '../../lib/motion';
  import { isDesktopApp } from '../../lib/desktop';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { sidePane } from '../../lib/stores/sidePane.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  let context = $state.raw<typeof import('./context')>();
  import { tick } from 'svelte';
  import { router } from '../../lib/router.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { builtinEnabled, routeAllowed as sidebarRouteAllowed } from '../../lib/sidebar';
  import { GUIDE_GROUPS, searchSections, splitChord, timeLabel, type GuideSection } from './guide';
  import { DEFAULT_GUIDE_ID, GUIDE_INDEX, guideIndexById as guideById } from './sectionsIndex';
  import type TourFilm from './TourFilm.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';

  // A missing film chunk must never prevent reading or searching the guides.
  let FILM = $state.raw<import('./guide').FilmManifest | null | undefined>(undefined);
  let filmError = $state<string | null>(null);
  function loadFilmIndex() {
    filmError = null;
    void import('./tourManifest').then(
      (m) => (FILM = m.FILM),
      (e: unknown) => (filmError = e instanceof Error ? e.message : String(e)),
    );
  }
  loadFilmIndex();

  const StarterGuide = lazyComponent(() => import('./StarterGuide.svelte'));
  const TourFilmLazy = lazyComponent(() => import('./TourFilm.svelte'));
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideSection from '../../lib/components/side/SideSection.svelte';

  let allInstructions = $state(false);
  const audience = $derived({
    root: auth.isRoot, users: auth.can('users', 'admin'), desktop: isDesktopApp, phone: viewport.isPhone,
    settings: auth.can('settings', 'admin'),
    editor: ws.myRole !== 'viewer' && auth.can('agents', 'edit'),
  });
  const GUIDES = $derived(GUIDE_INDEX.filter((g) => builtinEnabled(g.id) && (allInstructions ||
    ((g.id !== 'desktop-app' || isDesktopApp) && (!g.route || routeAllowed(g.route))))));
  const version = $derived(auth.meta?.version ?? '');
  const warning = $derived(context?.versionNotice(version));
  const changesKey = $derived(auth.me?.id ? 'otto.help.changes.' + auth.me.id : null);
  // Dismissing works in memory with storage disabled and resets when identities change.
  let seen = $derived(changesKey ? lsGet(changesKey) : null);
  const updates = $derived(context?.changedControls(version, seen, isDesktopApp).filter(c => routeAllowed(c.route)) ?? []);
  function finishTour() {
    if (changesKey) lsSet(changesKey, version);
    seen = version;
    searchEl?.focus();
  }

  type Tip = keyof typeof import('./context').guideHints;
  let hint = $state<Tip | null>(null);
  const tipKey = (tip: Tip) => 'otto.help.tip.' + auth.me?.id + '.' + tip;
  function manual(tip: Tip) {
    if (viewport.navDrawer) return;
    const key = tipKey(tip);
    const raw = lsGet(key);
    if (raw === 'dismissed') return;
    const n = Number(raw) + 1;
    lsSet(key, String(Math.min(n, 3)));
    if (n >= 3) hint = tip;
  }
  function dismissHint(tip: Tip) {
    lsSet(tipKey(tip), 'dismissed');
    hint = null;
    searchEl?.focus();
  }
  // Explicit help links still explain how to enable an optional plugin.
  const guideIds = $derived(new Set(GUIDES.map((g) => g.id)));
  // The guide text is one lazy chunk (./sections.ts); the rail, titles and
  // ⌘K come from the index already in the page.
  let texts = $state<Map<string, GuideSection> | null>(null);
  let textsError = $state<string | null>(null);
  // The guide renderer (markdown) comes with the text: nothing renders before it.
  let reader: typeof import('./render');
  function loadTexts(): void {
    textsError = null;
    Promise.all([import('./sections'), import('./render'), import('./context')]).then(
      ([m, r, ctx]) => {
        context = ctx;
        reader = r;
        texts = new Map(m.GUIDES.map((g) => [g.id, g]));
      },
      (e: unknown) => (textsError = e instanceof Error ? e.message : String(e)),
    );
  }
  loadTexts();

  // ---- selection (from the route) ----
  const param = $derived(router.module === 'walkthroughs' ? router.parts[1] : undefined);
  const isDefault = $derived(!param);
  const selectedId = $derived(param ?? DEFAULT_GUIDE_ID);
  const selected = $derived(guideById(selectedId));

  /** The film shows on the default view, and on a guide after "Watch this part"
   *  / "Watch the tour" (reset whenever the guide changes). */
  let filmRequested = $state(false);
  const showFilm = $derived(isDefault || filmRequested);
  let film: ReturnType<typeof TourFilm> | undefined = $state();
  let pendingPlayAt = $state<number | null>(null);
  $effect(() => {
    if (film?.playAt && pendingPlayAt !== null) {
      const start = pendingPlayAt;
      pendingPlayAt = null;
      film.playAt(start);
    }
  });
  let mainEl: HTMLElement | undefined = $state();

  let lastId = '';
  $effect(() => {
    const id = selectedId;
    if (id === lastId) return;
    lastId = id;
    filmRequested = false;
    mainEl?.scrollTo({ top: 0 });
  });

  let preferredChapterId = $state<string | null>(null);
  function open(id: string, replace = false, chapterId?: string): void {
    preferredChapterId = chapterId ?? null;
    const path = `walkthroughs/${id}`;
    phoneOpen = true;
    if (replace) router.replace(path);
    else router.go(path);
  }
  /** Phone: a guide is pushed over the list. A routed guide (⌘K, a link) opens
   *  pushed; Back shows the list again with that guide still marked. */
  let phoneOpen = $state(false);
  let wasViewingGuide = false;
  $effect(() => {
    // A phone goes back to the filtered list. A desktop visit to Help's
    // landing route starts a new search, even when this page stays mounted.
    if (wasViewingGuide && !param && !viewport.navDrawer) query = '';
    phoneOpen = wasViewingGuide = !!param;
  });

  function backToList(): void {
    phoneOpen = false;
    if (param) router.go('walkthroughs');
  }

  // ---- rendered body (memoised per guide) ----
  const visibleTexts = $derived.by(() => {
    const ctx = context;
    if (allInstructions || !texts || !ctx) return texts;
    return new Map(Array.from(texts, ([id, g]) => {
      const canView = !g.route || routeAllowed(g.route);
      const canEdit = ['plugins', 'connections', 'insights'].includes(id) ? audience.root
        : ['phone-and-remote', 'snip', 'command-bar'].includes(id) ? audience.editor
        : id === 'channels' ? audience.settings
        : ws.myRole !== 'viewer' && (!g.route || sidebarRouteAllowed(g.route, f => auth.can(f, 'edit')));
      return [id, ctx.instructionsFor(g, audience, canView, canEdit)] as const;
    }));
  });
  const htmlCache = $derived.by(() => {
    void guideIds;
    return new WeakMap<GuideSection, string>();
  });
  const html = $derived.by(() => {
    const full = selected ? visibleTexts?.get(selected.id) : undefined;
    if (!full) return '';
    let h = htmlCache.get(full);
    if (h === undefined) {
      h = reader.renderGuideHtml(full.body, guideIds);
      htmlCache.set(full, h);
    }
    return h;
  });

  // ---- film ↔ guide ----
  const chaptersFor = $derived.by(() => {
    const list = FILM?.chapters.filter((c) => c.section === selectedId) ?? [];
    if (!preferredChapterId || list.length <= 1) return list;
    const match = list.find((c) => c.id === preferredChapterId);
    return match ? [match, ...list.filter((c) => c.id !== preferredChapterId)] : list;
  });

  async function watchPart(start: number): Promise<void> {
    filmRequested = true;
    await tick();
    mainEl?.scrollTo({ top: 0, behavior: scrollBehavior() });
    if (film?.playAt) film.playAt(start);
    else pendingPlayAt = start;
  }

  async function watchTour(): Promise<void> {
    filmRequested = true;
    await tick();
    mainEl?.scrollTo({ top: 0, behavior: scrollBehavior() });
  }

  // ---- "Open <module>" (respects the sidebar's RBAC gate) ----
  function routeAllowed(route: string): boolean {
    const mod = route.split('/')[0];
    if (mod === 'plugin') return auth.canPlugin(route.split('/')[1] ?? '', 'view');
    return sidebarRouteAllowed(mod, (f) => auth.can(f, 'view'));
  }
  const openAllowed = $derived(selected?.route ? routeAllowed(selected.route) : false);

  // ---- search ----
  // Store the reading position on this history entry only. A fresh Help visit
  // gets a fresh search. A paragraph anchor also survives changes in width.
  const saved: import('./render').Reading | undefined = history.state?.ottoGuide;
  function openModule(path: string) {
    if (mainEl && texts) reader.saveReading(mainEl, selectedId, query);
    router.go(path);
  }
  let query = $state(saved?.id === (router.parts[1] ?? DEFAULT_GUIDE_ID) ? saved.query : '');
  let returned = false;
  $effect(() => {
    if (returned || !saved || !mainEl || !texts || (FILM === undefined && !filmError)) return;
    returned = true;
    if (saved.id !== selectedId) return;
    reader.restoreReading(mainEl, saved);
  });

  // Typing filters the list without moving the article. Only following a
  // body result moves it, once the hash change and the detail pane are ready.
  let pending = $state.raw<{ id: string; query: string } | null>(null);
  function follow(id: string, replace = false) {
    const body = searching && hits.find(h => h.section.id === id)?.match?.kind === 'body';
    pending = body ? { id, query } : null;
    open(id, replace);
  }
  $effect(() => {
    void query;
    mainEl?.querySelector('[data-guide-match]')?.removeAttribute('data-guide-match');
  });
  $effect(() => {
    if (!pending || pending.id !== param || !mainEl || !texts) return;
    if (pending.query === query) reader.revealMatch(mainEl, query);
    pending = null;
  });
  let searchEl: HTMLInputElement | undefined = $state();
  // Search the synchronous guide index immediately (titles, summaries, groups,
  // shortcuts) and seamlessly upgrade to full-text once the lazy chunk lands.
  const searchable = $derived(visibleTexts ? GUIDES.map((g) => visibleTexts!.get(g.id) ?? g) : GUIDES);
  const hits = $derived(searchSections(searchable, query));
  const searching = $derived(query.trim().length > 0);
  const grouped = $derived(
    GUIDE_GROUPS.map((group) => ({ group, items: GUIDES.filter((g) => g.group === group) })).filter(
      (s) => s.items.length > 0,
    ),
  );
  /** What the rail's one always-mounted count region says: nothing until a
   *  search starts, then the match count (or that nothing matched). */
  function searchCountText(q: string, n: number, fullReady = true, err: string | null = null): string {
    if (!q.trim()) return '';
    if (!fullReady && n === 0 && !err) return 'Loading the guides…';
    const base = n === 0 ? `No guides match “${q.trim()}”` : `${n} of ${GUIDES.length} guides`;
    if (err) return `${base} (titles and summaries only)`;
    if (!fullReady) return `${base} (loading full text…)`;
    return base;
  }
  const countText = $derived(searchCountText(query, hits.length, texts !== null, textsError));
  /** The rail's rows in on-screen order (arrow-key navigation walks this). */
  const railOrder = $derived(searching ? hits.map((h) => h.section.id) : GUIDES.map((g) => g.id));

  // ---- keyboard: ↑/↓/Home/End move through the rail; Enter in search opens ----
  let railEl: HTMLElement | undefined = $state();

  function focusRow(id: string): void {
    railEl?.closest('.side-list')?.querySelector<HTMLElement>(`[data-guide="${CSS.escape(id)}"]`)?.focus();
  }

  function step(from: string | undefined, delta: number | 'first' | 'last'): string | undefined {
    const list = railOrder;
    if (!list.length) return undefined;
    if (delta === 'first') return list[0];
    if (delta === 'last') return list[list.length - 1];
    const i = from ? list.indexOf(from) : -1;
    if (i < 0) return delta > 0 ? list[0] : list[list.length - 1];
    return list[Math.min(Math.max(i + delta, 0), list.length - 1)];
  }

  function onRailKey(e: KeyboardEvent): void {
    // UX #140: never intercept Enter/arrows while an IME candidate is composing.
    if (e.isComposing || e.keyCode === 229 || e.metaKey || e.ctrlKey || e.altKey) return;
    const inSearch = e.target === searchEl;
    // The phone list also contains the film. Keep its native controls and
    // chapter buttons out of the guide list's keyboard navigation. Arrows here
    // open as they go (the list pane's own walk only moves focus).
    if (!inSearch && !(e.target instanceof HTMLElement && e.target.closest('[data-guide]'))) return;
    const moves: Record<string, number | 'first' | 'last'> = { ArrowDown: 1, ArrowUp: -1 };
    if (!inSearch) Object.assign(moves, { Home: 'first', End: 'last' });
    if (inSearch && e.key === 'Enter') {
      const top = railOrder[0];
      if (top) {
        e.preventDefault();
        follow(top);
      }
      return;
    }
    if (inSearch && e.key === 'Escape' && query) {
      e.preventDefault();
      query = '';
      return;
    }
    const mv = moves[e.key];
    if (mv === undefined) return;
    e.preventDefault();
    // The row the key was pressed on (the list pane's own walk may already have
    // moved focus to the next row before this delegated handler runs).
    const current = inSearch ? undefined : ((e.target as HTMLElement).dataset?.guide ?? selectedId);
    const next = inSearch && mv === 1 && !current ? step(undefined, 'first') : step(current, mv);
    if (!next) return;
    // Arrow browsing replaces the history entry (Back leaves the page, not
    // every guide you arrowed past); on a phone it only moves focus.
    if (!viewport.navDrawer) follow(next, true);
    void tick().then(() => focusRow(next));
  }

  const pageSubtitle = 'Guides to every part of Otto, with shortcuts and limits';
</script>

{#snippet row(g: GuideSection, match?: { kind: string; text: string })}
  {@const meta = searching ? (match?.kind !== 'shortcut' && match?.text ? `${g.group} · ${match.text}` : g.group) : viewport.navDrawer ? g.summary : ''}
  <!-- The shared row look (.side-row), drawn here to keep the guide id on the
       row (arrow keys open as they go) and aria-current="page" (a nav). -->
  <div class="side-row" class:two-line={!!meta} class:selected={g.id === selectedId}>
    <button
      type="button"
      class="side-row-main"
      data-side-row
      data-guide={g.id}
      data-testid="guide-row"
      aria-current={g.id === selectedId ? 'page' : undefined}
      onclick={(e) => { if (e.detail) manual('guide'); follow(g.id); }}
      onkeydown={onRailKey}
    >
      <span class="side-row-text">
        <span class="side-row-title" dir="auto">{g.title}</span>
        {#if meta}<span class="side-row-meta" dir="auto">{meta}</span>{/if}
      </span>
      {#if searching && match?.kind === 'shortcut'}
        <span class="side-row-trailing"><span class="keys">{#each splitChord(match.text) as k, i (i)}<kbd>{k}</kbd>{/each}</span></span>
      {/if}
    </button>
  </div>
{/snippet}

<div class="help-page">
  <PageHeader title="Help" subtitle={pageSubtitle}>
    {#snippet actions()}
      {#if FILM && !showFilm && !viewport.navDrawer}
        <button class="btn small ghost" onclick={watchTour} data-label="Watch the tour" data-icon="play">
          <Icon name="play" size={12} /> Watch the tour
        </button>
      {/if}
      {#if selected?.route}
        <button
          class="btn small primary"
          disabled={!openAllowed}
          title={openAllowed ? `Go to ${selected.title}` : `You don’t have access to ${selected.title}. Ask an admin for access.`}
          onclick={(e) => { if (e.detail) manual('module'); if (selected?.route) openModule(selected.route); }}
          data-testid="guide-open-module"
        >
          Open {selected.title}
        </button>
      {/if}
    {/snippet}
  </PageHeader>

  {#if GUIDES.length === 0}
    <PageBody>
      <EmptyState
        variant="page"
        icon="book"
        title="No guides in this build"
        body="The Help guides ship with the app. Reinstall or update Otto to get them back."
      />
    </PageBody>
  {:else}
    <PageBody fill padded={false}>
      <ListDetail module="walkthroughs" name="Guides" open={phoneOpen} onback={backToList} legacy={{ w: 'walkthroughs.listW' }}>
        {#snippet list()}
          <ListPane as="nav" count={searching ? null : GUIDES.length} testid="guides-list">
            {#snippet searchRow()}
              <div class="rail-search" bind:this={railEl}>
                <Icon name="search" size={13} />
                <input dir="ltr"
                  bind:this={searchEl}
                  bind:value={query}
                  type="search"
                  placeholder="Guides, errors and shortcuts…"
                  aria-label="Filter guides"
                  autocomplete="off"
                  spellcheck="false"
                  onkeydown={onRailKey}
                  data-testid="guide-search"
                />
              </div>
              <!-- Always mounted with the list, so the first count after typing
                   is spoken too (a region inserted with its text is silent);
                   the visible count below is plain text. -->
              <span class="sr-only" role="status" data-testid="guide-search-count">{countText}</span>
            {/snippet}

            {#if viewport.navDrawer && filmError}
              <LoadState what="the tour film" variant="compact" empty error={filmError} onretry={loadFilmIndex} />
            {:else if viewport.navDrawer && FILM}
              <div class="rail-film" hidden={searching || phoneOpen}>
                {#if TourFilmLazy.component}
                  {@const Film = TourFilmLazy.component}
                  <Film bind:this={film} film={FILM} {guideIds} paused={searching || phoneOpen} onopenguide={(id, chId) => open(id, false, chId)} />
                {:else}
                  <LoadState what="the tour film" variant="compact" empty loading={!TourFilmLazy.error} error={TourFilmLazy.error} onretry={() => TourFilmLazy.retry()} />
                {/if}
              </div>
            {/if}

            {#if searching}
              {#if textsError}
                <LoadState
                  what="full-text search"
                  variant="compact"
                  error="Full-text search couldn’t load — showing title and summary matches only."
                  empty={false}
                  onretry={loadTexts}
                />
              {/if}
              {#if hits.length === 0}
                {#if texts === null && !textsError}
                  <div class="rail-empty">
                    <p>Searching guide contents…</p>
                  </div>
                {:else}
                  <div class="rail-empty">
                    <p>No guides match “{query.trim()}”.</p>
                    <button class="btn small" onclick={() => { query = ''; searchEl?.focus(); }}>Clear search</button>
                  </div>
                {/if}
              {:else}
                {#if texts === null && !textsError}
                  <p class="rail-pending">Showing title matches while full text loads…</p>
                {/if}
                <SideSection title="{hits.length} of {GUIDES.length} guides" foldable={false}>
                  {#each hits as h (h.section.id)}
                    {@render row(h.section, h.match)}
                  {/each}
                </SideSection>
              {/if}
            {:else}
              {#each grouped as s (s.group)}
                <SideSection title={s.group} count={s.items.length} foldable={false}>
                  {#each s.items as g (g.id)}
                    {@render row(g)}
                  {/each}
                </SideSection>
              {/each}
            {/if}
          </ListPane>
        {/snippet}

        <main class="main" class:phone={viewport.navDrawer} bind:this={mainEl} data-testid="guide-main">
          <div class="column">
            {#if showFilm && !(viewport.navDrawer && !phoneOpen)}
              {#if filmError}
                <LoadState what="the tour film" variant="compact" empty error={filmError} onretry={loadFilmIndex} />
              {:else if TourFilmLazy.component && FILM !== undefined}
                {@const Film = TourFilmLazy.component}
                <Film bind:this={film} film={FILM} {guideIds} onopenguide={(id, chId) => open(id, false, chId)} />
              {:else}
                <LoadState what="the tour film" variant="compact" empty loading={!TourFilmLazy.error} error={TourFilmLazy.error} onretry={() => TourFilmLazy.retry()} />
              {/if}
            {/if}

            {#if selected}
              <article class="guide" data-testid="guide-article" data-guide-id={selected.id}>
                <header class="guide-head">
                  <div class="eyebrow">{selected.group}</div>
                  <h2>{selected.title}</h2>
                  {#if selected.summary}<p class="summary">{selected.summary}</p>{/if}
                  {#if warning}<p class="version-note">{warning}</p>{/if}
                  <div class="guide-options">
                    <label><input type="checkbox" bind:checked={allInstructions} /> Show other platforms and roles</label>
                    {#if selected.route && openAllowed && sidePane.supported && sidePane.fits && !sidePane.route}
                      <button class="btn small" onclick={() => {
                        if (selected?.route) {
                          manual('beside');
                          sidePane.open(selected.route, { label: selected.title });
                        }
                      }}>Open {selected.title} beside guide</button>
                    {/if}
                  </div>
                  {#if hint && context}
                    {@const tip = hint}
                    <div class="guide-options">{context.guideHints[tip]}
                      <button class="btn small ghost" onclick={() => dismissHint(tip)}>Don’t show this hint again</button>
                    </div>
                  {/if}
                  {#if chaptersFor.length > 0}
                    <div class="chapter-links">
                      {#each chaptersFor as ch (ch.id)}
                        <button class="btn small" onclick={() => watchPart(ch.start)} data-testid="guide-watch-part">
                          <Icon name="play" size={12} /> {chaptersFor.length > 1 ? `Watch: ${ch.title}` : 'Watch this part'} · {timeLabel(ch.start)}
                        </button>
                      {/each}
                    </div>
                  {/if}
                </header>
                {#if selected.id === 'getting-started'}
                  {#if updates.length}
                    <details class="revisit">
                      <summary>Changed controls since your last tour</summary>
                      {#each updates as item (item.release)}
                        <p><button class="btn small" onclick={() => openModule(item.route)}>{item.label}</button> {item.text}</p>
                      {/each}
                      <button class="btn small ghost" onclick={finishTour}>Mark changes as seen</button>
                    </details>
                  {/if}
                  {#if StarterGuide.component}
                    {#key JSON.stringify([auth.me?.id, ws.current?.id, ws.current?.root_path, ws.myRole])}
                      <StarterGuide.component />
                    {/key}
                  {:else}
                    <LoadState what="the setup guide" variant="compact" empty loading={!StarterGuide.error} error={StarterGuide.error} onretry={() => StarterGuide.retry()} />
                  {/if}
                {/if}
                {#if texts}
                  <div class="md-body guide-body">{@html html}</div>
                {:else}
                  <LoadState what="the guide" loading={!textsError} error={textsError} empty onretry={loadTexts} />
                {/if}
              </article>
            {:else}
              <EmptyState
                icon="book"
                title="There’s no guide called “{param}”"
                body={viewport.navDrawer
                  ? 'It may have been renamed. Go back to all guides, or start at the beginning.'
                  : 'It may have been renamed. Pick one from the list, or start at the beginning.'}
                actionLabel="Open Getting started"
                onaction={() => open(DEFAULT_GUIDE_ID)}
              />
            {/if}
          </div>
        </main>
      </ListDetail>
    </PageBody>
  {/if}
</div>

<style>
  /* Keep the leading number with “of … guides” in a right-to-left rail. */
  .help-page :global(h3.ssh-title) { unicode-bidi: plaintext; }
  .help-page {
    height: 100%;
    min-height: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }
  .rail-search {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0 8px;
    height: 28px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text-dim);
  }
  .rail-search:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  @media (pointer: coarse) {
    .rail-search {
      height: 38px;
    }
    .rail-search input {
      height: 36px;
    }
  }
  .rail-search input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-m);
  }
  .rail-film {
    padding: 4px 8px 16px;
    margin-bottom: 8px;
    border-bottom: 1px solid var(--separator);
  }
  .rail-empty {
    padding: 16px 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .rail-empty p {
    margin: 0 0 8px;
  }
  .rail-pending {
    margin: 6px 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .version-note { margin: 0; font-size: var(--fs-s); color: var(--warning); overflow-wrap: anywhere; }
  .guide-options { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; font-size: var(--fs-s); color: var(--text-dim); }
  .revisit { font-size: var(--fs-s); line-height: 1.5; margin-block: 12px; }
  .revisit summary { cursor: pointer; }
  .chapter-links {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .guide-body :global([data-guide-match]) {
    background: var(--accent-soft);
    outline: 2px solid var(--accent-soft);
  }
  .guide-body :global(.table-wrap:focus-visible) {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }

  /* ---- main ---- */
  .main {
    flex: 1;
    min-height: 0;
    min-width: 0;
    overflow-y: auto;
    padding: 20px 28px max(48px, var(--fb-clearance, 0px));
  }
  .main.phone {
    padding: 14px 16px max(40px, var(--fb-clearance, 0px));
  }
  .column {
    max-width: 880px;
    display: flex;
    flex-direction: column;
    gap: 24px;
  }
  .guide-head {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
    padding-bottom: 12px;
    border-bottom: 1px solid var(--separator);
  }
  .eyebrow {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .guide-head h2 {
    margin: 0;
    font-size: var(--fs-2xl);
    font-weight: 600;
    letter-spacing: -0.01em;
  }
  .summary {
    margin: 0 0 6px;
    font-size: var(--fs-l);
    color: var(--text-dim);
    line-height: 1.45;
  }

  /* Guide prose on top of the shared .md-body. */
  .guide-body {
    line-height: 1.6;
  }
  .guide-body :global(h2) {
    font-size: var(--fs-l);
    margin: 24px 0 8px;
  }
  .guide-body :global(h3) {
    font-size: var(--fs-m);
    margin: 18px 0 6px;
  }
  .guide-body :global(li) {
    margin: 2px 0;
  }
  .guide-body :global(ul),
  .guide-body :global(ol) {
    padding-inline-start: 22px;
  }
  .guide-body :global(a) {
    color: var(--accent-text);
    text-decoration: none;
  }
  .guide-body :global(a:hover) {
    text-decoration: underline;
  }
  .guide-body :global(.table-wrap) {
    overflow-x: auto;
    margin: 8px 0 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .guide-body :global(table) {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
  }
  .guide-body :global(th) {
    text-align: start;
    font-weight: 600;
    color: var(--text-dim);
    background: var(--surface-2);
    padding: 6px 10px;
  }
  .guide-body :global(td) {
    padding: 6px 10px;
    border-top: 1px solid var(--border);
    vertical-align: top;
  }
  .guide-body :global(.keys-table td:first-child) {
    white-space: nowrap;
    width: 1%;
  }

  /* Key chips (guide tables, prose and the search results). */
  .keys,
  .guide-body :global(.keys) {
    display: inline-flex;
    direction: ltr;
    gap: 2px;
    vertical-align: baseline;
  }
  kbd,
  .guide-body :global(kbd) {
    display: inline-block;
    min-width: 18px;
    padding: 0 4px;
    border: 1px solid var(--border-strong);
    border-bottom-width: 2px;
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
    font-family: var(--font-ui);
    font-size: var(--fs-xs);
    line-height: 17px;
    text-align: center;
  }

  @media (max-width: 1024px), (pointer: coarse) {
    .chapter-links button {
      min-block-size: 44px;
      white-space: normal;
      block-size: auto;
    }
  }
  @media (max-width: 1024px) {
    .main {
      padding-inline: 20px;
    }
  }
</style>
