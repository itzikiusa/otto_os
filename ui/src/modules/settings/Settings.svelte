<script lang="ts">
  import { rowMenu as rowMenuKeys } from '../../lib/rowMenu';
  // Settings layout: subnav + routed page (#/settings/<page>). The section
  // list itself lives in ./sections.ts (labels, groups, keywords, access) so
  // the nav, each page title and the ⌘K "Settings: …" commands can't drift.
  import { router } from '../../lib/router.svelte';
  import { useOwnRouteParts, usePageActive } from '../../lib/pageActive.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { onDestroy } from 'svelte';
  import PageHeader, { type PageHeaderHost } from '../../lib/components/PageHeader.svelte';
  import CustomizeViewButton, { type ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent, type LazyComponent } from '../../lib/lazy-component.svelte';
  import { setContext, tick, untrack, type Component, type Snippet } from 'svelte';
  import {
    SETTINGS_GROUPS,
    availableSections,
    canOpenSection,
    inDesktopApp,
    filterSections,
    findSection,
    groupLabel,
    matchedSetting,
    settingLink,
    SETTING_LINKS,
    SETTING_LINK_EVENT,
    type SettingLink,
    movedSections,
    type SettingsSection,
    type SettingsSectionId,
  } from './sections';
  import { SCOPE_LABEL, scopeDescription } from './scopeDescription';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import PhoneBack from '../../lib/components/side/PhoneBack.svelte';
  import { HEADER_HOST, pageNav } from '../../lib/components/side/pageNav.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { daemonStatus } from './daemonStatus.svelte';
  import { settingsReturn } from '../../lib/stores/settingsReturn.svelte';
  import { settingsUi } from './settingsUiState.svelte';

  // As a sheet over another page (Threads' footer ⚙), Settings keeps its own
  // section instead of routing, and ✕ closes the sheet.
  let { sheet = null }: { sheet?: { onclose: () => void } | null } = $props();

  // The section nav is the page's list pane (ListDetail, 240 px). On a phone
  // (and a phone on its side) it is two levels, like iOS Settings: the grouped
  // list (with the filter) is the page, a section is pushed with "‹ Settings"
  // in its page header. A deep link (#/settings/<id>) opens the section
  // pushed; bare #/settings is the list. Back keeps the section (marked).
  let phoneOpen = $state(false);

  // Explicit exit: go back to where you were, or home (Agents) if there's no
  // history — so you don't have to click another module to leave Settings.
  async function exit(): Promise<void> {
    if (sheet) {
      if (!(await router.mayChangeWorkspace())) return;
      sheet.onclose();
    } else if (router.canBack) router.back();
    else router.go('agents');
  }
  async function goPage(id: string): Promise<void> {
    if (sheet) {
      if (id !== pageId && !(await router.mayChangeWorkspace())) return;
      sheetTarget = undefined;
      phoneOpen = true;
      settingsUi.sheetPage = id;
    } else {
      phoneOpen = true;
      router.go(`settings/${id}`);
    }
  }
  // Desktop / tablet: ONE header across the page (design.md §7.16) — the
  // section's own PageHeader is drawn above the nav and the section as
  // "Settings / <section>", with the nav's ⋯ rows in its ⋯; the nav starts
  // with its filter. A phone keeps the two levels (and a sheet its own head).
  let hostedBar = $state.raw<Snippet | null>(null);
  setContext<PageHeaderHost>(HEADER_HOST, {
    get active() {
      return !viewport.navDrawer && !sheet;
    },
    crumbs: [{ label: 'Settings', onclick: () => router.go('settings') }],
    customize,
    more: () => [
      ...(pageNav.show ? [] : [{ label: 'Hide Settings', icon: 'sidebar' as const, hint: '⌘B', action: () => pageNav.toggle?.() }]),
      ...paneMenu(),
    ],
    claim(bar) {
      hostedBar = bar;
      return () => {
        if (hostedBar === bar) hostedBar = null;
      };
    },
  });
  /** The nav's ⋯ (after Hide Settings ⌘B). */
  function paneMenu(): MenuItem[] {
    return sheet ? [] : [{ label: 'Close settings', icon: 'x', hint: '⌘⇧←', action: exit }];
  }

  // Root sees a dot on Trust & safety while secrets sit unencrypted (one
  // cached read shared with the status bar chip; never polled).
  $effect(() => {
    daemonStatus.ensureSecrets(auth.me?.id, auth.isRoot);
  });
  const warnSecrets = (s: SettingsSection): boolean => s.id === 'trust-safety' && daemonStatus.secretsUnencrypted;

  // The section components, keyed by registry id — the only per-section thing
  // that needs Svelte. The Record type makes a new registry entry without a
  // view a compile error. Each section is a lazy chunk (one promise each, see
  // lib/lazy-component.svelte.ts): a static map dragged all 28 into the
  // Settings chunk — CodeMirror via Context Library, the whole Database store
  // via Appearance — for a page that shows one section at a time.
  const VIEWS: Record<SettingsSectionId, LazyComponent<Component>> = {
    appearance: lazyComponent(() => import('./Appearance.svelte')),
    'session-names': lazyComponent(() => import('./SessionNames.svelte')),
    notifications: lazyComponent(() => import('./Notifications.svelte')),
    snipping: lazyComponent(() => import('./SnipSettings.svelte')),
    clipboard: lazyComponent(() => import('./ClipboardSettings.svelte')),
    'keep-awake': lazyComponent(() => import('./KeepAwakeSettings.svelte')),
    threads: lazyComponent(() => /* ui-guards: allow — Threads owns its prefs section (its stores) */ import('../threads/ThreadsSettings.svelte')),
    browser: lazyComponent(() => import('./BrowserSettings.svelte')),
    tokens: lazyComponent(() => import('./PersonalAccessTokens.svelte')),
    'remote-computers': lazyComponent(() => import('./RemoteComputers.svelte')),
    'git-accounts': lazyComponent(() => import('../git/GitAccounts.svelte')),
    jira: lazyComponent(() => import('./IssueAccounts.svelte')),
    'sign-ins': lazyComponent(() => import('./SignIns.svelte')),
    channels: lazyComponent(() => import('./Channels.svelte')),
    'mcp-servers': lazyComponent(() => import('./McpServers.svelte')),
    'language-servers': lazyComponent(() => import('./LanguageServers.svelte')),
    'phone-access': lazyComponent(() => import('./PhoneAccess.svelte')),
    sharing: lazyComponent(() => import('./EmailSenderSetup.svelte')),
    'agent-accounts': lazyComponent(() => import('./AgentAccounts.svelte')),
    providers: lazyComponent(() => import('./Providers.svelte')),
    'context-soul': lazyComponent(() => import('./ContextSoul.svelte')),
    'self-improvement': lazyComponent(() => import('./SelfImprovement.svelte')),
    insights: lazyComponent(() => import('./InsightsSettings.svelte')),
    skills: lazyComponent(() => import('./SkillsLibrary.svelte')),
    'skill-eval': lazyComponent(() => import('./SkillEvalSettings.svelte')),
    'context-library': lazyComponent(() => import('./ContextLibrary.svelte')),
    daemon: lazyComponent(() => import('./Daemon.svelte')),
    updates: lazyComponent(() => import('./UpdatesSettings.svelte')),
    plugins: lazyComponent(() => import('./PluginsSettings.svelte')),
    'trust-safety': lazyComponent(() => import('./TrustSafety.svelte')),
    logs: lazyComponent(() => import('./Logs.svelte')),
    backup: lazyComponent(() => import('./BackupRestore.svelte')),
    storage: lazyComponent(() => import('./StorageSettings.svelte')),
    users: lazyComponent(() => import('./Users.svelte')),
    'access-groups': lazyComponent(() => import('./AccessGroups.svelte')),
    sessions: lazyComponent(() => import('./AdminSessions.svelte')),
  };

  const pageActive = usePageActive();
  const settingsParts = useOwnRouteParts('settings', () => router.parts, pageActive);
  const sections = $derived(availableSections(auth));
  const customization = $derived({
    pageId: 'settings',
    views: sections.map(({ id, label }) => ({ id, label })),
    fallbackView: 'appearance',
  } satisfies ViewCustomization);
  const rawId = $derived(sheet ? settingsUi.sheetPage : (settingsParts()[1] ?? ''));
  // Accept both the section/control URL and the short control alias.
  const alias = $derived(!sheet && !settingsParts()[2] ? settingLink(rawId) : undefined);
  const routedId = $derived(alias?.section ?? rawId);
  let sheetTarget = $state.raw<SettingLink | undefined>();
  const target = $derived(sheet ? sheetTarget : alias ?? settingLink(settingsParts()[2] ?? ''));
  let focusRequest = $state(0);
  let quickSetting = $state<SettingLink | null>(null);
  const openingView = $derived.by(() => {
    if (sheet || !pageActive() || (routedId && !router.remembered)) return '';
    const { pageId, views } = customization;
    // Changing a preference in the open header applies on the next visit.
    return untrack(() => pagePrefs.defaultView(pageId, '', views));
  });
  const pageId = $derived(openingView || routedId || customization.fallbackView);
  const wideSection = $derived(['access-groups', 'users', 'sessions', 'logs'].includes(pageId));
  $effect(() => {
    phoneOpen = !!(target || routedId || openingView);
    if (pageActive() && openingView && routedId && openingView !== routedId) untrack(() => router.replace(`settings/${openingView}`));
  });
  const section = $derived(findSection(pageId));
  // A routed section is openable, known-but-forbidden (a stale link or a role
  // change) or unknown — the last two get an explicit empty state instead of
  // silently rendering Appearance with nothing selected in the nav.
  const View = $derived(section && canOpenSection(section, auth) ? VIEWS[section.id] : null);

  // Grouped like the main sidebar (a macOS source list); sections the role
  // can't open are simply absent.
  const groups = $derived(
    SETTINGS_GROUPS.map((g) => ({ ...g, items: sections.filter((s) => s.group === g.id) })).filter(
      (g) => g.items.length > 0,
    ),
  );

  // ---- filter ----
  // Typing narrows the nav to a flat, ranked result list (label matches
  // first, group as dim detail); Enter opens the first result, ↓ walks into
  // the results, Esc clears.
  let filterEl = $state<HTMLInputElement | null>(null);
  let listEl = $state<HTMLDivElement | null>(null);
  const results = $derived(settingsUi.query.trim() ? filterSections(sections, settingsUi.query) : null);

  const elsewhere = $derived(!sheet && results ? filterSections(movedSections(auth), settingsUi.query) : []);
  const showUsage = $derived(!sheet && !!results && 'usage'.includes(settingsUi.query.trim().toLowerCase()) &&
    (auth.isRoot || auth.can('usage', 'view')));
  const otherCount = $derived(elsewhere.length + Number(showUsage));
  const resultsStatus = $derived.by(() => {
    if (!results) return '';
    const count = results.length + otherCount;
    return count === 0 ? 'No results' : count === 1 ? '1 result' : `${count} results`;
  });
  // A group search often repeats the same trailing label on every row.
  // Show it once in the sticky header without disturbing relevance order.
  const commonGroup = $derived(
    results && results.length > 1 && results.every(s => s.group === results[0].group)
      ? groupLabel(results[0].group)
      : '',
  );
  $effect(() => {
    if (!sheet && View && !section?.movedTo) settingsReturn.lastPage = pageId;
  });
  // ListPane owns scrolling. Keep the last position across module handoffs.
  $effect(() => {
    const pane = listEl?.parentElement;
    if (!pane || sheet) return;
    untrack(() => {
      if (settingsReturn.restoreFocus) {
        const match = listEl?.querySelector<HTMLButtonElement>(`[data-target="${settingsReturn.restoreFocus}"]`);
        (match ?? filterEl)?.focus({ preventScroll: true });
        settingsReturn.restoreFocus = '';
      }
      pane.scrollTop = settingsUi.listTop;
      // A deep link can open a section far down the list: keep its row in view.
      listEl?.querySelector('[aria-current="page"]')?.scrollIntoView({ block: 'nearest' });
    });
    const remember = () => { settingsUi.listTop = pane.scrollTop; };
    pane.addEventListener('scroll', remember);
    return () => pane.removeEventListener('scroll', remember);
  });
  function open(s: SettingsSection, link = settingLink(settingsUi.query)): void {
    if (link?.section === s.id && canOpenSection(s, auth)) {
      // Preserve the current form, its scroll position and leave guards.
      // The same control is available inside a sheet without changing routes.
      if (pageId !== s.id && (sheet || !viewport.navDrawer || phoneOpen)) {
        quickSetting = link;
      } else if (sheet || (target === link && pageId === s.id)) {
        if (sheet) sheetTarget = link;
        phoneOpen = true;
        focusRequest++;
      } else {
        router.go(`settings/${link.section}/${link.id}`);
      }
      return;
    }
    goPage(s.id);
  }

  $effect(() => {
    function activate(event: Event) {
      if (event.defaultPrevented || (!sheet && router.parts[0] !== 'settings')) return;
      const id: unknown = (event as CustomEvent).detail;
      const link = typeof id === 'string' ? settingLink(id) : undefined;
      const section = sections.find(s => s.id === link?.section);
      if (!link || !section) return;
      event.preventDefault();
      open(section, link);
    }
    window.addEventListener(SETTING_LINK_EVENT, activate);
    return () => window.removeEventListener(SETTING_LINK_EVENT, activate);
  });

  function backToList(): void {
    phoneOpen = false;
    if (target?.section === pageId) void tick().then(() => filterEl?.focus({ preventScroll: true }));
  }

  // Only edits reset the scroll position. Returning from another module
  // should still restore the previous position in the filtered list.
  function setFilter(value: string): void {
    settingsUi.query = value;
    const pane = listEl?.parentElement;
    if (!pane) return;
    if (value.trim()) pane.scrollTop = 0;
    else void tick().then(() => {
      listEl?.querySelector('[aria-current="page"]')?.scrollIntoView({ block: 'nearest' });
    });
  }

  function clearFilter(): void {
    setFilter('');
    filterEl?.focus();
  }

  function firstItem(): HTMLButtonElement | null {
    return listEl?.querySelector<HTMLButtonElement>('.settings-nav-item') ?? null;
  }

  function onFilterKey(e: KeyboardEvent): void {
    if (e.isComposing) return;
    if (e.key === 'Enter') {
      const first = results && firstItem();
      if (first) {
        e.preventDefault();
        // A synthetic click makes a modal restore focus to the result row
        // instead of the keyboard user's actual trigger, the search field.
        if (results?.[0] && settingLink(settingsUi.query)?.section === results[0].id) open(results[0]);
        else first.click();
      }
    } else if (e.key === 'Escape') {
      // Esc clears first; a second Esc leaves the field.
      e.preventDefault();
      e.stopPropagation();
      if (settingsUi.query) clearFilter();
      else filterEl?.blur();
    } else if (e.key === 'ArrowDown') {
      const first = firstItem();
      if (first) {
        e.preventDefault();
        first.focus();
      }
    }
  }

  // The rows walk with the list pane's keys (use:listNav); on top of that ↑
  // from the first row returns to the filter, and typing a character on a row
  // carries it into the filter.
  function onListKey(e: KeyboardEvent): void {
    if (e.isComposing) return;
    if (e.key === 'ArrowUp' && e.currentTarget === firstItem()) {
      e.preventDefault();
      filterEl?.focus();
    } else if (e.key === 'Escape' && settingsUi.query) {
      e.preventDefault();
      e.stopPropagation();
      clearFilter();
    } else if (e.key.length === 1 && e.key !== ' ' && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      setFilter(settingsUi.query + e.key);
      filterEl?.focus();
    }
  }

  function rowMenu(e: MouseEvent, s: SettingsSection): void {
    const items: MenuItem[] = [{ label: `Open ${s.label}`, icon: 'gear', action: () => goPage(s.id) }];
    for (const link of SETTING_LINKS) {
      if (link.section === s.id) items.push({ label: link.label, action: () => open(s, link) });
    }
    ctxMenu.show(e, items);
  }

  let prefetchTimer: ReturnType<typeof setTimeout> | null = null;
  const prefetched = new Set<string>();
  const PREFETCH_BUDGET = 6;
  function schedulePrefetch(id: SettingsSectionId): void {
    if (prefetched.has(id) || prefetched.size >= PREFETCH_BUDGET) return;
    if (prefetchTimer) clearTimeout(prefetchTimer);
    prefetchTimer = setTimeout(() => {
      prefetchTimer = null;
      if (prefetched.size >= PREFETCH_BUDGET) return;
      prefetched.add(id);
      VIEWS[id].prefetch();
    }, 180);
  }
  function cancelPrefetch(): void {
    if (prefetchTimer) {
      clearTimeout(prefetchTimer);
      prefetchTimer = null;
    }
  }
  onDestroy(cancelPrefetch);

  const Unavailable = lazyComponent(() => import('./UnavailableSettings.svelte'));
