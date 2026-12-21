<script module lang="ts">
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const SessionsLazy = lazyComponent(() => import('../../lib/database/SessionSwitcher.svelte'));
  // Preserve search query and section filter across module switches.
  import type { Environment } from '../../lib/api/types';
  let savedEnvironment: Environment | '' = '';
  let savedQuery = '';
  let savedSection: string | null = null;
  let libraryPosition: { user?: string; workspace: string | null; workbench: string | null; scrollTop: number; id: string | null; keyboard: boolean } | null = null;
</script>
<script lang="ts">
  import { safeJsonParseObject } from '../../lib/safeJson';
  import ConnectionToolbar from './ConnectionToolbar.svelte';
  import DirectoryHeading from './DirectoryHeading.svelte';
  import { connectionLabels } from '../../lib/connectionLabels';
  import { tick, untrack } from 'svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { customizeViewItems } from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { connectionView } from './connectionView';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import { restoreSearchPreview, searchOptionId, scrollSearchRowIntoView } from './connectionSelection';
  import ConnectionRow from './ConnectionRow.svelte';
  import WindowedRows from '../../lib/components/WindowedRows.svelte';
  import type { ConnectionPrompt } from './connectionPrompts';
  import { createListDensity } from '../../lib/stores/listDensity.svelte';
  import { createConnectionPins } from './connectionPins.svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { workbenchOpenState } from '../../lib/stores/workbenchOpenState.svelte';
  import { ws, DB_PANE_ID } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { engineGlyph } from '../../lib/database/engineGlyph';
  import { api } from '../../lib/api/client';
  import { router } from '../../lib/router.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { showProfileMenu, loadCopyTools } from './connectionMenu';
  import { manualChecks } from './connectionChecks.svelte';
  import { environmentLabel, copySummary, addressMatches } from './connectionEndpoints';
  import { copyWithToast } from '../../lib/clipboard';
  import { popoutItems } from '../../lib/popoutMenu';
  import { lsGet, lsSet } from '../../lib/storage';
  import { plural } from '../../lib/plural';
  import { directorySessions } from './directorySessions.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import type { ConnectionPrefill } from './ConnectionForm.svelte';
  import type { BrokerCluster, Connection, ConnectionKind, ConnectionSection } from '../../lib/api/types';
  import {
    DATABASE_KINDS as DB_KINDS, KIND_LABEL, KIND_ORDER, buildSectionIndex, fromCluster, fromConnection, directoryGroups, recentIds, directoryColumns, type LibraryView, type DirectoryOrder, rankItems,
    resolveActiveSearchItem, stepSearchSelection, type ListItem,
  } from './connectionRows';
  const WorkspaceLazy = lazyComponent(() => import('../../lib/components/ConnectionWorkspace.svelte'));
  const OverviewLazy = lazyComponent(() => import('./ConnectionOverview.svelte'));
  const FormLazy = lazyComponent(() => import('./ConnectionForm.svelte'));
  const ImportLazy = lazyComponent(() => import('./ConnectionImportDialog.svelte'));
  const ClusterFormLazy = lazyComponent(() => import('../brokers/ClusterForm.svelte')); // ui-guards: allow — Kafka clusters are created from this list
  const SftpLazy = lazyComponent(() => import('./SftpBrowser.svelte'));
  const RecoveryLazy = lazyComponent(() => import('./RouteRecovery.svelte'));
  const DrainLazy = lazyComponent(() => import('./DrainConnection.svelte'));
  const AccessLazy = lazyComponent(() => import('../../lib/components/ResourceAccess.svelte'));
  const ALL_KINDS: ConnectionKind[] = ['ssh', ...DB_KINDS, 'custom'];
  const isDb = (c: Connection): boolean => DB_KINDS.includes(c.kind);
  const density = createListDensity('connections', 'comfortable');
  const pins = createConnectionPins();
  const pinned = $derived(pagePrefs.pinnedActions(connectionView.pageId, connectionView.defaultActions));
  const tools = $derived([
    { id: 'import', label: 'Import connections…', icon: 'download', disabled: !auth.isRoot || !ws.currentId, action: () => (importOpen = true) },
    { id: 'export', label: 'Export connections…', icon: 'external', disabled: !auth.isRoot, action: () => router.go('settings/backup') },
    { id: 'refresh', label: 'Refresh connections', icon: 'refresh', disabled: !ws.currentId || connectionList.loading || brokers.loading, action: refreshConnections },
  ] as const);
  function refreshClusters() {
    if (ws.currentId) return brokers.load(ws.currentId, { withSections: false });
  }
  async function refreshConnections(): Promise<void> {
    await Promise.all([connectionList.refresh(), refreshClusters()]);
  }
  const pinnedSet = $derived(new Set(pinned));
  function moreItems(): MenuItem[] {
    return [
      { label: 'Compact view', checked: density.compact, action: density.toggle },
      { label: 'Customize view', icon: 'sliders', children: customizeViewItems(connectionView) },
      { separator: true },
      ...tools.filter(({ id }) => !pinnedSet.has(id)),
    ];
  }
  $effect(() => {
    const wid = ws.currentId;
    if (!wid) return;
    untrack(() => {
      void connectionList.ensure();
      void brokers.ensure(wid);
    });
  });
  // Load per-row capabilities on interaction for non-root users.
  const sectionIdx = $derived(buildSectionIndex(connectionList.sections));
  const pathOfSection = (id: string | null): string => (id ? (sectionIdx.paths.get(id) ?? '') : '');
  $effect(() => {
    if (connectionList.loaded && connectionList.rows.length > 0) {
      const dbIds = connectionList.rows.filter(isDb).map((c) => c.id);
      untrack(() => workbenchOpenState.hydratePersistedDbIds(dbIds));
    }
  });
  const FILTER_KEY = 'otto_connhub_filter';
  let q = $state(savedQuery);
  let environment = $state<Environment | ''>(savedEnvironment);
  const previousKind = lsGet(FILTER_KEY);
  let kind = $state(pagePrefs.defaultView(connectionView.pageId, previousKind === 'kafka' ? 'broker' : previousKind || connectionView.fallbackView, connectionView.views));
  let section = $state<string | null>(savedSection);
  let searchInput = $state<HTMLInputElement>();
  function setKind(k: string): void { kind = k; lsSet(FILTER_KEY, k); }
  $effect(() => { savedQuery = q; savedEnvironment = environment; });
  $effect(() => { savedSection = section; });
  $effect(() => {
    if (section && connectionList.loaded && !connectionList.sections.some((s) => s.id === section)) {
      section = null;
    }
  });
  const checks = manualChecks();
  const sessions = directorySessions();
  const allItems = $derived([
    ...connectionList.rows.map(fromConnection),
    ...brokers.clusters.map(fromCluster),
  ]);
  const labels = $derived(connectionLabels(allItems, row => row.kind === 'kafka' ? row.environment : row.destination || row.environment, 'suffix'));
  const hasQuery = $derived(q.trim().length > 0);
  let view = $state<LibraryView>('library');
  let order = $state.raw<DirectoryOrder | null>(null);
  let recent = $state.raw<string[]>([]);
  let sessionsOpen = $state(false);
  const openIds = $derived(sessions.open);
  const itemIndex = $derived.by(() => {
    const kindSet = new Set<string>(), byId = new Map<string, (typeof allItems)[number]>();
    let openCount = 0;
    for (const item of allItems) { kindSet.add(item.kind); byId.set(item.id, item); if (openIds.has(item.id)) openCount++; }
    return { presentKinds: KIND_ORDER.filter((k) => kindSet.has(k)), sessionCount: openCount, byId };
  });
  const presentKinds = $derived(itemIndex.presentKinds);
  const sessionCount = $derived(itemIndex.sessionCount);
  $effect(() => { if (!sessionCount) sessionsOpen = false; });
  const drafts = $derived(workbenchOpenState.draftIds());
  const currentId = $derived(workbenchOpenState.focusedId());
  const narrowed = $derived(hasQuery || environment !== '' || kind !== 'all' || section !== null);
  const results = $derived.by(() => {
    let rows = allItems;
    if (view === 'pinned') rows = rows.filter(pins.isPinned);
    if (environment) rows = rows.filter(i => i.environment === environment);
    if (view === 'recent') {
      const ids = new Set(recent);
      rows = rows.filter(i => ids.has(i.id));
    }
    const ranked = rankItems(rows, { q, kind, section }, connectionList.sections, sessions.connected);
    if (view !== 'recent' || hasQuery) return ranked;
    const byId = new Map(ranked.map(i => [i.id, i]));
    return recent.flatMap(id => byId.get(id) ?? []);
  });
  const groups = $derived(directoryGroups(results, connectionList.sections, view, narrowed, hasQuery, order));
  let collapsed = $state.raw<string[]>([]);
  const collapsedSet = $derived(new Set(collapsed));
  const parentSectionIds = $derived(new Set(connectionList.sections.map((s) => s.parent_id).filter((id): id is string => Boolean(id))));
  const shown = $derived(groups.flatMap(g => g.label && collapsedSet.has(g.key) ? [] : g.items));
  const positions = new Map<LibraryView, { order: DirectoryOrder | null; selected: string | null; top: number }>();
  function changeView(next: LibraryView): void {
    const body = library?.closest('.page-body');
    positions.set(view, { order, selected: activeSearchId, top: body?.scrollTop ?? 0 });
    if (next === 'recent') recent = recentIds(allItems);
    const saved = positions.get(next);
    view = next;
    order = saved?.order ?? null;
    selectRow(saved?.selected ?? null);
    void tick().then(() => { if (body && view === next) body.scrollTop = saved?.top ?? 0; });
  }
  // Take a snapshot when sorting so a live state change never moves a row under the pointer.
  function sortDirectory(next: DirectoryOrder | null) {
    order = next?.column !== 'session' ? next : { ...next, sessions: new Map(allItems.map(i => [
      i.id, drafts.has(i.id) ? '0 Draft' : openIds.has(i.id) ? '1 ' + rowStatus(i)?.word : '2 ' + rowStatus(i)?.word,
    ])) };
  }
  let listEl = $state<HTMLDivElement | null>(null);
  // Previewing a profile does not open it. Keep that selection on Back unless
  // the user moved to a different workbench tab while the list was away.
  const savedPosition = () => libraryPosition?.workspace === ws.currentId && libraryPosition.user === auth.me?.id ? libraryPosition : null;
  const prior = untrack(savedPosition);
  const workbench = untrack(() => workbenchOpenState.focusedId());
  let activeSearchId = $state<string | null>(prior?.workbench === workbench ? prior.id : workbench ?? prior?.id ?? null);
  let detailsId = $state<string | null>(null);
  const details = $derived(detailsId ? results.find(i => i.id === detailsId) ?? itemIndex.byId.get(detailsId) : undefined);
  const sharedHop = $derived(hasQuery && shown.length > 1 &&
    shown.some(i => i.hops?.some(h => addressMatches(h, q.trim().toLowerCase(), true))));
  $effect(() => { if (details?.conn) untrack(() => warmRowAccess(details?.conn)); });
  // Recent links carry a device-local visit ID. Resolve it again in this
  // account and workspace. Opening details must never start a connection.
  $effect(() => {
    const [mod, source, uid] = router.parts;
    if (mod !== 'connections' || source !== 'recent' || !uid || !connectionList.loaded || connectionList.loading) return;
    const workspace = ws.currentId, user = auth.me?.id;
    if (!workspace || !user || connectionList.error) return;
    let active = true;
    void import('../../lib/recentHistory').then(({ readHistory }) => {
      if (!active || workspace !== ws.currentId || user !== auth.me?.id) return;
      const visit = readHistory({ workspace, user }).entries.find(e => e.id === uid)?.visit;
      const item = visit?.kind === 'connection' && connectionList.rows.find(c =>
        c.id === visit.id && (!c.workspace_id || c.workspace_id === workspace));
      router.replace('connections');
      if (item) detailsId = item.id;
      else toasts.info('Connection unavailable', 'Check this workspace and your access.');
    }, () => { if (active) toasts.info('Couldn’t load Recent', 'Open Home and try again.'); });
    return () => { active = false; };
  });
  const isPageActive = usePageActive();
  // Freeze the first implicit match once visible, so a background refresh
  // cannot silently retarget Enter. Explicit search changes select afresh.
  $effect(() => {
    if (activeSearchItem && activeSearchId === null) activeSearchId = activeSearchItem.id;
  });
  const activeSearchItem = $derived(hasQuery ? resolveActiveSearchItem(shown, activeSearchId) : null);
  const tabStop = $derived(activeSearchItem?.id ?? (shown.some(i => i.id === activeSearchId) ? activeSearchId : shown[0]?.id));
  let wasPageActive = untrack(() => isPageActive());
  $effect(() => {
    const active = isPageActive(), returning = active && !wasPageActive;
    wasPageActive = active;
    if (!active) { sessionsOpen = false; detailsId = null; }
    if (!returning) return;
    return untrack(() => {
      const wb = workbenchOpenState.focusedId(), saved = savedPosition();
      if (saved && saved.workbench !== wb) { saved.workbench = wb; if (wb) { activeSearchId = wb; saved.id = wb; saved.keyboard = false; } }
      const el = listEl, body = el?.closest<HTMLElement>('.page-body'), matchedId = activeSearchItem?.id ?? null;
      if (!el || !body || !saved?.keyboard || saved.workbench !== wb || !matchedId || (saved.id !== null && saved.id !== matchedId)) return;
      if ((router.canForward || router.remembered) && router.parts.length === 1) return restoreSearchPreview(el, body, () => savedPosition() === saved && saved.keyboard ? (saved.id ?? activeSearchItem?.id ?? null) : null);
    });
  });
  function focusSearch(e: KeyboardEvent) {
    if (!isPageActive() || e.key !== '/' || e.isComposing || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey ||
        document.querySelector('[aria-modal="true"], [role="menu"]') ||
        (e.target instanceof HTMLElement && (e.target.isContentEditable || e.target.closest('input,textarea,select')))) return;
    e.preventDefault();
    searchInput?.focus();
    searchInput?.select();
  }
  function selectRow(id: string | null, keyboard = false): void {
    activeSearchId = id;
    const position = savedPosition();
    if (position) { position.id = id; position.keyboard = keyboard; }
  }
  function handleRowActivate(e: MouseEvent, item: ListItem): void { if (e.detail < 2) open(item); }
  function handleRowDetails(item: ListItem): void { selectRow(item.id, document.activeElement === searchInput); detailsId = item.id; }
  function handleRowWarm(item: ListItem): void {
    warmRowAccess(item.conn);
    if (item.conn) void loadCopyTools().catch(() => {});
  }
  // Preload the view only. Inspecting, scrolling or right-clicking must
  // never create a database connection, even briefly.
  function handleRowPrewarm(): void {
    void import('../../shell/pages.svelte').then(m => m.loadPage('database')).catch(() => {});
  }
  function opening(id: string): void {
    selectRow(id);
    // The user can open B, switch back to A in the workbench, then return.
    // Compare against B in that case, not the tab active on initial entry.
    const position = savedPosition();
    if (position) position.workbench = id;
  }
  // PageBody owns scrolling. The list may mount later, after the first fetch.
  function rememberBody(el: HTMLElement) {
    const body = el.closest<HTMLElement>('.page-body');
    if (!body) return;
    const saved = savedPosition();
    const matchedId = activeSearchItem?.id ?? null;
    const keyboard = !!saved?.keyboard && saved.workbench === workbench && !!matchedId && (saved.id === null || saved.id === matchedId);
    const position = { user: auth.me?.id, workspace: ws.currentId, workbench, id: activeSearchId, scrollTop: saved?.scrollTop ?? 0, keyboard };
    libraryPosition = position;
    body.scrollTop = position.scrollTop;
    const cancel = keyboard && saved === prior && (router.canForward || router.remembered) && router.parts.length === 1
      ? restoreSearchPreview(el, body, () => savedPosition() === position && position.keyboard ? (position.id ?? activeSearchItem?.id ?? null) : null)
      : undefined;
    const remember = () => { position.scrollTop = body.scrollTop; };
    body.addEventListener('scroll', remember, { passive: true });
    return { destroy() { cancel?.(); body.removeEventListener('scroll', remember); } };
  }
  async function stepRow(id: string, direction: 1 | -1): Promise<void> {
    const next = stepSearchSelection(shown, id, direction);
    if (!next) return;
    selectRow(next);
    await scrollSearchRowIntoView(listEl, next, shown.findIndex(i => i.id === next), density.compact ? 34 : 44);
    listEl?.querySelector<HTMLButtonElement>(`.conn-row[data-connection-id="${CSS.escape(next)}"] .tr-main`)?.focus({ preventScroll: true });
  }
  async function revealProfile(item: ListItem) {
    detailsId = null;
    environment = q = '';
    setKind('all');
    section = item.sectionId;
    collapsed = [];
    changeView('library');
    selectRow(item.id);
    await tick();
    const index = shown.findIndex(row => row.id === item.id);
    await scrollSearchRowIntoView(listEl, item.id, index, density.compact ? 34 : 44);
    listEl?.querySelector<HTMLButtonElement>(`.conn-row[data-connection-id="${CSS.escape(item.id)}"] .tr-main`)?.focus();
  }
  function previewAction(id: string): MenuItem {
    return { label: 'Show details', icon: 'eye', action: () => {
      selectRow(id);
      detailsId = id;
    } };
  }
  function onSearchKeydown(e: KeyboardEvent): void {
    // Never confirm a match while an IME composition is active.
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter' && e.altKey && activeSearchItem) {
      e.preventDefault();
      handleRowDetails(activeSearchItem);
      return;
    }
    if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && hasQuery && shown.length > 0) {
      e.preventDefault();
      const nextId = stepSearchSelection(shown, activeSearchId, e.key === 'ArrowDown' ? 1 : -1);
      if (nextId) {
        selectRow(nextId, true);
        void scrollSearchRowIntoView(listEl, nextId, shown.findIndex((i) => i.id === nextId), density.compact ? 34 : 44);
      }
    } else if (e.key === 'Enter' && activeSearchItem) {
      e.preventDefault();
      if (sharedHop) handleRowDetails(activeSearchItem);
      else open(activeSearchItem);
    } else if (e.key === 'Escape' && q) {
      e.preventDefault();
      q = '';
    }
  }
  const isEmpty = $derived(connectionList.loaded && !connectionList.error && !brokers.loading && !brokers.loadError && allItems.length === 0 && connectionList.sections.length === 0);
  // Hide/Escape returns focus to Add workspace. Keep it here while that button
  // is replaced, advancing only if the user stayed through the first load.
  let library = $state<HTMLDivElement>();
  let toolbarHeight = $state(0);
  let missing = false, restoring = false;
  $effect.pre(() => {
    restoring = missing && !!ws.currentId && !!library?.querySelector('.empty.page > button:focus');
    missing = !ws.currentId;
    if (restoring && router.parts[0] === 'connections') library?.focus();
  });
  $effect(() => {
    if (!isEmpty || !restoring) return;
    restoring = false;
    if (document.activeElement === library) library?.querySelector<HTMLButtonElement>('.empty.page > button.primary')?.focus();
  });

  function filterMenu(e: MouseEvent): void {
    const items: MenuItem[] = [
      ...connectionView.views.map(({ id, label }) => ({ label, checked: kind === id, action: () => setKind(id) })),
      ...presentKinds.filter((k) => k !== 'ssh' && k !== 'kafka').map((k) => ({ label: KIND_LABEL[k], checked: kind === k, action: () => setKind(k) })),
    ];
    if (viewport.isMobile || (library?.clientWidth ?? 0) < 780) items.push({ label: 'Sort by', children: [
      { label: hasQuery ? 'Relevance' : view === 'recent' ? 'Last opened' : 'Default', checked: !order, action: () => order = null },
      ...directoryColumns.map(([column, label]) => ({ label, checked: order?.column === column, action: () => sortDirectory({ column, descending: order?.column === column && !order.descending }) })),
    ] });
    if (connectionList.sections.length > 0) {
      items.push(
        { separator: true },
        { label: 'All sections', checked: section === null, action: () => (section = null) },
        ...sectionItems(section, id => (section = id)),
        { label: 'Ungrouped', checked: section === '', action: () => (section = '') },
      );
    }
    ctxMenu.show(e, items);
  }

  function open(item: ListItem): void {
    // Stamping a recent target immediately reorders the list. Ignore the
    // second pointer event while the workbench module is still mounting.
    if (window.location.hash.startsWith('#/database/')) return;
    opening(item.id);
    connectionList.stampOpened(item.id);
    router.go(`database/${item.id}`);
  }
  function rowStatus(item: ListItem) {
    return checks.busy(item.id) ? null : sessions.status(item);
  }
  let form = $state.raw<{ existing: Connection | null; prefill: ConnectionPrefill | null; kinds: ConnectionKind[] } | null>(null);
  let importOpen = $state(false);
  let clusterForm = $state.raw<{ cluster: BrokerCluster | null } | null>(null);
  let sftpFor = $state.raw<Connection | null>(null);
  let recoveryFor = $state.raw<Connection | null>(null);
  let drainFor = $state.raw<Connection | null>(null);
  let accessFor = $state.raw<Connection | null>(null);
  function closeSftp(): void {
    sftpFor = null; // SftpBrowser releases its state and in-flight operations on destroy.
  }
  $effect(() =>
    resourceAccess.subscribe((change) => {
      if (change.type !== 'reset' || !change.identity) return;
      form = clusterForm = null;
      sftpFor = accessFor = drainFor = recoveryFor = null;
      importOpen = false;
      q = environment = '';
      sessionsOpen = false; collapsed = []; positions.clear(); view = 'library'; order = null; recent = [];
      section = detailsId = activeSearchId = null;
      libraryPosition = null;
    }),
  );

  const ownerOnly = 'Only the owner can create connections';
  function newConnection(kinds: ConnectionKind[] = ALL_KINDS, prefill: ConnectionPrefill | null = null): void {
    if (!auth.isRoot) return;
    form = { existing: null, prefill, kinds };
  }
  function edit(c: Connection): void {
    form = { existing: c, prefill: null, kinds: ALL_KINDS };
  }
  function onSaved(c: Connection): void {
    const wasNew = !form?.existing;
    form = null;
    connectionList.upsert(c, !wasNew);
    void connectionList.refresh();
    // A new database opens straight into the workbench; SSH/custom wait for a click.
    if (wasNew && isDb(c)) open(fromConnection(c));
  }

  // One-shot prefill handed over by another page (AWS RDS "Open in Connections…").
  $effect(() => {
    if (!ws.currentId) return;
    let raw: string | null = null;
    try {
      raw = sessionStorage.getItem('otto.conn_prefill');
      if (raw) sessionStorage.removeItem('otto.conn_prefill');
    } catch {
      return;
    }
    if (!raw) return;
    if (!auth.isRoot) {
      toasts.info('Connection creation needs admin access', 'Copy the endpoint from AWS Console instead.');
      return;
    }
    const p = safeJsonParseObject<Record<string, unknown>>(raw, {}) as unknown as ConnectionPrefill;
    if (typeof p.host === 'string' && p.host.trim()) untrack(() => newConnection(ALL_KINDS, p));
  });

  function newMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Database…', icon: 'db', hint: 'MySQL, PostgreSQL, ClickHouse, MongoDB, Redis', action: () => newConnection(DB_KINDS) },
      { label: 'SSH host…', icon: 'terminal', action: () => newConnection(['ssh']) },
      { label: 'Custom CLI…', icon: 'terminal', action: () => newConnection(['custom']) },
      { label: 'Kafka cluster…', icon: engineGlyph('kafka'), action: () => (clusterForm = { cluster: null }) },
      { separator: true },
      { label: 'New section…', icon: 'folder', action: () => void showPrompt({ action: 'create' }) },
    ]);
  }

  $effect(() =>
    !isPageActive() ? undefined : registry.register('connections', [
      { id: 'conn.new', title: 'New connection…', group: 'Connections', keywords: 'database ssh mysql postgres mongo redis clickhouse kafka add', disabled: !auth.isRoot, run: () => newConnection() },
      { id: 'conn.import', title: 'Import connections…', group: 'Connections', keywords: 'workbench dbeaver datagrip nosqlbooster', disabled: !auth.isRoot, run: () => (importOpen = true) },
    ]),
  );

  const can = (c: Connection, op: string, cap: 'view' | 'edit' | 'admin' = 'edit'): boolean =>
    auth.isRoot || resourceAccess.can('connection', c.id, op, 'connections', cap);
  function warmRowAccess(c: Connection | undefined): void {
    if (!c || auth.isRoot) return;
    void resourceAccess.load('connection', c.id);
  }

  async function openBesideAgents(c: Connection): Promise<void> {
    const { database } = await import('../../lib/stores/database.svelte');
    await database.loadConnections();
    void database.openConnection(c.id);
    ws.openInSplit(DB_PANE_ID);
    router.go('agents');
  }

  async function moveTo(c: Connection, sectionId: string | null): Promise<void> {
    if ((c.section_id ?? null) === sectionId) return;
    try {
      const saved = await api.patch<Connection>(`/connections/${encodeURIComponent(c.id)}`, {
        name: c.name, kind: c.kind, params: c.params, first_command: c.first_command, section_id: sectionId,
        // Keep the guardrails — omitting them would reset to dev / writable.
        environment: c.environment, read_only: c.read_only,
      });
      connectionList.upsert(saved);
    } catch (e) {
      toastError('Couldn’t move', e);
    }
  }

  function sectionItems(current: string | null, select: (id: string) => void, exclude?: string): MenuItem[] {
    return connectionList.sections.filter(s => s.id !== exclude)
      .map(s => ({ label: pathOfSection(s.id), checked: current === s.id, action: () => select(s.id) }));
  }
  function moveItems(current: string | null, move: (id: string | null) => void, movingSection?: string): MenuItem[] {
    return [
      { label: movingSection ? 'Top level' : 'Ungrouped', checked: !current, action: () => move(null) },
      ...sectionItems(current, move, movingSection),
    ];
  }

  function connMenu(e: MouseEvent, c: Connection): void {
    warmRowAccess(c);
    showProfileMenu(e, c, profileActions);
  }
  function profileActions(c: Connection, tools?: typeof import('./connectionCopy')): MenuItem[] {
    const admin = can(c, 'configure', 'admin');
    return [
      { label: isDb(c) ? 'Open' : 'Open terminal', icon: isDb(c) ? 'db' : 'terminal', action: () => open(fromConnection(c)) },
      previewAction(c.id),
      copyAction(fromConnection(c)),
      ...(isDb(c) && workbenchOpenState.dbStoreLoaded && workbenchOpenState.openConnIds.includes(c.id)
        ? [{ label: 'Close when idle…', action: () => (drainFor = c) }] : []),
      ...(c.kind === 'ssh' && auth.isRoot ? [{ label: 'Recheck routes…', action: () => (recoveryFor = c) }] : []),
      pins.action(fromConnection(c)),
      ...(isDb(c) ? [{ label: 'Open beside agents (split)', icon: 'split', action: () => void openBesideAgents(c) }] : []),
      ...(c.kind === 'ssh' && can(c, 'sftp_read', 'view') ? [{ label: 'Browse files (SFTP)', icon: 'folder', action: () => (sftpFor = c) }] : []),
      ...(tools?.copyActions(c) ?? []),
      ...(isDb(c) ? popoutItems(`database/${c.id}`, c.name) : []),
      { separator: true },
      { label: 'Test', icon: 'refresh', disabled: checks.busy(c.id), action: () => void checks.test(fromConnection(c)) },
      ...(admin ? [{ label: 'Edit', icon: 'edit', action: () => edit(c) }] : []),
      ...(admin && auth.isRoot ? [{ label: 'Duplicate without password', icon: 'copy', action: () => void showPrompt({ action: 'duplicate', profile: c, edit }) }] : []),
      ...(admin && connectionList.sections.length > 0 ? [{ label: 'Move to section', icon: 'folder', children: moveItems(c.section_id, (id) => void moveTo(c, id)) }] : []),
      { label: auth.isRoot || can(c, 'manage_access', 'admin') ? 'Access…' : 'My access…', icon: 'key', action: () => (accessFor = c) },
      ...(admin ? [{ separator: true }, { label: 'Delete…', icon: 'trash', danger: true, action: () => void showPrompt({ action: 'removeProfile', profile: c }) }] : []),
    ];
  }

  function clusterMenu(e: MouseEvent, cl: BrokerCluster): void {
    ctxMenu.show(e, [
      { label: 'Open', icon: 'split', action: () => open(fromCluster(cl)) },
      previewAction(cl.id),
      copyAction(results.find(i => i.id === cl.id) ?? fromCluster(cl)),
      pins.action(fromCluster(cl)),
      { label: 'Test', icon: 'refresh', disabled: checks.busy(cl.id), action: () => void checks.test(fromCluster(cl)) },
      { label: 'Open in Message Brokers page', icon: 'split', action: () => { brokers.select(cl.id); router.go('brokers'); } },
      { separator: true },
      { label: 'Edit…', icon: 'edit', action: () => (clusterForm = { cluster: cl }) },
      ...(connectionList.sections.length > 0 ? [{ label: 'Move to section', icon: 'folder', children: moveItems(cl.section_id ?? null, (id) => void brokers.moveCluster(cl.id, id).catch((err: unknown) => toastError('Couldn’t move', err))) }] : []),
      { separator: true },
      { label: 'Remove…', icon: 'trash', danger: true, action: () => void showPrompt({ action: 'removeCluster', cluster: cl }) },
    ]);
  }

  function itemMenu(e: MouseEvent, item: ListItem): void {
    e.preventDefault();
    if (item.conn) connMenu(e, item.conn);
    else if (item.cluster) clusterMenu(e, item.cluster);
  }

  // Menus stay synchronous. Ignore a late chunk after navigation or a
  // newer prompt instead of replacing the user's current dialog.
  let promptRevision = 0;
  async function showPrompt(request: ConnectionPrompt): Promise<void> {
    const workspace = ws.currentId, user = auth.me?.id;
    if (!workspace) return;
    const revision = ++promptRevision;
    const current = () => workspace === ws.currentId && user === auth.me?.id;
    try {
      const { promptConnection } = await import('./connectionPrompts');
      if (revision === promptRevision && library?.isConnected && current() && !confirmer.open) {
        await promptConnection(request, workspace, current, refreshConnections);
      }
    } catch (e) {
      if (current()) toastError('Couldn’t open the dialog', e);
    }
  }
  function sectionMenu(e: MouseEvent, sec: ConnectionSection): void {
    ctxMenu.show(e, [
      { label: 'Add sub-section…', icon: 'plus', action: () => void showPrompt({ action: 'create', parent: sec }) },
      { label: 'Rename…', icon: 'edit', action: () => void showPrompt({ action: 'rename', section: sec }) },
      { label: 'Move into', icon: 'folder', children: moveItems(sec.parent_id ?? null, id => void moveSection(sec, id), sec.id) },
      { separator: true },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void showPrompt({ action: 'delete', section: sec }) },
    ]);
  }
  async function moveSection(sec: ConnectionSection, parentId: string | null): Promise<void> {
    if ((sec.parent_id ?? null) === parentId) return;
    try {
      const updated = await api.post<ConnectionSection>(`/connection-sections/${encodeURIComponent(sec.id)}/move`, { parent_id: parentId });
      connectionList.sections = connectionList.sections.map(s => s.id === sec.id ? updated : s);
    } catch (e) {
      toastError('Couldn’t move', e);
    }
  }

  function copyAction(item: ListItem): MenuItem {
    return { label: 'Copy details with environment', icon: 'copy', action: () => void copyWithToast(copySummary(item), 'Connection details') };
  }
  const envWord = (item: ListItem) => environmentLabel(item, sharedHop);
  const subtitle = $derived(ws.currentId && connectionList.loaded && allItems.length > 0 ? `${allItems.length} saved` : undefined);
