<script lang="ts">
  // Git module page. Workspace-INDEPENDENT: shows GitKraken-style top-level repo
  // tabs (one per open repo) above the active repo's RepoView. With no tab open
  // it shows a full-width landing — the repo browser/list + "Add Repository"
  // flow + EmptyState. Open repos persist across restarts (global localStorage,
  // via the git store). PR detail (#/git/:id/pr/:n) is still routed; a plain
  // #/git/:id/:tab deep-link opens that repo as a tab.
  import { untrack } from 'svelte';
  import type { Repo, RepoStatusResp } from '../../lib/api/types';
  import { api } from '../../lib/api/client';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { router } from '../../lib/router.svelte';
  import { keyContext } from '../../lib/keys';
  import { gitChordFor } from '../../lib/gitChords';
  import { toasts } from '../../lib/toast.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import GitTabs from './GitTabs.svelte';
  import { focusPath, parseGitRoute } from './gitRoute';
  import { gitPhoneMenu } from './gitPhoneMenu.svelte';
  import { prWorkspace } from './prWorkspaceStore.svelte';
  import { gitBridge } from '../../lib/diff/gitBridge.svelte';
  import { registry } from '../../lib/commands.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const GitLandingLazy = lazyComponent(() => import('./GitLanding.svelte'));
  import { PHONE_MAX, TABLET_MAX, viewport } from '../../lib/stores/viewport.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import type { ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';
  // Off page:git's first load (bundle budget): Customize view and the empty states are rarely used.
  let customize = $state.raw<typeof import('../../lib/components/CustomizeViewButton.svelte') | null>(null);
  void import('../../lib/components/CustomizeViewButton.svelte').then((m) => (customize = m));
  const EmptyStateLazy = lazyComponent(() => import('../../lib/components/EmptyState.svelte'));
  const ReportBacklinkLazy = lazyComponent(() => import('../../lib/components/ReportBacklink.svelte'));
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';

  // The PR detail (+ its review panel, comment threads and merge dialog) is a
  // deep-linked route most Git visits never open: its own chunk (perf R7).
  // Route awareness is limited to PR detail + deep-links into a repo tab.
  // The active repo is driven by the tab store, not the route.
  const activeRepo = $derived(git.allRepos.find((r) => r.id === git.activeRepoId) ?? null);
  const activeStatus = $derived(activeRepo ? (git.statusById[activeRepo.id] ?? null) : null);
  let repoView = $state<{ moreMenuItems: () => MenuItem[]; selectTab: (id: string) => void; openRemotes: () => void; viewState: () => { tab: string; resolving: boolean; conflictFiles: number } } | undefined>();
  let toolbar = $state<{ menuItems: () => MenuItem[] } | undefined>();
  let gitTabs = $state<{ openAddPicker: () => void } | undefined>();
  // The ONE view switch (RepoView owns the views): the page's sections as the
  // shared underline tabs beside the repository switcher. While
  // conflicts are resolved, a "Resolve conflicts" tab is the current one.
  const VIEWS: TabItem[] = [
    { id: 'graph', label: 'History' },
    { id: 'prs', label: 'Pull requests' },
    { id: 'review', label: 'Review' },
  ];
  const customization = {
    pageId: 'git',
    actions: [
      { id: 'switch', label: 'Switch branch' },
      { id: 'fetch', label: 'Fetch' },
      { id: 'pull', label: 'Pull' },
      { id: 'push', label: 'Push' },
      { id: 'branch', label: 'New branch' },
      { id: 'stash', label: 'Stash' },
      { id: 'pop', label: 'Pop' },
      { id: 'changes', label: 'Changes' },
    ],
    get defaultActions() {
      return viewport.navDrawer ? ['pull', 'push', 'stash', 'pop'] : ['switch', 'fetch', 'pull', 'push', 'branch', 'stash', 'pop', 'changes'];
    },
    views: [
      { id: 'graph', label: 'History (Graph)' },
      { id: 'changes', label: 'Changes' },
      ...VIEWS.slice(1),
    ],
    fallbackView: 'graph',
  } satisfies ViewCustomization;
  const pinnedActions = $derived(pagePrefs.pinnedActions(customization.pageId, customization.defaultActions));
  // Header toolbar's stash browser lives here: in PageHeader's actions row the overflow measurer hid it.
  const StashBrowser = lazyComponent(() => import('./StashBrowser.svelte'));
  /** A view picked while the repository still opens: applied once it is there. */
  let earlyTab = $state.raw<{ repo: string; id: string } | null>(null);
  function selectView(id: string): void {
    if (id === 'resolve') return;
    if (repoView) repoView.selectTab(id);
    else if (activeRepo) earlyTab = { repo: activeRepo.id, id };
  }
  $effect(() => {
    const [view, early, repo] = [repoView, earlyTab, activeRepo?.id];
    if (!view || !early) return;
    earlyTab = null;
    if (early.repo === repo) untrack(() => view.selectTab(early.id));
  });
  // The repository view and Focus load with their first use (perf G6): the
  // landing's list of repositories doesn't pay for the graph, the diff
  // viewer and the commit card.
  const RepoViewLazy = lazyComponent(() => import('./RepoView.svelte'));
  // The verbs load with the repo view, not with the landing's list.
  const GitToolbarLazy = lazyComponent(() => import('./GitToolbar.svelte'));
  // Sidebars and splits reduce the actual page width even on a wide monitor.
  let pageWidth = $state(0);
  // Files can leave a phone-width Git pane in a desktop window. Keep all
  // destinations visible without unpinning commands or changing phone routing.
  const narrowPane = $derived(pageWidth > 0 && pageWidth <= PHONE_MAX);
  const compactToolbar = $derived(viewport.navDrawer || (pageWidth > 0 && pageWidth <= TABLET_MAX));
  const FocusViewLazy = lazyComponent(() => import('./FocusView.svelte'));
  // The Add repository sheet loads on first open.
  const AddRepoSheetLazy = lazyComponent(() => import('./AddRepoSheet.svelte'));
  let stashesRepo = $state<string | null>(null);

  // Focus (my PRs + my Jira work across every repo) is a PAGE-level view, not
  // a repo sub-tab, and it lives in the URL (gitRoute.ts): the Focus entry
  // pinned before the repo tabs goes to #/git/focus; a repo tab, the Git
  // crumb, a repo link inside Focus or Back leave it. The legacy
  // #/git/<repo>/focus opens that repo, then Focus.
  const route = $derived(parseGitRoute(router.parts));
  const focusView = $derived(route.focus);
  function setFocus(on: boolean): void {
    router.go(focusPath(on));
  }

  // add repo sheet
  let addOpen = $state(false);
  let addMode: 'register' | 'clone' | 'browse' = $state('register');

  function reopenClosedRepoTab(): void {
    const id = git.reopenLastClosedRepoTab();
    if (id && router.parts[0] === 'git' && router.parts.length > 1) router.go('git');
  }

  const isPageActive = usePageActive();
  // Gate live repo status refreshes to while the Git page is active; returning
  // to Git flushes any `liveDirty` repos that changed while off-page (IU-1).
  $effect(() => {
    if (!isPageActive()) return;
    return git.enterLiveSurface();
  });
  // ⌘K: adding a repository and reopening closed repo tabs (the open repo's
  // verbs come from GitToolbar).
  $effect(() => {
    if (!isPageActive()) return;
    const lastClosed = git.lastClosedRepoTab;
    const closedName = lastClosed ? git.allRepos.find((r) => r.id === lastClosed.repoId)?.name : null;
    return registry.register('git', [
      { id: 'git.add-local', title: 'Add a local repository…', group: 'Git', keywords: 'register folder repo', run: () => { addMode = 'register'; addOpen = true; } },
      { id: 'git.clone', title: 'Clone a repository…', group: 'Git', keywords: 'remote url github bitbucket gitlab', run: () => { addMode = 'clone'; addOpen = true; } },
      ...(lastClosed
        ? [{
            id: 'git.reopen-tab',
            title: closedName ? `Reopen closed repository tab (${closedName})` : 'Reopen closed repository tab',
            group: 'Git',
            keywords: 'reopen undo restore closed tab repo',
            shortcut: '⌘⇧T',
            run: reopenClosedRepoTab,
          }]
        : []),
    ]);
  });

  // ── Load the GLOBAL repo list + restore open tabs (once, on mount) ─────────
  // Workspace-independent: the page does NOT re-load when the active workspace
  // changes. `restoreOpenTabs` prunes ids that no longer exist. Guarded so it
  // runs a single time even if the effect re-fires.
  let restored = false;
  // A failed list load is `git.allReposError` (the store keeps the last known
  // list), so the landing shows Retry instead of "No repositories yet" — an
  // empty state one click from registering a duplicate.
  async function retryRepos(): Promise<void> {
    await git.loadAllRepos(true);
    if (git.allReposLoaded) await git.initializeOpenTabs();
  }
  $effect(() => {
    if (restored) return;
    restored = true;
    void git.initializeOpenTabs();
  });

  // CRITICAL: `openRepoTab` WRITES subTab/activeRepoId/openRepoIds (fresh refs via
  // spread) AND reads them — and this effect tracks those reads — so calling it
  // bare here is a read→write→re-run INFINITE LOOP that froze the whole app on the
  // back-from-PR navigation. `untrack` the mutation so the effect only re-runs when
  // the route (its real deps, read above the untrack) changes.
  $effect(() => {
    const r = route;
    const known = r.repo != null && git.allRepos.some((x) => x.id === r.repo);
    // A PR deep link opens that PR as a tab of the repo's PR workspace.
    if (r.repo && r.pr && known) {
      const n = Number(router.parts[3]);
      untrack(() => {
        git.openRepoTab(r.repo!, 'prs');
        if (Number.isInteger(n) && n > 0) prWorkspace.reveal(r.repo!, n);
        router.replace('git');
      });
      return;
    }
    if (r.repo && !r.pr && known) {
      untrack(() => {
        openRepoTab(r.repo!, r.tab ?? undefined);
        if (r.legacyFocus) router.replace(focusPath(true));
      });
    }
  });

  // A deep link to an id /git/repos doesn't list (a duplicate row it
  // dropped, a removed repo): open the registered repo at the same path,
  // else say so — never leave the previous repo on screen under that URL.
  let missingRepo = $state<string | null>(null);
  $effect(() => {
    const r = route;
    if (!r.repo || !git.allReposLoaded || git.allRepos.some((x) => x.id === r.repo)) {
      missingRepo = null;
      return;
    }
    const id = r.repo;
    untrack(() =>
      void api.get<Repo>(`/repos/${id}`).then(
        (dup) => {
          // The user may have moved on while this was in flight.
          if (router.parts[0] !== 'git' || router.parts[1] !== id) return;
          const same = git.allRepos.find((x) => x.path === dup.path);
          if (same) router.replace(['git', same.id, ...router.parts.slice(2)].join('/'));
          else missingRepo = id;
        },
        () => (missingRepo = id),
      ),
    );
  });
  const notFound = $derived(missingRepo !== null && route.repo === missingRepo);

  // Phone, a pull request / file / graph pushed from its list: the header
  // says "‹ Pull requests · #482 title" (the ListDetail's title) and the
  // repository switcher moves under ⋯, as on the list page.
  const pushed = $derived(viewport.navDrawer && !!pageNav.back);
  const phoneMenuOnly = $derived(viewport.navDrawer && !!pageNav.listPage);
  const phoneHistory = $derived(viewport.isPhone && !viewport.short && repoView?.viewState().tab === 'graph' && !repoView?.viewState().resolving);
  /** Phone: the title's repo switcher — Focus, the open repos, any other, add. */
  function phoneRepoMenu(e: MouseEvent): void {
    const byId = new Map(git.allRepos.map((r) => [r.id, r]));
    const openIds = new Set(git.openRepoIds);
    const open = git.openRepoIds.map((id) => byId.get(id)).filter((r): r is NonNullable<typeof r> => !!r);
    const rest = git.allRepos.filter((r) => !openIds.has(r.id));
    ctxMenu.show(e, [
      { label: 'Focus', icon: 'zap', checked: focusView, pinned: true, action: () => setFocus(true) },
      ...open.map((r) => ({ label: r.name, icon: 'branch', checked: !focusView && r.id === git.activeRepoId, pinned: true, action: () => openRepo(r.id) })),
      { label: 'Close this tab', icon: 'x', pinned: true, disabled: !activeRepo || focusView, action: () => activeRepo && git.closeRepoTab(activeRepo.id) },
      { label: 'Add or clone a repository…', icon: 'plus', pinned: true, action: () => { addMode = 'register'; addOpen = true; } },
      ...(rest.length ? [{ separator: true }] : []),
      ...rest.map((r) => ({ label: r.name, icon: 'branch', action: () => openRepo(r.id) })),
    ], rest.length > 8 ? { filter: true, filterPlaceholder: 'Open a repository…', maxVisible: 12 } : undefined);
  }

  // A phone list page draws the list pane's header in this one row: the
  // repository switcher (the title) moves under its ⋯ (gitPhoneMenu); the
  // header's tabs slot keeps the view switch reachable.
  $effect(() =>
    gitPhoneMenu.set(() => {
      const byId = new Map(git.allRepos.map((r) => [r.id, r]));
      const open = git.openRepoIds.map((id) => byId.get(id)).filter((r): r is NonNullable<typeof r> => !!r);
      return [
        {
          label: 'Repository',
          icon: 'branch',
          children: [
            { label: 'Focus', icon: 'zap', checked: focusView, action: () => setFocus(true) },
            ...open.map((r) => ({ label: r.name, icon: 'branch' as const, checked: !focusView && r.id === git.activeRepoId, action: () => openRepo(r.id) })),
            { separator: true },
            { label: 'Add or clone a repository…', icon: 'plus', action: () => { addMode = 'register'; addOpen = true; } },
          ],
        },
      ];
    }),
  );

  function openRepoTab(repoId: string, explicitView?: string): void {
    let view = explicitView;
    if (view === undefined && !git.openRepoIds.includes(repoId)) {
      view = pagePrefs.defaultView(customization.pageId, customization.fallbackView, customization.views);
    }
    git.openRepoTab(repoId, view);
    // The graph hosts the working tree panel. Keep any existing file or composer request.
    if (view === 'changes' && git.wipRequest?.repoId !== repoId) git.requestWip(repoId);
  }

  function openRepo(repoId: string, explicitView?: string): void {
    openRepoTab(repoId, explicitView);
    // Drop any lingering deep-link route so the tab UI fully owns navigation.
    if (router.parts[0] === 'git' && router.parts.length > 1) router.go('git');
  }

  function cycleRepoTab(dir: 1 | -1): void {
    const ids = git.openRepoIds;
    if (ids.length === 0) return;
    const idx = git.activeRepoId ? ids.indexOf(git.activeRepoId) : -1;
    const next = ids[(idx + dir + ids.length) % ids.length];
    if (next) openRepo(next);
  }

  // Git page-scoped tab chords: ⌘W (active PR tab on prs, else active repo tab),
  // ⌃Tab / ⌃⇧Tab / ⌘[ / ⌘] (cycle repo tabs), ⌃1–9 (jump to repo tab N), ⌘T (repo picker).
  $effect(() => {
    const claim = (e: KeyboardEvent): boolean => {
      if (router.module !== 'git' || ui.overlayOpen) return false;
      if (e.ctrlKey && !e.metaKey && !e.altKey && e.key === 'Tab') {
        e.preventDefault();
        cycleRepoTab(e.shiftKey ? -1 : 1);
        return true;
      }
      if (e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey && e.key >= '1' && e.key <= '9') {
        e.preventDefault();
        const target = git.openRepoIds[Number(e.key) - 1];
        if (target) openRepo(target);
        return true;
      }
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === 't') {
        if (!git.lastClosedRepoTab) return false;
        e.preventDefault();
        reopenClosedRepoTab();
        return true;
      }
      // G-545: the daily verbs (lib/gitChords.ts) run the open repo's ⌘K entries.
      const chord = gitChordFor(e);
      const verb = chord ? registry.all.find((c) => c.id === chord) : undefined;
      if (verb) {
        e.preventDefault();
        if (verb.disabled) toasts.info(verb.title, verb.detail);
        else void verb.run();
        return true;
      }
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return false;
      const k = e.key.toLowerCase();
      if (k === 'w') {
        if (!activeRepo || focusView) return false;
        e.preventDefault();
        if (git.subTabFor(activeRepo.id) === 'prs') {
          const prTabs = prWorkspace.tabs(activeRepo.id);
          if (prTabs.active !== null) {
            prWorkspace.requestClose(activeRepo.id, prTabs.active);
            return true;
          }
        }
        git.closeRepoTab(activeRepo.id);
        return true;
      }
      if (k === 't') {
        e.preventDefault();
        if (gitTabs) gitTabs.openAddPicker();
        else { addMode = 'register'; addOpen = true; }
        return true;
      }
      if (e.key === '[' || e.key === ']') {
        e.preventDefault();
        cycleRepoTab(e.key === '[' ? -1 : 1);
        return true;
      }
      return false;
    };
    keyContext.pageChords = claim;
    return () => {
      if (keyContext.pageChords === claim) keyContext.pageChords = null;
    };
  });