</script>

{#snippet customize()}
  <CustomizeViewButton {...customization} />
{/snippet}

{#snippet navRow(s: SettingsSection, detail?: string)}
  {@const match = settingsUi.query.trim() ? matchedSetting(s, settingsUi.query) : null}
  {@const platform = !inDesktopApp() && ['clipboard', 'keep-awake', 'updates'].includes(s.id) ? 'Mac app only' : ''}
  {@const current = pageId === s.id}
  {@const showScope = !detail || (results?.length === 1 && !s.movedTo)}
  <!-- The shared row look (.side-row); the scope tag and warning dot are
       aria-hidden so the row's name stays its label; both are in the title
       (the row's description). -->
  <div class="side-row" class:two-line={!!match || !!platform} class:selected={current}>
    <button use:rowMenuKeys
      class="side-row-main settings-nav-item"
      data-side-row data-target={s.id}
      aria-current={current ? 'page' : undefined}
      title={warnSecrets(s) ? `${scopeDescription(s)} Secrets are not encrypted.` : scopeDescription(s)}
      onclick={() => open(s)}
      onkeydown={onListKey}
      onpointerenter={() => schedulePrefetch(s.id)}
      onpointerleave={cancelPrefetch}
      onfocus={() => schedulePrefetch(s.id)}
      onblur={cancelPrefetch}
      oncontextmenu={(e) => rowMenu(e, s)}
    >
      <span class="side-row-text">
        <span class="side-row-title settings-nav-label">{s.label}</span>
        {#if match || platform}<span class="side-row-meta settings-nav-match" aria-hidden={!results || undefined}>{platform || match}</span>{/if}
      </span>
      <span class="side-row-trailing">
        {#if warnSecrets(s)}<span class="settings-nav-dot" aria-hidden="true" data-testid="settings-nav-secrets-dot"></span>{/if}
        <span class="settings-nav-meta">
          {#if detail}<span class="settings-nav-detail">{detail}</span>{/if}
          {#if showScope}<span class="settings-nav-scope" aria-hidden="true">{SCOPE_LABEL[s.scope]}</span>{/if}
        </span>
      </span>
    </button>
  </div>
{/snippet}

<svelte:window
  onkeydown={(e) => {
    if (!sheet || e.key !== '/' || e.metaKey || e.ctrlKey || e.altKey) return;
    const t = e.target as HTMLElement | null;
    if (t?.closest('input, textarea, [contenteditable="true"]')) return;
    e.preventDefault();
    filterEl?.focus();
  }}
/>

<div class="settings" class:sheet>
  {#if viewport.navDrawer && !phoneOpen && !sheet}
    <!-- Phone, the list is the page: this header carries ☰ · Settings · ⋯ ·
         Side panel (the section's own PageHeader is hidden with it). -->
    <PageHeader title="Settings" />
  {/if}
  {#if !viewport.navDrawer && !sheet}
    {#if hostedBar}{@render hostedBar()}
    {:else}<div class="settings-head-placeholder chrome-material" aria-hidden="true"></div>{/if}
  {/if}
  <ListDetail module="settings" name="Settings" open={phoneOpen} onback={backToList} defaultWidth={240}>
    {#snippet list()}
      <div class="settings-nav">
        <ListPane as="nav" menu={paneMenu} head={viewport.navDrawer || !!sheet} testid="settings-nav">
          {#snippet searchRow()}
            <div class="side-search settings-nav-filter">
              <Icon name="search" size={14} />
              <input dir={settingsUi.query ? 'auto' : undefined}
                bind:this={filterEl}
                bind:value={() => settingsUi.query, setFilter}
                type="search"
                placeholder={sheet ? 'Search settings  /' : 'Filter settings…'}
                aria-label="Filter settings"
                aria-controls="settings-nav-list"
                autocomplete="off"
                spellcheck="false"
                onkeydown={onFilterKey}
              />
              {#if settingsUi.query}
                <button type="button" class="icon-btn settings-nav-clear" aria-label="Clear settings filter" title="Clear settings filter"
                  onclick={clearFilter} onkeydown={(e) => { if (e.key === 'Escape') onFilterKey(e); }}>
                  <Icon name="x" size={12} />
                </button>
              {/if}
            </div>
            <span class="sr-only" role="status">{resultsStatus}</span>
          {/snippet}
          <div id="settings-nav-list" bind:this={listEl}>
            {#if results}
              {#if View && section && !results.some(s => s.id === pageId)}
                <div class="settings-current">Current · {section.label}</div>
              {/if}
              <div class="side-section" role="group" aria-label={commonGroup || 'Settings results'}>
                {#if results.length}
                  <div class="side-section-head"><span class="ssh-title">{commonGroup || 'Settings results'}</span><span class="ssh-count">{results.length}</span></div>
                {/if}
                {#each results as s (s.id)}
                  {@render navRow(s, commonGroup ? undefined : groupLabel(s.group))}
                {:else}
                  {#if !otherCount}<p dir="auto" class="settings-nav-empty">No sections match this filter.</p>{/if}
                {/each}
              </div>
              {#if otherCount}
                <div class="side-section" role="group" aria-label="Elsewhere in Otto">
                  <div class="side-section-head"><span class="ssh-title">Elsewhere in Otto</span><span class="ssh-count">{otherCount}</span></div>
                  {#if showUsage}
                    <div class="side-row">
                      <button class="side-row-main settings-nav-item" data-side-row data-target="usage" onclick={() => router.go('usage')} onkeydown={onListKey}>
                        <span class="side-row-text"><span class="side-row-title settings-nav-label">Usage</span></span>
                        <Icon name="chevronRight" size={12} />
                      </button>
                    </div>
                  {/if}
                  {#each elsewhere as s (s.id)}{@render navRow(s, 'Open')}{/each}
                </div>
              {/if}
            {:else}
              {#each groups as g (g.id)}
                <div class="side-section" role="group" aria-label={g.label}>
                  <div class="side-section-head" aria-hidden="true">
                    <span class="ssh-title settings-nav-heading">{g.label}</span>
                    <span class="ssh-count">{g.items.length}</span>
                  </div>
                  {#each g.items as s (s.id)}
                    {@render navRow(s)}
                  {/each}
                </div>
              {/each}
            {/if}
          </div>
        </ListPane>
      </div>
    {/snippet}

    <div class="settings-body" class:wide={wideSection}>
      {#if sheet && viewport.navDrawer}
        <!-- A sheet has no page header of its own: the one Back sits on top. -->
        <div class="settings-back"><PhoneBack label="Settings" onclick={backToList} /></div>
      {/if}
      {#if View && (!viewport.navDrawer || phoneOpen)}
        <LazyMount lazy={View} what={`${section?.label ?? 'these'} settings`}
          props={target?.section === pageId ? { focusSetting: target.id, focusRequest } : {}} />
      {:else if !View}
        <LazyMount lazy={Unavailable} what="section availability" props={{ section, pageId, sheet, goPage }} />
      {/if}
    </div>
  </ListDetail>
</div>

{#if quickSetting && sections.some(s => s.id === quickSetting?.section)}
  <Modal title={quickSetting.label} width={440} onclose={() => (quickSetting = null)}>
    <LazyMount lazy={VIEWS[quickSetting.section]} what="the selected setting" variant="compact"
      props={{ focusSetting: quickSetting.id, controlOnly: true }} />
    {#snippet footer()}
      <button type="button" class="btn" onclick={() => (quickSetting = null)}>Back to Settings</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .settings {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    font-variant-numeric: tabular-nums;
  }
  .settings-nav {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .settings-nav :global(.side-section-head) { text-align: start; }
  /* Keep the English hint and shortcut readable on opposite sides of
     an empty RTL field. Entered text still determines its own direction. */
  .settings-nav-filter input:placeholder-shown { padding-inline-end: 32px; }
  .settings-nav-filter input::placeholder { unicode-bidi: plaintext; text-align: match-parent; }
  .settings-nav-filter::after { unicode-bidi: plaintext; }
  .settings-current { margin: 8px; color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .settings-nav-heading {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
  }
  /* Leave room for the sticky group header when walking up the list.
     Wrap long names and matched settings alongside their scope labels. */
  .settings-nav-item {
    scroll-margin-block-start: 32px;
    padding-block: 4px;
  }
  .settings-nav-label, .settings-nav-match {
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .settings-nav-item[aria-current] .settings-nav-label,
  .settings-nav-item[aria-current] > :global(svg) { color: var(--accent-text); }
  .settings-head-placeholder {
    flex: none;
    block-size: var(--chrome-row-h);
    border-block-end: 1px solid var(--separator);
  }
  @media (max-width: 640px) and (pointer: fine) {
    .settings-nav-item { min-block-size: 36px; }
  }
  @media (max-width: 640px), (pointer: coarse) {
    .settings-nav-filter { min-block-size: 44px; }
    .settings-nav-filter .settings-nav-clear { inline-size: 44px; block-size: 44px; }
  }
  .settings-nav-meta {
    display: grid;
    text-align: end;
    gap: 2px;
  }
  /* Root: Trust & safety while the secret store is unencrypted. */
  .settings-nav-dot {
    flex-shrink: 0;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--warning);
  }
  .settings-nav-empty {
    margin: 0;
    padding: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .settings-back {
    flex: none;
    padding: 6px 8px 0;
  }
  /* Each section owns its chrome (PageHeader) and scroll (PageBody).
     --settings-col: the ONE column width every Settings page caps its form
     cards, intros and hints at, so all 28 pages line up on the same right
     edge (full-width data tables — Sessions, audit log, logs — ignore it). */
  .settings-body {
    --settings-col: 760px;
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .settings-body:not(.wide) :global(.page-body-inner.readable) {
    max-inline-size: var(--settings-col);
  }

  /* app.css gives .section-title an 18px top margin; a page that opens on
     one (Appearance, Notifications, Daemon…) would start 18px lower than a
     page that opens on a SectionIntro. Every page starts on the same line. */
  .settings-body :global(.page-body-inner > .section-title:first-child),
  .settings-body :global(.page-body-inner > :first-child > .section-title:first-child) {
    margin-top: 0;
  }

</style>