</script>
<svelte:window onkeydown={focusSearch} />
<div class="conn-root">
<PageHeader title="Connections" {subtitle} more={moreItems}>
  {#snippet actions()}
    {#each tools.filter(({ id }) => pinnedSet.has(id)) as tool (tool.id)}
      <button class="icon-btn" data-icon={tool.icon} disabled={tool.disabled} onclick={tool.action} aria-label={tool.label} title={tool.label}><Icon name={tool.icon} size={14} /></button>
    {/each}
    {#if ws.currentId && !isEmpty}
      <button class="btn small primary" disabled={!auth.isRoot} aria-label="New connection" title={auth.isRoot ? 'New connection — database, SSH host, custom CLI or Kafka cluster' : ownerOnly} aria-haspopup="menu" onclick={newMenu}>
        <Icon name="plus" size={12} /><span class="ph-action-label">New connection <Icon name="chevronDown" size={12} /></span>
      </button>
    {/if}
  {/snippet}
</PageHeader>
<PageBody onrefresh={refreshConnections}>
  <div class="conn-page" tabindex="-1" bind:this={library} style:--toolbar-height={toolbarHeight + 'px'}>
    {#if !ws.currentId && ws.listSettled}
      <LazyMount lazy={WorkspaceLazy} what="workspace options" />
    {:else}
      {#if !isEmpty}
        <div class="directory-tools" bind:clientHeight={toolbarHeight}>
        <ConnectionToolbar bind:query={q} bind:environment bind:input={searchInput} {view} {kind}
          section={section === null ? null : section === '' ? 'Ungrouped' : pathOfSection(section)}
          current={activeSearchItem} matches={shown.length} {sessionCount} draftCount={drafts.size}
          env={activeSearchItem ? envWord(activeSearchItem) : ''} label={labels.get(activeSearchItem?.id ?? '') ?? ''}
          oninput={value => { order = null; selectRow(null, !!value.trim()); }}
          onkeydown={onSearchKeydown} onview={changeView} onfilter={filterMenu}
          onclearKind={() => setKind('all')} onclearSection={() => section = null}
          ondetails={handleRowDetails} onopen={open} onsessions={() => sessionsOpen = true} />
        </div>
      {/if}
      {#if sessionsOpen && sessionCount}
        <Modal title="Open sessions" width={620} onclose={() => sessionsOpen = false}>
          <LazyMount lazy={SessionsLazy} what="open sessions" quiet props={{ selectRow: opening, labels }} />
        </Modal>
      {/if}
      {#if brokers.loadError}
        <LoadState what="Kafka clusters" variant="compact" error={brokers.loadError} loading={brokers.loading} empty={brokers.clusters.length === 0}
          onretry={refreshClusters} />
      {/if}
      <LoadState
        what="connections"
        variant="page"
        loading={connectionList.loading || !connectionList.loaded || (allItems.length === 0 && brokers.loading)}
        error={connectionList.error}
        issue={connectionList.loadIssue}
        empty={!connectionList.loaded || isEmpty || allItems.length === 0 && (brokers.loading || !!connectionList.error)}
        onretry={() => void connectionList.refresh()}
      >
        {#snippet emptyView()}
          <EmptyState
            variant="page"
            icon="plug"
            title="No connections yet"
            body="Add a database (MySQL, PostgreSQL, ClickHouse, MongoDB, Redis), an SSH host or a custom CLI, then open it to query, browse its tables or get a terminal."
            actionLabel={auth.isRoot ? 'New connection' : undefined}
            actionIcon="plus"
            onaction={auth.isRoot ? () => newConnection() : undefined}
          >
            {#if auth.isRoot}
              <div class="empty-alt">
                <button class="btn ghost small" onclick={() => (clusterForm = { cluster: null })}><Icon name={engineGlyph('kafka')} size={12} /> Add a Kafka cluster</button>
                <button class="btn ghost small" onclick={() => (importOpen = true)}><Icon name="arrowDown" size={12} /> Import from another tool…</button>
              </div>
            {:else}
              <p class="empty-note">Only the owner can add connections.</p>
            {/if}
          </EmptyState>
        {/snippet}
        {#if !results.length && !narrowed && view !== 'library'}
          <EmptyState icon={view === 'pinned' ? 'pin' : 'clock'} title={view === 'pinned' ? 'No pinned connections' : 'No recent connections'}
            body={view === 'pinned' ? 'Choose Pin in the details of a connection to find it here.' : 'Open a saved profile to add it here.'}
            actionLabel="Show library" onaction={() => changeView('library')} />
        {:else if results.length === 0 && narrowed}
          <EmptyState icon="search" title="No matches" body="No connection matches this search or filter." actionLabel="Clear" actionKind="secondary" onaction={() => { q = environment = ''; setKind('all'); section = null; changeView('library'); }} />
        {:else}
          <DirectoryHeading {order} {hasQuery} {view} onsort={sortDirectory} />
          <div
            class="conn-list"
            bind:this={listEl}
            use:rememberBody
            id={hasQuery ? 'conn-search-grid' : undefined}
            role={hasQuery ? 'grid' : undefined}
            aria-label={hasQuery ? 'Matching connections' : undefined}
          >
            {#each groups as g (g.key)}
              {@const sec = g.section}
              {#if g.label === null}
                {@render rows(g.items)}
              {:else}
                <InboxFold label={g.label} count={g.items.length}>
                  {#snippet leading()}
                    {#if g.items.length}
                      {@const folded = collapsedSet.has(g.key)}
                      <button class="icon-btn fold-toggle" aria-expanded={!folded} title={folded ? 'Expand' : 'Collapse'} aria-label="{folded ? 'Expand' : 'Collapse'} {g.label}"
                        onclick={() => collapsed = folded ? collapsed.filter(key => key !== g.key) : [...collapsed, g.key]}>
                        <Icon name={folded ? 'chevronRight' : 'chevronDown'} size={14} />
                      </button>
                    {/if}
                  {/snippet}
                  {#snippet actions()}
                    {#if sec}
                      <button class="icon-btn" aria-label="Section actions for {sec.name}" title="Section actions" onclick={(e) => sectionMenu(e, sec)}><Icon name="more" size={14} /></button>
                    {/if}
                  {/snippet}
                  {#if sec && g.items.length === 0 && !parentSectionIds.has(sec.id)}<p class="conn-empty-sec">No connections in this section.</p>{/if}
                  {#if !collapsedSet.has(g.key)}{@render rows(g.items)}{/if}
                </InboxFold>
              {/if}
            {/each}
          </div>
        {/if}
      </LoadState>
    {/if}
  </div>
</PageBody>
</div>

{#if details}
  {@const item = details}
  <!-- Capture focus and Escape immediately, including during a cold import. -->
  <Modal title="Connection details" width={480} onclose={() => (detailsId = null)}>
    <LazyMount lazy={OverviewLazy} what="connection details" props={{
      item, items: allItems, onpeer: (peer: ListItem) => handleRowDetails(peer), label: item.name, identity: labels.get(item.id), folder: pathOfSection(item.sectionId), onreveal: () => revealProfile(item),
      oncopy: () => copyWithToast(item.destination, 'Destination'),
      onedit: item.conn && can(item.conn, 'configure', 'admin') ? () => { detailsId = null; if (item.conn) edit(item.conn); } : undefined,
      pin: pins.action(item), pinned: pins.isPinned(item),
      status: rowStatus(item), environment: envWord(item), onopen: () => open(item),
      check: connectionList.checks[item.id], ontest: () => void checks.test(item),
    }} />
  </Modal>
{/if}

{#snippet rows(items: ListItem[])}
  {#key density.compact}
  <WindowedRows {items} keyOf={(i) => i.id} rowSel=".conn-row" min={viewport.isMobile || items.some(i => !!rowStatus(i)?.reason) ? items.length : 160} rowH={density.compact ? 34 : 44} overscan={8}>{#snippet render(item)}
    <ConnectionRow {item} label={labels.get(item.id) ?? item.name} status={rowStatus(item)} env={envWord(item)} compact={density.compact}
      pinned={pins.isPinned(item)} section={hasQuery || view !== 'library' ? pathOfSection(item.sectionId) : ''}
      current={currentId === item.id} draft={drafts.has(item.id)} opened={openIds.has(item.id)}
      lastUsed={view === 'recent' && item.lastOpened ? rel(Date.parse(item.lastOpened)) : ''}
      onselect={selectRow} onstep={stepRow} tabbable={tabStop === item.id}
      selected={(activeSearchItem?.id ?? activeSearchId) === item.id} optionId={hasQuery ? searchOptionId(item.id) : undefined}
      onactivate={handleRowActivate} ondetails={handleRowDetails} onwarm={handleRowWarm} onprewarm={handleRowPrewarm} onmenu={itemMenu} ontest={checks.test} />
  {/snippet}</WindowedRows>
  {/key}
{/snippet}

{#if form}
  <LazyMount lazy={FormLazy} what="the connection form" quiet onerror={() => (form = null)}
    props={{ existing: form.existing, prefill: form.prefill, kinds: form.kinds, onclose: () => (form = null), onsaved: onSaved }} />
{/if}
{#if importOpen && ws.currentId}
  <LazyMount lazy={ImportLazy} what="the import dialog" quiet onerror={() => (importOpen = false)}
    props={{ wsId: ws.currentId, onclose: () => (importOpen = false), onimported: () => void connectionList.refresh() }} />
{/if}
{#if clusterForm}
  <LazyMount lazy={ClusterFormLazy} what="the cluster form" quiet onerror={() => (clusterForm = null)}
    props={{ cluster: clusterForm.cluster, onclose: () => { clusterForm = null; void refreshClusters(); } }} />
{/if}
{#if sftpFor}
  <LazyMount lazy={SftpLazy} what="the SFTP browser" quiet onerror={closeSftp} props={{ conn: sftpFor, onclose: closeSftp }} />
{/if}
{#if recoveryFor}
  <LazyMount lazy={RecoveryLazy} what="route checks" props={{ profile: recoveryFor, items: allItems, check: checks.test, onclose: () => recoveryFor = null }} />
{/if}
{#if drainFor}
  <LazyMount lazy={DrainLazy} what="active queries" props={{ profile: drainFor, onclose: () => drainFor = null }} />
{/if}
{#if accessFor}
  <Modal title={`Access · ${accessFor.name}`} width={820} onclose={() => (accessFor = null)}>
    <LazyMount lazy={AccessLazy} what="access settings" variant="panel" props={{ kind: 'connection', resourceId: accessFor.id, selfOnly: !auth.isRoot && !can(accessFor, 'manage_access', 'admin') }} />
  </Modal>
{/if}

<style>
  .conn-root { height: 100%; display: flex; flex-direction: column; min-height: 0; min-width: 0; }
  .conn-root > :global(.page-body) { overflow-anchor: none; }
  .conn-page {
    container: directory / inline-size;
    --directory-grid: minmax(0, 1.1fr) 112px minmax(0, 1.35fr) 158px 106px;
    --directory-actions: 72px;
    min-inline-size: 0;
  }
  @media (min-width: 1025px) and (min-height: 540px) {
    .directory-tools { position: sticky; inset-block-start: 0; background: var(--bg); z-index: 2; }
    .conn-list :global(.conn-row) { scroll-margin-block-start: calc(var(--toolbar-height) + 34px); }
  }
  .conn-list { display: flex; flex-direction: column; }
  .conn-list :global(.if-head) { min-block-size: 34px; padding-inline: var(--sp-3); background: var(--surface-2); color: var(--text-dim); }
  .conn-list :global(.if-label) { padding: 0; color: var(--text); font-size: var(--fs-s); font-weight: 600; }
  @media (max-width: 1024px), (pointer: coarse) {
    .conn-page { --directory-actions: 88px; }
    .conn-root :global(.phone-top .hc-btn) { min-inline-size: 44px; }
    .conn-list :global(.if-head .icon-btn) { min-block-size: 44px; min-inline-size: 44px; }
  }
  .conn-empty-sec { margin: 0; padding: var(--sp-2) var(--sp-5); font-size: var(--fs-s); color: var(--text-dim); }
  .empty-alt { display: flex; flex-wrap: wrap; justify-content: center; gap: var(--sp-2); margin-block-start: var(--sp-3); }
  .empty-note { margin: var(--sp-3) 0 0; color: var(--text-dim); font-size: var(--fs-s); }
</style>
