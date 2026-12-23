<script lang="ts">
  import { environmentLabel } from './environmentLabels.svelte';
  // The sidebar lists collections, automations and history. Open the
  // corresponding editor in the main area only when the user selects it.
  import { paneResizer, RESIZE_TITLE, RESIZE_TITLE_VERTICAL } from '../../lib/paneResizer';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { untrack, tick } from 'svelte';
  import { scrollBehavior } from '../../lib/motion';
  import Icon from '../../lib/components/Icon.svelte';
  import CustomizeViewButton, { customizeViewItems, type ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import { isProdApiEnv } from './prodGuard';
  import RequestBuilder from './RequestBuilder.svelte';
  import ResponseViewer from './ResponsePane.svelte';
  import CollectionsTree from './CollectionsTree.svelte';
  import HistoryList from './HistoryList.svelte';
  import AutomationsView from './AutomationsView.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const AutomationEditorLazy = lazyComponent(() => import('./AutomationEditor.svelte'));
  import ApiDialogs, { EnvironmentsLazy, warm } from './ApiDialogs.svelte';
  import { syncUrlToParams } from './urlParams';
  import ApiStart from './ApiStart.svelte';
  import RepoHost from './repo/RepoHost.svelte'; import MessageHost from './message/MessageHost.svelte';
  import RepoPane from './repo/RepoPane.svelte';
  import ApiTabBar from './ApiTabBar.svelte';
  import ResumeRequestDraft from './ResumeRequestDraft.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  /** The API client's home workspace: stable across workspace switches. */
  const homeWs = $derived(apiClient.wsId());
  import { apiStream } from '../../lib/stores/apiStream.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { startMouseDrag } from '../../lib/dragCursor';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { keyContext } from '../../lib/keys';
  import { router } from '../../lib/router.svelte';
  import type { Id } from '../../lib/api/types';
  import { apiPageState, type ApiPageView } from './apiPageState.svelte';

  type Side = 'collections' | 'automations' | 'history';
  const SIDE_KEY = 'otto_api_side';
  const SIDES: { id: Side; label: string }[] = [
    { id: 'collections', label: 'Collections' },
    { id: 'automations', label: 'Automations' },
    { id: 'history', label: 'History' },
  ];
  function readSide(): Side {
    try {
      const v = localStorage.getItem(SIDE_KEY);
      return v === 'automations' || v === 'history' ? v : 'collections';
    } catch {
      return 'collections';
    }
  }
  const customization = {
    pageId: 'api',
    actions: [
      { id: 'quick-look', label: 'Quick look' }, { id: 'environments', label: 'Environments' },
      { id: 'automation', label: 'Automations' }, { id: 'import', label: 'Import' },
    ],
    defaultActions: ['quick-look', 'import'],
    views: [
      { id: 'requests', label: 'Requests' }, { id: 'environments', label: 'Environments' },
      { id: 'automation', label: 'Automations' },
    ],
    fallbackView: 'requests',
  } satisfies ViewCustomization;
  const pinned = $derived(pagePrefs.pinnedActions(customization.pageId, customization.defaultActions));
  type View = ApiPageView;
  function arrivalView(fallback: View): View {
    if (router.parts[0] === 'api' && router.parts[1]) return { kind: 'request' };
    switch (pagePrefs.defaultView(customization.pageId, '')) {
      case 'requests': return { kind: 'request' };
      case 'environments': return { kind: 'environments', envId: null };
      case 'automation': return { kind: 'automations' };
      default: return fallback;
    }
  }
  let view = $state<View>(untrack(() => arrivalView(apiPageState.view)));
  let side = $state<Side>(untrack(() => view.kind === 'automations' || view.kind === 'automation' ? 'automations' : readSide()));
  function setSide(s: Side): void {
    side = s;
    try { localStorage.setItem(SIDE_KEY, s); } catch { /* per-device convenience only */ }
  }
  $effect(() => {
    apiPageState.view = view;
  });
  // Phone: the list is the page until something is opened (pushed, "‹ Collections").
  // A `#/api/<id>` link opens on the request.
  let drawerOpen = $state(false);
  let phoneOpen = $state(untrack(() => (router.parts[0] === 'api' && !!router.parts[1]) || view.kind === 'environments'));
  // Beside the list (desktop / tablet) the request IS open: a window narrowed to a
  // phone keeps it on screen, draft and focus included, with "‹ Collections".
  $effect(() => {
    if (!viewport.navDrawer) phoneOpen = true;
  });

  let automationEditor: { approveLeave: () => Promise<boolean> } | undefined = $state();
  let environmentEditor: { approveLeave: () => Promise<boolean>; create: () => Promise<void> } | undefined = $state();
  let viewTransition = 0;
  async function changeView(next: View): Promise<boolean> {
    if (view.kind === 'automation' && next.kind === 'automation' && view.id === next.id) return true;
    if (view.kind === 'environments' && next.kind === 'environments' && (next.envId === null || view.envId === next.envId)) return true;
    const generation = ++viewTransition;
    if (view.kind === 'automation' && automationEditor && !(await automationEditor.approveLeave())) return false;
    if (view.kind === 'environments' && environmentEditor && !(await environmentEditor.approveLeave())) return false;
    if (generation !== viewTransition) return false;
    view = next;
    drawerOpen = false;
    phoneOpen = true;
    return true;
  }
  async function showRequest(): Promise<void> {
    await changeView({ kind: 'request' });
  }
  async function switchRequestTab(i: number): Promise<void> {
    const id = apiClient.tabs[i]?.tabId;
    if (!(await changeView({ kind: 'request' }))) return;
    const current = apiClient.tabs.findIndex((tab) => tab.tabId === id);
    if (current >= 0) apiClient.switchTab(current);
  }
  /** New request: reuse the active tab while it is an untouched blank
   *  draft (no pile of empty tabs), else open a new one; focus the URL. */
  async function newRequest(): Promise<void> {
    if (!(await changeView({ kind: 'request' }))) return;
    started = true;
    const d = apiClient.draft;
    if (d.requestId || apiClient.isDirty(d)) apiClient.newDraft();
    showRequest();
    requestAnimationFrame(() => document.querySelector<HTMLInputElement>('input[aria-label="Request URL"]')?.focus());
  }
  /** Protect unsent scratch work as well as changes to saved requests. */
  async function closeRequestTab(i: number): Promise<void> {
    const t = apiClient.tabs[i];
    if (t && apiClient.isDirty(t, 'discard')) {
      const uncertain = t.requestId && !apiClient.fullRequests.has(t.requestId);
      const ok = await confirmer.ask(`“${apiClient.tabLabel(t)}” ${uncertain ? 'may have' : 'has'} unsaved changes. Close the tab and discard them?${t.requestId ? " The saved request is kept." : " This unsaved draft will be removed."}`, {
        title: 'Discard changes?',
        confirmLabel: 'Discard changes',
        danger: true,
      });
      if (!ok) return;
    }
    // Keep edits made while the dialog was open. Only this version was approved.
    const at = apiClient.tabs.indexOf(t);
    if (at >= 0) apiClient.closeTab(at);
  }
  function cycleRequestTab(delta: 1 | -1): void {
    const n = apiClient.tabs.length;
    if (n <= 1) return;
    const next = (apiClient.activeTab + delta + n) % n;
    void switchRequestTab(next);
  }
  async function openEnvironments(envId: Id | null = null): Promise<void> {
    await changeView({ kind: 'environments', envId });
  }
  async function showAutomations(): Promise<void> {
    if (!(await changeView({ kind: 'automations' }))) return;
    setSide('automations');
    phoneOpen = !viewport.navDrawer;
  }
  async function openAutomation(id: Id): Promise<void> {
    await changeView({ kind: 'automation', id });
  }

  // Load everything once per home workspace (app-wide lists — switching the
  // active workspace changes nothing here). Keyed on the home ONLY: loadAll's
  // synchronous prologue reads (and rewrites) the open tabs, which must not
  // become dependencies of this effect. Remounts keep the remembered view
  // (environments / automation / request) intact.
  // Automations load lazily when the Automations sidebar tab or view is open (P63).
  $effect(() => {
    const wid = homeWs;
    if (wid) {
      untrack(() => {
        if (apiPageState.syncWorkspace(wid)) {
          view = arrivalView({ kind: 'request' });
          if (view.kind === 'automations') side = 'automations';
          phoneOpen = !viewport.navDrawer || view.kind === 'environments' || !!router.parts[1];
        }
        void apiClient.loadAll();
        // loadAll restores local tabs synchronously. Resume the active draft
        // on entry only, so an explicit Back stays on the list during refresh.
        if (viewport.navDrawer && view.kind === 'request' && apiClient.isDirty(apiClient.draft)) phoneOpen = true;
      });
    }
  });
  $effect(() => {
    const wid = homeWs;
    const needsAutomations = side === 'automations' || view.kind === 'automation' || view.kind === 'automations';
    if (wid && needsAutomations) {
      untrack(() => void apiClient.loadAutomations());
    }
  });

  $effect(() => {
    const first = apiClient.automations[0];
    if (view.kind === 'automations' && side === 'automations' && first && !viewport.navDrawer && !routePending) {
      untrack(() => void openAutomation(first.id));
    }
  });

  // Agent UI control: an agent editing/sending a request brings the request
  // editor to the front (apiClient.showRequestView, lib/uiCommands/api.ts).
  // Compare against the tick seen at mount so remounting does not replay an
  // older tick and clobber an active Environments / Automation view.
  let seenRequestViewTick = untrack(() => apiClient.requestViewTick);
  $effect(() => {
    const tickNow = apiClient.requestViewTick;
    if (tickNow !== seenRequestViewTick) {
      seenRequestViewTick = tickNow;
      untrack(() => void showRequest());
    }
  });

  // Open on an item: the first time this device opens the API client
  // (no persisted tab slot yet — e.g. requests came from Git sync or another
  // Mac), land on the most recently edited saved request instead of an empty
  // "Untitled" draft. Once tabs have been persisted (including "I closed them
  // all") they are restored as the user left them; this never overrides that.
  // The slot key mirrors apiClient's `otto_api_tabs_v1:<home workspace>`.
  let autoOpenedFor: string | null = null;
  $effect(() => {
    const wid = homeWs;
    const reqs = apiClient.requests;
    // A `#/api/<id>` link wins over the "most recent" landing.
    if (routePending) return;
    if (!wid || autoOpenedFor === wid || apiClient.loading || reqs.length === 0) return;
    untrack(() => {
      autoOpenedFor = wid;
      let persisted = true;
      try { persisted = localStorage.getItem(`otto_api_tabs_v1:${wid}`) !== null; } catch { /* unknown → leave as is */ }
      const only = apiClient.tabs.length === 1 ? apiClient.tabs[0] : null;
      if (persisted || !only || only.requestId || apiClient.isDirty(only)) return;
      const latest = reqs.reduce((a, b) => ((b.updated_at ?? '') > (a.updated_at ?? '') ? b : a));
      void apiClient.openRequest(latest.id);
    });
  });

  // ── URL ↔ open request ─────────────────────────────────────────────────────
  // The URL carries the saved request in the editor (`#/api/<requestId>`) so a
  // reload / share / link lands on it. Route → page: once the list knows the
  // id, open it in the request editor; page → route: switching tabs or opening
  // a request rewrites the URL in place (an unsaved draft or another view is
  // plain `#/api`). Until a routed id is resolved the page leaves the URL alone,
  // so restoring the last tabs can't overwrite the link being opened.
  let routePending = $state<string | null>(untrack(() => (router.parts[0] === 'api' ? (router.parts[1] ?? null) : null)));
  $effect(() => {
    const [mod, id] = router.parts;
    if (mod !== 'api') return;
    if (!id || id === 'automation' || id === 'repo') {
      routePending = null;
      return;
    }
    const reqs = apiClient.requests;
    const loaded = !apiClient.loading;
    if (!reqs.some((r) => r.id === id)) {
      // Unknown once loaded (deleted / out of reach): let the page own the URL.
      if (loaded) routePending = null;
      return;
    }
    untrack(() => {
      if (view.kind === 'request' && apiClient.draft.requestId === id) {
        routePending = null;
        return;
      }
      void changeView({ kind: 'request' })
        .then((ok) => (ok ? apiClient.openRequest(id) : false))
        .finally(() => (routePending = null));
    });
  });
  // `#/api/automation/<automationId>` opens that automation (a Thread Flow
  // api check links its run here); `#/api/repo/<collectionId>` that collection beside its code.
  let routedAutomation: string | null = null;
  $effect(() => {
    const [mod, sub, id] = router.parts;
    if (mod !== 'api' || (sub !== 'automation' && sub !== 'repo') || !id) { routedAutomation = null; return; }
    if (id === routedAutomation) return;
    routedAutomation = id; let stale = false;
    if (sub === 'repo') { untrack(() => void changeView({ kind: 'repo', id })); return; }
    untrack(() => void showAutomations().then(() => { if (!stale) openAutomation(id); }));
    return () => { stale = true; };
  });
  let routedReq: string | null = null;
  $effect(() => {
    const id = view.kind === 'request' ? (apiClient.draft.requestId ?? null) : view.kind === 'repo' ? `repo/${view.id}` : null;
    if (routePending) return;
    const was = routedReq;
    routedReq = id;
    if (!id && !was) return;
    untrack(() => {
      if (router.module === 'api' && (router.parts.slice(1).join('/') || null) !== id) router.replace(id ? `api/${id}` : 'api');
    });
  });

  // ── onboarding ─────────────────────────────────────────────────────────────
  // An API client with nothing in it (no saved requests, collections, history or
  // edited tab) opens on "Create your first request", not an empty editor.
  let started = $state(false);
  const onboarding = $derived(
    !started && view.kind === 'request' && side !== 'automations' &&
      !apiClient.listsPending &&
      !apiClient.loadError &&
      apiClient.collections.length === 0 &&
      apiClient.requests.length === 0 &&
      apiClient.history.length === 0 &&
      apiClient.tabs.length === 1 &&
      !apiClient.isDirty(apiClient.tabs[0]) && apiClient.tabs[0].kind !== 'message',
  );
  async function startRequest(text: string, name = ''): Promise<void> {
    if (/^curl\s/i.test(text)) {
      if (await apiClient.importCurl(text)) {
        started = true;
        await showRequest();
      }
      return;
    }
    const current = apiClient.workspaceOwner();
    await newRequest();
    if (!text || !current()) return;
    const { baseUrl, query } = syncUrlToParams(text, []);
    apiClient.draft = { ...apiClient.draft, url: baseUrl, name, query };
  }

  // ── environment switcher (header) ─────────────────────────────────────────
  async function newEnvironment(): Promise<void> {
    if (view.kind === 'environments' && environmentEditor) return environmentEditor.create();
    const current = apiClient.workspaceOwner();
    const name = await confirmer.promptText('Name', { title: 'New environment', confirmLabel: 'Create', initial: '' });
    if (!name || !current()) return;
    const saved = await apiClient.saveEnvironment({ name }, undefined);
    if (saved && current()) openEnvironments(saved.id);
  }
  function envMenu(e: MouseEvent): void {
    const canEdit = apiClient.home.canEdit;
    const items: MenuItem[] = apiClient.environments.map((env) => ({
      label: environmentLabel(env),
      icon: env.is_active ? 'check' : 'dot',
      disabled: !canEdit,
      action: () => void apiClient.activateEnvironment(env.id),
    }));
    if (items.length) items.push({ separator: true });
    items.push({ label: 'Manage environments…', pinned: true, icon: 'globe', action: () => openEnvironments() });
    if (canEdit) items.push({ label: 'New environment…', pinned: true, icon: 'plus', action: () => void newEnvironment() });
    ctxMenu.show(e, items, { filter: apiClient.environments.length >= 8, filterPlaceholder: 'Find an environment', wide: true });
  }

  let importOpen = $state(false);
  let gitOpen = $state(false);
  let envQuickLookOpen = $state(false);

  // ── split layout: vertical (stacked) vs horizontal (side-by-side), persisted ─
  type SplitDir = 'vertical' | 'horizontal';
  const SPLIT_DIR_KEY = 'otto_api_split_dir';
  const SPLIT_PCT_KEY = 'otto_api_split_pct';
  function readSplitDir(): SplitDir | null {
    try {
      const saved = localStorage.getItem(SPLIT_DIR_KEY);
      return saved === 'vertical' || saved === 'horizontal' ? saved : null;
    } catch { return null; }
  }
  function readSplitPct(): number {
    try {
      const v = Number(localStorage.getItem(SPLIT_PCT_KEY));
      return Number.isFinite(v) && v >= 25 && v <= 75 ? v : 50;
    } catch { return 50; }
  }
  let splitDir = $state<SplitDir | null>(readSplitDir());
  let splitPct = $state<number>(readSplitPct());
  const horizontalSplit = $derived(!viewport.isPhone && (splitDir ? splitDir === 'horizontal' : viewport.isDesktop));
  function toggleSplitDir(): void {
    splitDir = horizontalSplit ? 'vertical' : 'horizontal';
    try { localStorage.setItem(SPLIT_DIR_KEY, splitDir); } catch { /* per-device convenience only */ }
  }
  function setSplitPct(pct: number, persist = true): void {
    splitPct = Math.max(25, Math.min(75, Math.round(pct)));
    if (persist) {
      try { localStorage.setItem(SPLIT_PCT_KEY, String(splitPct)); } catch { /* per-device convenience only */ }
    }
  }

  // ── drag-to-resize: builder height / split width (persisted) ───────────────
  let builderEl: HTMLDivElement | null = $state(null);
  let splitEl: HTMLDivElement | null = $state(null);
  function startBuilderResize(e: MouseEvent): void {
    const startY = e.clientY;
    const startH = ui.apiBuilderHeight || builderEl?.offsetHeight || 300;
    startMouseDrag(e, {
      cursor: 'row-resize',
      onMove: (ev) => ui.setApiBuilderHeight(startH + (ev.clientY - startY), false),
      onEnd: () => ui.setApiBuilderHeight(ui.apiBuilderHeight),
    });
  }
  function startHorizontalResize(e: MouseEvent): void {
    const rect = splitEl?.getBoundingClientRect();
    if (!rect || rect.width <= 0) return;
    startMouseDrag(e, {
      cursor: 'col-resize',
      onMove: (ev) => setSplitPct(((ev.clientX - rect.left) / rect.width) * 100, false),
      onEnd: () => setSplitPct(splitPct, true),
    });
  }
  // ── keyboard + ⌘K ─────────────────────────────────────────────────────────
  // Claim ⌘T (new), ⌘D (duplicate), ⌘W / ⌥⌘W (close tab), ⌥⌘← / ⌥⌘→ (cycle tabs)
  // via `keyContext.pageChords`, plus capture-phase ⌃Tab / ⌃⇧Tab cycling.
  $effect(() => {
    if (!isPageActive()) return;
    keyContext.pageChords = (e) => {
      if (!(e.metaKey || e.ctrlKey) || e.shiftKey || ui.overlayOpen) return false;
      const k = e.key.toLowerCase();
      if (e.altKey) {
        if (e.code === 'KeyW' || k === 'w') {
          e.preventDefault();
          if (view.kind !== 'request') void showRequest();
          else void closeRequestTab(apiClient.activeTab);
          return true;
        }
        if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') { e.preventDefault(); cycleRequestTab(e.key === 'ArrowRight' ? 1 : -1); return true; }
        return false;
      }
      if (k === 't') { e.preventDefault(); void newRequest(); return true; }
      if (k === 'd') { e.preventDefault(); apiClient.duplicateDraft(); void showRequest(); return true; }
      if (k === 'w') { e.preventDefault(); if (view.kind !== 'request') void showRequest(); else void closeRequestTab(apiClient.activeTab); return true; }
      return false;
    };
    const onCtrlTab = (e: KeyboardEvent): void => {
      if (!e.ctrlKey || e.metaKey || e.altKey || e.key !== 'Tab' || ui.overlayOpen) return;
      if (keyContext.terminalFocused || (document.activeElement as HTMLElement | null)?.closest?.('.xterm')) return;
      if (apiClient.tabs.length <= 1) return;
      e.preventDefault(); e.stopPropagation(); cycleRequestTab(e.shiftKey ? -1 : 1);
    };
    window.addEventListener('keydown', onCtrlTab, true);
    return () => { keyContext.pageChords = null; window.removeEventListener('keydown', onCtrlTab, true); };
  });
  $effect(() => {
    if (!isPageActive()) return;
    return registry.register('api', [
      { id: 'api.new', title: 'New API request', group: 'API', shortcut: '⌘T', keywords: 'http rest call postman', run: newRequest },
      { id: 'api.duplicate', title: 'Duplicate API request', group: 'API', shortcut: '⌘D', keywords: 'copy clone', run: () => { apiClient.duplicateDraft(); showRequest(); } },
      { id: 'api.split', title: 'Toggle API horizontal / vertical split', group: 'API', keywords: 'layout side by side stacked split', run: toggleSplitDir },
      { id: 'api.import', title: 'Import into API…', group: 'API', keywords: 'curl postman openapi swagger har', run: () => (importOpen = true) },
      { id: 'api.envs', title: 'Manage API environments', group: 'API', keywords: 'variables base_url staging production secrets', run: () => openEnvironments() },
      { id: 'api.history', title: 'Show API history', group: 'API', keywords: 'recent sent requests', run: () => { setSide('history'); phoneOpen = false; drawerOpen = true; } },
    ]);
  });

  const activeEnvName = $derived(apiClient.activeEnv ? environmentLabel(apiClient.activeEnv) : null);
  const activeEnvProd = $derived(isProdApiEnv(apiClient.activeEnv?.name ?? null));
  const automationName = $derived(view.kind === 'automation' ? (apiClient.automations.find((a) => a.id === (view as { id: Id }).id)?.name ?? 'Automation') : '');
  let requestStrip = $state<HTMLDivElement | null>(null);
  let responsePane = $state<HTMLElement | null>(null);
  let previousResultTab: string | undefined;
  let previousResult: unknown;
  $effect(() => {
    const tab = apiClient.draft?.tabId ?? undefined;
    const streamResult = apiStream.tabId === tab && (apiStream.status === 'open' || apiStream.status === 'error') ? apiStream.status : null;
    const result = apiClient.lastError || apiClient.lastResponse || streamResult;
    const changed = tab === previousResultTab && result && result !== previousResult;
    previousResultTab = tab;
    previousResult = result;
    if (changed && viewport.isPhone) untrack(() => {
      void tick().then(() => {
        if (apiClient.draft?.tabId !== tab || !viewport.isPhone || !responsePane) return;
        // A short response may already be readable. Keep the request tabs
        // in reach instead of forcing the workbench to jump by a few rows.
        const bottom = responsePane.closest('.api-main')?.getBoundingClientRect().bottom ?? window.innerHeight;
        if (bottom - responsePane.getBoundingClientRect().top < 244) {
          responsePane.scrollIntoView({ behavior: scrollBehavior(), block: 'start' });
        }
      });
    });
  });
  function showTimeoutSettings(): void {
    apiPageState.builderTab = 'settings';
    if (viewport.isPhone) void tick().then(() => builderEl?.scrollIntoView({ behavior: scrollBehavior(), block: 'start' }));
  }
  function showScriptsTab(): void {
    apiPageState.builderTab = 'scripts';
    if (viewport.isPhone) void tick().then(() => builderEl?.scrollIntoView({ behavior: scrollBehavior(), block: 'start' }));
  }

  const sideLabel = $derived(SIDES.find((s) => s.id === side)?.label ?? 'Collections');
  const onPhoneList = $derived(viewport.navDrawer && !!pageNav.listPage);
  const quickActions = [
    { id: 'quick-look', label: 'Quick look: environment and session variables', icon: 'eye', action: () => (envQuickLookOpen = true) },
    { id: 'environments', label: 'Manage environments…', icon: 'globe', action: () => void openEnvironments() },
    { id: 'automation', label: 'Automations', icon: 'zap', action: () => void showAutomations() },
    { id: 'import', label: 'Import…', icon: 'download', action: () => (importOpen = true) },
  ] as const;
  const showMore = $derived(viewport.isPhone || onPhoneList || quickActions.some(({ id }) => !pinned.includes(id)));
  function moreItems(): MenuItem[] {
    return [
      ...quickActions.filter(({ id }) => onPhoneList || !pinned.includes(id)),
      ...(onPhoneList ? [
        { label: 'Sync with Git…', icon: 'branch', disabled: ws.myRole === 'viewer', action: () => (gitOpen = true) },
        { label: 'New request', icon: 'plus', action: () => void newRequest() },
      ] satisfies MenuItem[] : []),
      ...(viewport.isPhone || onPhoneList ? [
        { label: 'Customize view', icon: 'sliders', action: () => ctxMenu.showAt(null, customizeViewItems(customization), { align: 'end' }) },
      ] satisfies MenuItem[] : []),
    ];
  }
</script>

<!-- The views ARE the pane's header (no room for a + beside them: each view's
     "New …" is the first row of its ⋯). -->
{#snippet sideViews()}
  <Tabs size="s" label="Show" tabs={SIDES} value={side} onchange={setSide} />
{/snippet}

{#snippet prodBadge()}<EnvBadge env="prod" />{/snippet}

<div class="api-root">
  <PageHeader title="API" badge={activeEnvProd ? prodBadge : undefined} more={showMore ? moreItems : undefined}>
    {#snippet actions()}
      <button class="btn small env-btn" data-keep onclick={envMenu} onpointerenter={warm.environments} onfocus={warm.environments} aria-haspopup="menu"
        aria-label="Environment: {activeEnvName ?? 'none'}{activeEnvProd ? ' (production)' : ''}" title={activeEnvName || 'Choose an environment for request variables'}>
        <Icon name="globe" size={12} />
        {#if !viewport.isPhone}<span class="env-k">Environment</span>{/if}
        <span class="env-v" class:none={!activeEnvName}>{activeEnvName ?? 'None'}</span>
        <Icon name="chevronDown" size={12} />
      </button>
      {#each quickActions.filter(({ id }) => pinned.includes(id)) as tool (tool.id)}
        <button class="icon-btn" data-icon={tool.icon} onpointerenter={warm[tool.id]} onfocus={warm[tool.id]} onclick={tool.action} aria-label={tool.label} title={tool.label}>
          <Icon name={tool.icon} size={14} />
        </button>
      {/each}
      <button class="icon-btn" aria-label="Sync with Git…" data-icon="branch" data-overflow="-1" onpointerenter={warm.git} onfocus={warm.git} onclick={() => (gitOpen = true)} disabled={ws.myRole === 'viewer'} title={ws.myRole === 'viewer' ? 'Viewers can’t sync API collections with Git' : 'Sync with Git…'}><Icon name="branch" size={14} /></button>
      {#if !viewport.isPhone}<CustomizeViewButton {...customization} />{/if}
      {#if !onboarding}
        <button class="btn small ghost" onclick={newRequest} title="New request (⌘T)" aria-label="New request"><Icon name="plus" size={12} />{#if !viewport.isPhone}New request{/if}</button>
      {/if}
    {/snippet}
  </PageHeader>

  <PageBody fill padded={false}>
    {#if onboarding}
      <ApiStart create={startRequest} onimport={() => importOpen = true} />
    {:else}
      <!-- Busy while the lists are in flight: the editor is usable
           meanwhile, and an untouched empty API client swaps to onboarding once
           they settle. -->
      <div class="api-page" aria-busy={apiClient.listsPending}>
        <ListDetail module="api" name={sideLabel} open={phoneOpen} bind:drawerOpen
          drawerBelow={apiClient.loadError || apiClient.collections.length || apiClient.requests.length ? 0 : 840} onback={() => (phoneOpen = false)} legacy={{ w: 'otto_api_side_width' }}>
          {#snippet list()}
            {#if viewport.navDrawer && !phoneOpen}
              <ResumeRequestDraft onresume={switchRequestTab} />
            {/if}
            {#if side === 'collections'}
              <CollectionsTree views={sideViews} onopen={showRequest} />
            {:else if side === 'automations'}
              <AutomationsView views={sideViews} selectedId={view.kind === 'automation' ? view.id : null} onselect={openAutomation} />
            {:else}
              <HistoryList views={sideViews} onopen={showRequest} />
            {/if}
          {/snippet}
          <div class="api-main">
            <ApiTabBar
              viewKind={view.kind}
              {automationName}
              {horizontalSplit}
              onswitch={(i) => void switchRequestTab(i)}
              onclose={(i) => void closeRequestTab(i)}
              onnew={() => void newRequest()}
              onshowrequest={() => void showRequest()}
              ontogglesplit={toggleSplitDir}
            />

            {#if view.kind === 'environments'}
              {#key view.envId}
                {#if EnvironmentsLazy.component}
                  <EnvironmentsLazy.component bind:this={environmentEditor} initialId={view.envId} />
                {:else}
                  <LoadState what="environments" variant="panel" empty loading={!EnvironmentsLazy.error} error={EnvironmentsLazy.error} onretry={() => EnvironmentsLazy.retry()} />
                {/if}
              {/key}
            {:else if view.kind === 'automation'}
              {#key view.id}
                {#if AutomationEditorLazy.component}
                  <AutomationEditorLazy.component bind:this={automationEditor} automationId={view.id} ondeleted={showRequest} />
                {:else}
                  <LoadState what="the automation editor" variant="panel" empty loading={!AutomationEditorLazy.error}
                    error={AutomationEditorLazy.error} onretry={() => AutomationEditorLazy.retry()} />
                {/if}
              {/key}
            {:else if view.kind === 'repo'}
              {#key view.id}<RepoPane id={view.id} onclose={() => void showRequest()} />{/key}
            {:else if view.kind === 'automations'}
              <EmptyState icon="zap" title={apiClient.automationsLoading ? 'Loading automations…' : 'Automations'} body="Choose or create an automation in the list." />
            {:else}
              <RequestBuilder bind:tab={apiPageState.builderTab}>
                {#snippet layout(address, editor)}
                  <div class="request-strip" bind:this={requestStrip}>{@render address()}</div>
                  {#if viewport.isPhone}
                    <nav class="api-jump" aria-label="Request and response">
                      <button class="btn small ghost" onclick={() => requestStrip?.scrollIntoView({ behavior: scrollBehavior() })}>Edit request</button>
                      <button class="btn small ghost" onclick={() => responsePane?.scrollIntoView({ behavior: scrollBehavior(), block: 'start' })}>Response <Icon name="chevronDown" size={12} /></button>
                    </nav>
                  {/if}
                  <div class="work-split" class:side-by-side={horizontalSplit} bind:this={splitEl}>
                    <div
                      class="builder-pane"
                      bind:this={builderEl}
                      style:height={!viewport.isPhone && !horizontalSplit && ui.apiBuilderHeight > 0 ? `${ui.apiBuilderHeight}px` : null}
                      style:max-height={!viewport.isPhone && !horizontalSplit && ui.apiBuilderHeight > 0 ? 'min(75%, max(160px, 100% - 200px))' : null}
                      style:--request-width={horizontalSplit ? `${splitPct}%` : null}
                    >
                      {@render editor()}
                    </div>
                    {#if !viewport.isPhone && horizontalSplit}
                      <div
                        class="resizer col"
                        role="separator"
                        aria-label="Resize the request and response panes"
                        title={RESIZE_TITLE}
                        use:paneResizer={{ onDragStart: startHorizontalResize, value: splitPct, min: 25, max: 75, orientation: 'vertical', step: 2, bigStep: 5, onChange: (p) => setSplitPct(p), onReset: () => setSplitPct(50), text: (v) => `${Math.round(v)} percent wide` }}
                      ></div>
                    {:else if !viewport.isPhone}
                      <!-- paneResizer makes it the focusable window splitter and wires the drag + double-click reset. -->
                      <div
                        class="resizer r-row"
                        role="separator"
                        aria-label="Resize the request and response panes"
                        title={RESIZE_TITLE_VERTICAL}
                        use:paneResizer={{ onDragStart: startBuilderResize, value: ui.apiBuilderHeight || builderEl?.offsetHeight || 300, min: 180, max: Math.round((typeof window === 'undefined' ? 900 : window.innerHeight) * 0.8), orientation: 'horizontal', step: 10, bigStep: 40, onChange: (h) => ui.setApiBuilderHeight(h), onReset: () => ui.resetApiBuilderHeight(), text: (v) => `${Math.round(v)} pixels tall` }}
                      ></div>
                    {/if}
                    <section bind:this={responsePane} class="resp-pane" aria-label="Response">
                      <ResponseViewer onsettings={showTimeoutSettings} onscripts={showScriptsTab} />
                    </section>
                  </div>
                {/snippet}
              </RequestBuilder>
            {/if}
          </div>
        </ListDetail>
      </div>
    {/if}
  </PageBody>
</div>

<ApiDialogs bind:importOpen bind:gitOpen bind:quickLookOpen={envQuickLookOpen} onimported={() => { started = true; showRequest(); }} onmanage={(id) => void openEnvironments(id)} />
<RepoHost /><MessageHost />

<style>
  .api-root {
    height: 100%;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }
  .api-root :global(.api-main .otab.on) { color: var(--accent-text); background: var(--accent-soft); border-block-end-color: transparent; border-radius: var(--radius-s); }
  .api-root :global(.pill-toggle.on) { color: var(--accent-text); background: var(--accent-soft); border-color: transparent; }
  .env-btn {
    gap: 6px;
    max-width: 260px;
  }
  .env-k {
    color: var(--text-dim);
  }
  .env-v {
    /* A flex item won't shrink below its text without this — the ellipsis never shows. */
    min-width: 0;
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .env-v.none {
    font-weight: 500;
    color: var(--text-dim);
  }
  .api-page {
    flex: 1;
    display: flex;
    min-height: 0;
  }
  .api-main {
    container: api-main / inline-size;
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .request-strip { flex: none; max-block-size: 42%; overflow-y: auto; }
  .api-jump { display: flex; justify-content: space-between; position: sticky; inset-block-start: 0; background: var(--surface-2); padding-inline: 8px; z-index: 3; }
  .api-jump :global(.btn) { min-block-size: 44px; color: var(--accent-text); }
  .work-split {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
  }
  .work-split.side-by-side {
    flex-direction: row;
  }
  .builder-pane {
    padding: 14px 16px 12px;
    overflow-y: auto;
    flex: 0 0 auto;
    max-height: 60%;
    background: var(--surface);
  }
  .work-split.side-by-side .builder-pane {
    max-height: none;
    height: 100%;
    min-width: 260px;
    width: var(--request-width);
    max-width: calc(100% - 280px);
  }
  /* The navigation and inspector can leave less room than the window
     suggests. Keep both panes usable without changing the split preference. */
  @container api-main (max-width: 619px) {
    .work-split.side-by-side { flex-direction: column; }
    .work-split.side-by-side .builder-pane { width: 100%; min-width: 0; max-width: none; height: auto; max-height: 55%; border-block-end: 1px solid var(--separator); }
    .resizer.col { display: none; }
  }
  .resp-pane {
    flex: 1;
    min-height: 0;
    min-width: 0;
    padding: 10px 16px 14px;
    display: flex;
    flex-direction: column;
    background: var(--surface);
  }
  .resizer {
    padding: 0;
    border: none;
    background: transparent;
    flex-shrink: 0;
  }
  .resizer.r-row {
    height: 6px;
    margin-block: -2px;
    cursor: row-resize;
    border-block-start: 1px solid var(--separator);
    background-clip: content-box;
    position: relative;
    z-index: 2;
  }
  .resizer.col {
    width: 6px;
    margin-inline: -2px;
    cursor: col-resize;
    border-inline-start: 1px solid var(--separator);
    background-clip: content-box;
    position: relative;
    z-index: 2;
  }
  .resizer:hover,
  .resizer:focus-visible {
    background: var(--sel-fill);
  }

  @media (max-width: 640px), (max-height: 500px) and (pointer: coarse) {
    .env-btn { max-inline-size: clamp(82px, 33vw, 160px); min-block-size: 44px; }
    .request-strip { scroll-margin-block-start: 52px; max-block-size: none; overflow: visible; }
    .work-split { flex: none; }
    .builder-pane, .resp-pane { scroll-margin-block-start: 46px; }
    .builder-pane {
      max-height: none;
      padding: 12px;
      border-bottom: 1px solid var(--border);
    }
    .api-main {
      overflow-y: auto;
    }
    .resp-pane {
      flex: 0 0 auto;
      min-height: 320px;
      padding: 10px 12px;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .resizer {
      transition: none;
    }
  }
</style>