</script>

{#snippet repoViews()}
  {#if activeRepo && !focusView && !notFound}
    {@const v = repoView?.viewState() ?? { tab: earlyTab?.repo === activeRepo.id ? earlyTab.id : 'graph', resolving: false, conflictFiles: 0 }}
    <Tabs label="{activeRepo?.name ?? 'Repository'} views" tabs={v.resolving ? [...VIEWS, { id: 'resolve', label: 'Resolve conflicts', count: v.conflictFiles || undefined }] : VIEWS}
      value={v.resolving ? 'resolve' : v.tab} onchange={selectView} />
  {/if}
{/snippet}

{#snippet desktopTabs()}
  <div class="git-header-tabs">
    <GitTabs bind:this={gitTabs} embedded focus={focusView} ontogglefocus={() => setFocus(!focusView)} onopen={openRepo} onadd={(mode) => { addMode = mode; addOpen = true; }} />
  </div>
{/snippet}

{#snippet viewTabs()}
  <div class="rv-tabs git-views">{@render repoViews()}</div>
{/snippet}

{#snippet repoToolbar(variant: 'header' | 'menu' | 'row')}
  {#if activeRepo && !focusView && !notFound && activeStatus && GitToolbarLazy.component}
    {@const repoId = activeRepo.id}
    {@const GitToolbar = GitToolbarLazy.component}
    {#key repoId}
      <GitToolbar
        {variant}
        bind:this={toolbar}
        {repoId}
        status={activeStatus}
        pinnedActions={viewport.isTablet ? pinnedActions.filter((v) => v !== 'stash' && v !== 'pop') : pinnedActions}
        compact={variant !== 'row' && compactToolbar}
        accent
        oncompose={() => openRepo(repoId, 'changes')}
        onstatus={(status) => git.setStatus(repoId, status)}
        onrefresh={() => gitBridge.refreshGraph(repoId)}
        onbrowsestashes={() => (stashesRepo = repoId)}
        onmanageremotes={() => repoView?.openRemotes()}
      />
    {/key}
  {/if}
{/snippet}

  <div class="gitpage" bind:clientWidth={pageWidth}>
    <PageHeader
      title={focusView ? 'Focus' : 'Git'}
      crumbs={focusView ? [{ label: 'Git', onclick: () => setFocus(false) }] : []}
      class="git-header"
      navigation={viewport.navDrawer ? undefined : desktopTabs}
      tabs={activeRepo && !focusView && !notFound ? viewTabs : undefined}
      tabsPlacement={viewport.navDrawer || narrowPane ? 'below' : 'inline'}
      tabsMin={compactToolbar ? 0.32 : 0.24}
      more={viewport.navDrawer || (activeRepo && !focusView && !notFound) ? () => [
        ...(activeRepo && !focusView && !notFound ? [
          ...(toolbar?.menuItems() ?? []),
          ...(toolbar ? [{ separator: true }] : []),
          ...(repoView?.moreMenuItems() ?? []),
          ...(pushed ? gitPhoneMenu.items() : []),
        ] : []),
        ...(phoneMenuOnly && customize ? [{ label: 'Customize view', icon: 'sliders', children: customize.customizeViewItems(customization) }] : []),
      ] : undefined}
    >
      {#snippet titleContent()}
        {#if pushed}
          <!-- Phone, an item pushed from a list: the repository switcher is under ⋯. -->
          {activeRepo?.name ?? 'Git'}
        {:else if viewport.navDrawer}
          <!-- Phone: the repo is the title (a switcher), so the header stays one row. -->
          <button type="button" class="git-phone-repo" aria-haspopup="menu" data-testid="git-phone-repo" onclick={phoneRepoMenu}>
            <span class="git-phone-repo-name">{focusView ? 'Focus' : (activeRepo?.name ?? 'Git')}</span><Icon name="chevronDown" size={14} />
          </button>
        {:else}
          {focusView ? 'Focus' : 'Git'}
        {/if}
      {/snippet}
      {#snippet actions()}
        {#if !viewport.navDrawer}{@render repoToolbar('header')}{/if}
        {#if !phoneMenuOnly && customize}<customize.default {...customization} />{/if}
      {/snippet}
    </PageHeader>
    {#if route.pr || (activeRepo && git.subTabFor(activeRepo.id) === 'prs')}
      <LazyMount lazy={ReportBacklinkLazy} what="the report link" quiet />
    {/if}

    <!-- The phone header belongs to the repository switcher. History has
         room for touch actions in portrait. Short screens use the menu. -->
    {#if viewport.navDrawer}{@render repoToolbar(phoneHistory ? 'row' : 'menu')}{/if}

    {#if stashesRepo}{@const sid = stashesRepo}
      <LazyMount lazy={StashBrowser} what="the stash browser" quiet onerror={() => (stashesRepo = null)} props={{ repoId: sid, onclose: () => (stashesRepo = null), onchanged: (st: RepoStatusResp) => { git.setStatus(sid, st); gitBridge.refreshGraph(sid); } }} />
    {/if}

    {#if notFound}
      <PageBody>
        <LazyMount lazy={EmptyStateLazy} what="this page" quiet props={{ variant: 'page', icon: 'branch', title: 'Repository not found', body: 'This link names a repository that isn’t registered — it may have been removed.', actionLabel: 'Show repositories', onaction: () => router.go('git') }} />
      </PageBody>
    {:else if focusView}
      <PageBody fill padded={false}>
        <div class="landing-focus">
          <LazyMount lazy={FocusViewLazy} what="Focus" />
        </div>
      </PageBody>
    {:else if activeRepo}
      {#key activeRepo.id}
        <PageBody fill padded={false}>
        <div class="gitpage-body">
          {#if RepoViewLazy.component}
          {@const RepoView = RepoViewLazy.component}
          <RepoView
            repo={activeRepo}
            tab={git.subTabFor(activeRepo.id)}
            bind:this={repoView}
            onTab={(t) => git.setSubTab(activeRepo.id, t)}
          />
          {:else}
            <LoadState what={activeRepo.name} variant="page" loading={!RepoViewLazy.error} error={RepoViewLazy.error} rows={5} onretry={() => RepoViewLazy.retry()} />
          {/if}
        </div>
        </PageBody>
      {/key}
    {:else}
      <!-- ── Compact, centered hub (no tab open). Adding/opening also live in
           the + tab, so this is just a tidy launcher, not a separate screen. ── -->
      <PageBody>
        <LoadState
          what="repositories"
          variant="page"
          loading={!git.allReposLoaded && (git.loading || !git.allReposError)}
          error={git.allReposError}
          empty={git.allRepos.length === 0}
          rows={3}
          onretry={() => void retryRepos()}
        >
          {#snippet emptyView()}
            <LazyMount lazy={EmptyStateLazy} what="this page" quiet props={{ variant: 'page', icon: 'branch', title: 'No repositories yet', body: 'Register an existing local repo or clone one from GitHub, Bitbucket or GitLab.', actionLabel: 'Add repository', actionIcon: 'plus', onaction: () => (addOpen = true) }} />
          {/snippet}
          <LazyMount lazy={GitLandingLazy} what="repositories" variant="page" props={{ onopen: openRepo }} />
        </LoadState>
      </PageBody>
    {/if}
  </div>

{#if addOpen}
  <LazyMount lazy={AddRepoSheetLazy} what="the Add repository sheet" quiet onerror={() => (addOpen = false)} props={{ mode: addMode, onclose: () => (addOpen = false), onregistered: openRepo }} />
{/if}

<style>
  /* Full-bleed: tabs + active repo / landing fill the whole center column.
     No `.page` max-width or reserved right column. */
  .gitpage {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    font-variant-numeric: tabular-nums;
  }
  /* The phone reader supplies its own sticky return control and file name. */
  .gitpage:has(:global(.pr-reading)) :global(:is(.git-header, .prd-tabs-row, .prw-tabs)) { display: none; }
  .gitpage :global(.page-header-bar.compact-top) { --ph-h: 46px; }
  .gitpage :global(.git-header.phone-top .ph-title-block) { flex: 0 1 auto; }
  .gitpage :global(.git-header:not(.phone-top) .ph-title-block) { flex: none; min-inline-size: max-content; }
  .gitpage :global(.git-header .cust-lbl) { display: none; }
  .gitpage :global(.git-header .customize-btn) { padding-inline: 6px; }
  .git-header-tabs, .git-views {
    display: flex;
    flex: 1 1 auto;
    min-inline-size: 0;
    align-items: center;
  }
  .gitpage :global(.ph-navigation) { background: transparent; }
  @media (min-width: 1025px) and (pointer: fine) {
    .gitpage :global(.git-header:not(.desktop-pad) .ph-navigation) { min-block-size: 36px; }
    .gitpage :global(.git-header:has(.ph-navigation) .ph-row) { block-size: 46px; }
  }
  .gitpage :global(.git-header .ph-tabs-inline) { flex-shrink: 1; }
  /* Touch: the header's ⋯ is finger-sized (44 px). */
  @media (pointer: coarse) {
    .gitpage :global(.ph-more) { min-inline-size: 44px; min-block-size: 44px; }
  }
  .git-phone-repo {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    min-height: 44px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    cursor: pointer;
  }
  .git-phone-repo-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .gitpage-body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  /* Focus view opened from the landing (no repo tab): slim header + the view. */
  .landing-focus {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
</style>
