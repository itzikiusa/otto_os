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
  import ConnectionGroup from './ConnectionGroup.svelte';
  import ConnectionsSwitch from '../../lib/database/ConnectionsSwitch.svelte';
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
  import { followRecent } from './recentOrder.svelte';
  import WindowedRows from '../../lib/components/WindowedRows.svelte';
  import type { ConnectionPrompt } from './connectionPrompts';
  import { createListDensity } from '../../lib/stores/listDensity.svelte';
  import { createConnectionPins } from './connectionPins.svelte';
  import Notice from '../../lib/components/Notice.svelte';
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
  import { loadErrorText } from '../../lib/loadError';
  import { copyWithToast } from '../../lib/clipboard';
  import { connectionUriWithoutPassword } from './connectionUriFormat';
  import { popoutItems } from '../../lib/popoutMenu';
  import { lsGet, lsSet } from '../../lib/storage';
  import { buildDbCliSnippet, cliLabelForKind } from '../../lib/database/cliSnippet';
  import { directorySessions } from './directorySessions.svelte';
  import { directoryDrag, nestsInItself } from './directoryDrag.svelte';
  import { testCluster } from './clusterTest';
  import type { ConnectionPrefill } from './ConnectionForm.svelte';
  import type { BrokerCluster, Connection, ConnectionKind, ConnectionSection, DbTestResult, TestConnectionResp } from '../../lib/api/types';
  import {
    DATABASE_KINDS as DB_KINDS, KIND_LABEL, KIND_ORDER, buildSectionIndex, fromCluster, fromConnection, directoryGroups, recentIds, byLastUsed, directoryColumns, type DirectoryOrder, rankItems,
    resolveActiveSearchItem, stepSearchSelection, type ListItem,
  } from './connectionRows';
  const WorkspaceLazy = lazyComponent(() => import('../../lib/components/ConnectionWorkspace.svelte'));
  const OverviewLazy = lazyComponent(() => import('./ConnectionOverview.svelte'));
  const FormLazy = lazyComponent(() => import('./ConnectionForm.svelte'));
  const ImportLazy = lazyComponent(() => import('./ConnectionImportDialog.svelte'));
  const ClusterFormLazy = lazyComponent(() => import('../brokers/ClusterForm.svelte')); // ui-guards: allow — Kafka clusters are created from this list
  const SftpLazy = lazyComponent(() => import('./SftpBrowser.svelte'));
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
  let testing = $state.raw<Record<string, true>>({});
  const sessions = directorySessions();
  const allItems = $derived([
    ...connectionList.rows.map(fromConnection),
    ...brokers.clusters.map(cl => fromCluster(cl, connectionList.openedAt[cl.id])),
  ]);
  const labels = $derived(connectionLabels(allItems, row => row.kind === 'kafka' ? row.environment : row.destination || row.environment, 'suffix'));
  const hasQuery = $derived(q.trim().length > 0);
  let order = $state.raw<DirectoryOrder | null>(null);
  const byUse = $derived(order?.column === 'used');
  const recent = followRecent({ active: () => byUse && isPageActive(), items: () => allItems, list: () => listEl });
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
  const drafts = $derived(workbenchOpenState.draftCounts());
  const currentId = $derived(workbenchOpenState.focusedId());
  const narrowed = $derived(hasQuery || environment !== '' || kind !== 'all' || section !== null);
  const results = $derived.by(() => {
    const rows = environment ? allItems.filter(i => i.environment === environment) : allItems;
    const ranked = rankItems(rows, { q, kind, section }, connectionList.sections, sessions.connected);
    return byUse && !hasQuery ? byLastUsed(ranked, recent.ids) : ranked;
  });
  // One section picked in the filter is read as that folder: every row in it,
  // open and pinned ones included.
  const groups = $derived(directoryGroups(results, connectionList.sections, {
    narrowed, flat: hasQuery || byUse, order,
    isOpen: i => section === null && openIds.has(i.id), isPinned: i => section === null && pins.isPinned(i),
  }));
  let collapsed = $state.raw<string[]>([]);
  const collapsedSet = $derived(new Set(collapsed));
  const parentSectionIds = $derived(new Set(connectionList.sections.map((s) => s.parent_id).filter((id): id is string => Boolean(id))));
  const shown = $derived(groups.flatMap(g => g.label && collapsedSet.has(g.key) ? [] : g.items));
  // Take a snapshot when sorting so a live state change never moves a row under the pointer.
  function sortDirectory(next: DirectoryOrder | null) {
    if (next?.column === 'used') recent.take(recentIds(allItems));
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
  const details = $derived(detailsId ? itemIndex.byId.get(detailsId) : undefined);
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
  function handleRowWarm(item: ListItem): void { warmRowAccess(item.conn); }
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
    order = null;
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
      open(activeSearchItem);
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
    items.push({ label: 'Sort by', children: [
      { label: hasQuery ? 'Relevance' : 'Default', checked: !order || (hasQuery && byUse), action: () => order = null },
      ...directoryColumns.filter(([column]) => column !== 'used' || !hasQuery).map(([column, label]) => {
        const on = order?.column === column, descending = on && !order?.descending;
        return { label: on && column !== 'used' ? `${label}, ${order?.descending ? 'descending' : 'ascending'}` : label, checked: on, action: () => sortDirectory({ column, descending }) };
      }),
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
    recent.opened(item.id);
    connectionList.stampOpened(item.id);
    router.go(`database/${item.id}`);
  }
  function rowStatus(item: ListItem) {
    return testing[item.id] ? null : sessions.status(item);
  }
  let form = $state.raw<{ existing: Connection | null; prefill: ConnectionPrefill | null; kinds: ConnectionKind[] } | null>(null);
  let importOpen = $state(false);
  let clusterForm = $state.raw<{ cluster: BrokerCluster | null } | null>(null);
  let sftpFor = $state.raw<Connection | null>(null);
  let accessFor = $state.raw<Connection | null>(null);
  function closeSftp(): void {
    sftpFor = null; // SftpBrowser releases its state and in-flight operations on destroy.
  }
  $effect(() =>
    resourceAccess.subscribe((change) => {
      if (change.type !== 'reset' || !change.identity) return;
      form = clusterForm = null;
      sftpFor = accessFor = null;
      importOpen = false;
      q = environment = '';
      sessionsOpen = false; collapsed = []; order = null; recent.take([]);
      section = detailsId = activeSearchId = null;
      libraryPosition = null;
    }),
  );

  const ownerOnly = 'Only the owner can add databases, SSH hosts and custom CLIs';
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
    // Editors can add clusters and sections; the other kinds need the owner.
    const own = auth.isRoot ? {} : { disabled: true, title: ownerOnly };
    ctxMenu.show(e, [
      { label: 'Database…', icon: 'db', hint: 'MySQL, PostgreSQL, ClickHouse, MongoDB, Redis', ...own, action: () => newConnection(DB_KINDS) },
      { label: 'SSH host…', icon: 'terminal', ...own, action: () => newConnection(['ssh']) },
      { label: 'Custom CLI…', icon: 'terminal', ...own, action: () => newConnection(['custom']) },
      { label: 'Kafka cluster…', icon: engineGlyph('kafka'), action: () => (clusterForm = { cluster: null }) },
      { separator: true },
      { label: 'New section…', icon: 'folder', action: () => void showPrompt({ action: 'create' }) },
    ], { wide: true });
  }

  $effect(() =>
    !isPageActive() ? undefined : registry.register('connections', [
      { id: 'conn.new', title: 'New connection…', group: 'Connections', keywords: 'database ssh mysql postgres mongo redis clickhouse kafka add', disabled: !auth.isRoot, run: () => newConnection() },
      { id: 'conn.import', title: 'Import connections…', group: 'Connections', keywords: 'workbench dbeaver datagrip nosqlbooster', disabled: !auth.isRoot, run: () => (importOpen = true) },
      { id: 'brokers.add', title: 'Add a Kafka cluster…', group: 'Message Brokers', keywords: 'kafka broker new', run: () => (clusterForm = { cluster: null }) },
      { id: 'brokers.refresh', title: 'Refresh Kafka clusters', group: 'Message Brokers', keywords: 'kafka reload', run: () => void refreshConnections() },
      ...brokers.clusters.map(cl => ({
        id: `brokers.open.${cl.id}`, title: `Open cluster ${labels.get(cl.id) ?? cl.name}`, group: 'Message Brokers', detail: cl.environment, keywords: 'kafka broker topics groups',
        run: () => open(fromCluster(cl)),
      })),
    ]),
  );

  const can = (c: Connection, op: string, cap: 'view' | 'edit' | 'admin' = 'edit'): boolean =>
    auth.isRoot || resourceAccess.can('connection', c.id, op, 'connections', cap);
  function warmRowAccess(c: Connection | undefined): void {
    if (!c || auth.isRoot) return;
    void resourceAccess.load('connection', c.id);
  }

  async function test(c: Connection): Promise<void> {
    if (testing[c.id]) return;
    const current = connectionList.captureRevision(c);
    testing = { ...testing, [c.id]: true };
    try {
      if (isDb(c)) {
        const r = await api.post<DbTestResult>(`/connections/${encodeURIComponent(c.id)}/db/test`, {});
        if (current()) connectionList.recordCheck(c.id, { ok: r.ok, message: r.message, latencyMs: r.latency_ms ?? null, serverVersion: r.server_version ?? null });
      } else {
        const r = await api.post<TestConnectionResp>(`/connections/${encodeURIComponent(c.id)}/test`, {});
        if (current()) connectionList.recordCheck(c.id, { ok: r.ok, message: r.message, latencyMs: r.latency_ms });
      }
    } catch (e) {
      const reason = loadErrorText(e);
      if (current()) connectionList.recordCheck(c.id, { ok: false, message: `Test couldn’t complete — ${reason}`, latencyMs: null });
    } finally {
      const { [c.id]: _, ...rest } = testing;
      testing = rest;
    }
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

  const moveCluster = (id: string, to: string | null): void => void brokers.moveCluster(id, to).catch((e: unknown) => toastError('Couldn’t move', e));
  const dragging = directoryDrag({ cluster: moveCluster, section: (id, to) => {
    const sec = connectionList.sections.find(s => s.id === id);
    if (sec) void moveSection(sec, to);
  } });

  function sectionItems(current: string | null, select: (id: string) => void, exclude?: string): MenuItem[] {
    return connectionList.sections.filter(s => !exclude || !nestsInItself(connectionList.sections, exclude, s.id))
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
    const cli = buildDbCliSnippet(c);
    const cliName = cliLabelForKind(c.kind);
    const uri = connectionUriWithoutPassword(c);
    const admin = can(c, 'configure', 'admin');
    ctxMenu.show(e, [
      { label: isDb(c) ? 'Open' : 'Open terminal', icon: isDb(c) ? 'db' : 'terminal', action: () => open(fromConnection(c)) },
      previewAction(c.id),
      pins.action(fromConnection(c)),
      ...(isDb(c) ? [{ label: 'Open beside agents (split)', icon: 'split', action: () => void openBesideAgents(c) }] : []),
      ...(c.kind === 'ssh' && can(c, 'sftp_read', 'view') ? [{ label: 'Browse files (SFTP)', icon: 'folder', action: () => (sftpFor = c) }] : []),
      ...(cli && cliName ? [{ label: `Copy as ${cliName}`, icon: 'copy', action: () => void copyWithToast(cli, `${cliName} command`) }] : []),
      ...(uri ? [{ label: 'Copy connection URI (no password)', icon: 'copy', action: () => void copyWithToast(uri, 'Connection URI') }] : []),
      ...(isDb(c) ? popoutItems(`database/${c.id}`, c.name) : []),
      { separator: true },
      { label: 'Test', icon: 'refresh', disabled: !!testing[c.id], action: () => void test(c) },
      ...(admin ? [{ label: 'Edit', icon: 'edit', action: () => edit(c) }] : []),
      ...(admin && auth.isRoot ? [{ label: 'Duplicate without password', icon: 'copy', action: () => void showPrompt({ action: 'duplicate', profile: c, edit }) }] : []),
      ...(admin && connectionList.sections.length > 0 ? [{ label: 'Move to section', icon: 'folder', children: moveItems(c.section_id, (id) => void moveTo(c, id)) }] : []),
      ...(auth.isRoot || can(c, 'manage_access', 'admin') ? [{ label: 'Access…', icon: 'key', action: () => (accessFor = c) }] : []),
      ...(admin ? [{ separator: true }, { label: 'Delete…', icon: 'trash', danger: true, action: () => void showPrompt({ action: 'removeProfile', profile: c }) }] : []),
    ]);
  }

  async function testKafka(cl: BrokerCluster): Promise<void> {
    if (testing[cl.id]) return;
    testing = { ...testing, [cl.id]: true };
    await testCluster(cl);
    const { [cl.id]: _, ...rest } = testing;
    testing = rest;
  }

  function clusterMenu(e: MouseEvent, cl: BrokerCluster): void {
    ctxMenu.show(e, [
      { label: 'Open', icon: 'split', action: () => open(fromCluster(cl)) },
      previewAction(cl.id),
      pins.action(fromCluster(cl)),
      { separator: true },
      { label: 'Test', icon: 'refresh', disabled: !!testing[cl.id], action: () => void testKafka(cl) },
      { label: 'Edit…', icon: 'edit', action: () => (clusterForm = { cluster: cl }) },
      ...(connectionList.sections.length > 0 ? [{ label: 'Move to section', icon: 'folder', children: moveItems(cl.section_id ?? null, (id) => moveCluster(cl.id, id)) }] : []),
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
    if (nestsInItself(connectionList.sections, sec.id, parentId)) {
      toasts.error('Invalid move', 'Cannot nest a section inside itself');
      return;
    }
    try {
      const updated = await api.post<ConnectionSection>(`/connection-sections/${encodeURIComponent(sec.id)}/move`, { parent_id: parentId });
      connectionList.sections = connectionList.sections.map(s => s.id === sec.id ? updated : s);
    } catch (e) {
      toastError('Couldn’t move', e);
    }
  }

  function envWord(i: ListItem): string {
    const env = i.environment === 'prod' ? 'Production' : i.environment === 'staging' ? 'Staging' : i.environment === 'dev' ? 'Development' : '';
    return [env, i.readOnly ? 'read-only' : ''].filter(Boolean).join(' · ');
  }
</script>
<svelte:window onkeydown={focusSearch} onpointerdown={dragging.end} />
<div class="conn-root">
{#snippet showing()}
  <ConnectionsSwitch active="all" count={sessionCount} drafts={drafts.size} saved={connectionList.loaded ? allItems.length : 0} />
  {#if sessionCount}
    <button type="button" class="icon-btn" title="Search what is open" aria-haspopup="dialog" data-testid="conn-open-sessions"
      aria-label="Open sessions ({sessionCount}){drafts.size ? `, ${drafts.size} with drafts` : ''}" onclick={() => sessionsOpen = true}><Icon name="search" size={14} /></button>
  {/if}
{/snippet}
<PageHeader title="Connections" more={moreItems} tabs={ws.currentId && !isEmpty ? showing : undefined}>
  {#snippet actions()}
    {#each tools.filter(({ id }) => pinnedSet.has(id)) as tool (tool.id)}
      <button class="icon-btn" data-icon={tool.icon} disabled={tool.disabled} onclick={tool.action} aria-label={tool.label} title={tool.label}><Icon name={tool.icon} size={14} /></button>
    {/each}
    {#if ws.currentId && !isEmpty}
      <button class="btn small" data-keep aria-label="New connection" title="New connection — database, SSH host, custom CLI or Kafka cluster" aria-haspopup="menu" onclick={newMenu}>
        <Icon name="plus" size={12} /><span class="ph-action-label">New connection</span>{#if !viewport.isPhone}<Icon name="chevronDown" size={12} />{/if}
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
        <ConnectionToolbar bind:query={q} bind:environment bind:input={searchInput} {kind}
          section={section === null ? null : section === '' ? 'Ungrouped' : pathOfSection(section)}
          current={activeSearchItem} matches={shown.length}
          env={activeSearchItem ? envWord(activeSearchItem) : ''} label={labels.get(activeSearchItem?.id ?? '') ?? ''}
          oninput={value => { if (!byUse) order = null; selectRow(null, !!value.trim()); }}
          onkeydown={onSearchKeydown} onfilter={filterMenu}
          onclearKind={() => setKind('all')} onclearSection={() => section = null}
          ondetails={handleRowDetails} onopen={open} />
        </div>
      {/if}
      {#if brokers.goneNotice}<Notice title="Cluster deleted" ondismiss={() => (brokers.goneNotice = false)}>The Kafka cluster you had open was deleted on another device.</Notice>{/if}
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
            <div class="empty-alt">
              <button class="btn ghost small" onclick={() => (clusterForm = { cluster: null })}><Icon name={engineGlyph('kafka')} size={12} /> Add a Kafka cluster</button>
              {#if auth.isRoot}<button class="btn ghost small" onclick={() => (importOpen = true)}><Icon name="arrowDown" size={12} /> Import from another tool…</button>{/if}
            </div>
            {#if !auth.isRoot}<p class="empty-note">{ownerOnly}.</p>{/if}
          </EmptyState>
        {/snippet}
        {#if results.length === 0 && narrowed}
          <EmptyState icon="search" title="No matches" body="No connection matches this search or filter." actionLabel="Clear" actionKind="secondary" onaction={() => { q = environment = ''; setKind('all'); section = null; }} />
        {:else}
          <div
            class="conn-list"
            bind:this={listEl}
            use:rememberBody
            id={hasQuery ? 'conn-search-grid' : undefined}
            role={hasQuery ? 'grid' : undefined}
            aria-label={hasQuery ? 'Matching connections' : undefined}
          >
            {#each dragging.groups(groups) as g (g.key)}
              {@const sec = g.section}
              {#if g.label === null}
                {@render rows(g.items, g.key)}
              {:else}
                {@const folded = collapsedSet.has(g.key)}
                <ConnectionGroup label={g.label} count={g.items.length} {folded} drag={dragging.heading(g)} drop={dragging.takes(g)}
                  onfold={() => collapsed = folded ? collapsed.filter(key => key !== g.key) : [...collapsed, g.key]}
                  onmenu={sec ? (e) => sectionMenu(e, sec) : undefined} menuLabel={sec ? `Section actions for ${sec.name}` : undefined}>
                  {#if sec && g.items.length === 0 && !parentSectionIds.has(sec.id)}<p class="conn-empty-sec">{g.listedAbove ? 'All listed above.' : 'No connections in this section.'}</p>{/if}
                  {#if !folded}{@render rows(g.items, g.key)}{/if}
                </ConnectionGroup>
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
      item, label: item.name, identity: labels.get(item.id), folder: pathOfSection(item.sectionId), onreveal: () => revealProfile(item),
      oncopy: () => copyWithToast(item.destination, 'Destination'),
      onedit: item.conn && can(item.conn, 'configure', 'admin') ? () => { detailsId = null; if (item.conn) edit(item.conn); } : undefined,
      pin: pins.action(item), pinned: pins.isPinned(item),
      status: rowStatus(item), environment: envWord(item), onopen: () => open(item),
      check: connectionList.checks[item.id], ontest: item.conn ? () => item.conn && void test(item.conn) : undefined,
    }} />
  </Modal>
{/if}

{#snippet rows(items: ListItem[], group: string)}
  {#key density.compact}
  <WindowedRows {items} keyOf={(i) => i.id} rowSel=".conn-row" min={viewport.isMobile ? items.length : 160} rowH={density.compact ? 34 : 44} overscan={8}>{#snippet render(item)}
    <ConnectionRow {item} label={labels.get(item.id) ?? item.name} status={rowStatus(item)} env={envWord(item)} compact={density.compact}
      pinned={group !== 'pinned' && pins.isPinned(item)} section={pathOfSection(item.sectionId)} searching={hasQuery}
      current={currentId === item.id} drafts={drafts.get(item.id) ?? 0} opened={openIds.has(item.id)} since={sessions.since(item)}
      drag={item.cluster && group !== 'flat' ? dragging.row(item.id) : undefined}
      onselect={selectRow} onstep={stepRow} tabbable={tabStop === item.id}
      selected={(activeSearchItem?.id ?? activeSearchId) === item.id} optionId={hasQuery ? searchOptionId(item.id) : undefined}
      onactivate={handleRowActivate} ondetails={handleRowDetails} onwarm={handleRowWarm} onprewarm={handleRowPrewarm} onmenu={itemMenu} ontest={test} />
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
{#if accessFor}
  <Modal title={`Access · ${accessFor.name}`} width={820} onclose={() => (accessFor = null)}>
    <LazyMount lazy={AccessLazy} what="access settings" variant="panel" props={{ kind: 'connection', resourceId: accessFor.id }} />
  </Modal>
{/if}

<style>
  .conn-root { height: 100%; display: flex; flex-direction: column; min-height: 0; min-width: 0; }
  .conn-root > :global(.page-body) { overflow-anchor: none; }
  .conn-page {
    container: directory / inline-size;
    min-inline-size: 0;
  }
  .conn-list { display: flex; flex-direction: column; padding-block-start: var(--sp-4); }
  @media (min-width: 1025px) and (min-height: 540px) {
    .directory-tools { position: sticky; inset-block-start: -18px; margin-block-start: -18px; padding-block: 18px var(--sp-4); background: var(--bg); z-index: 2; } /* Over the page's top padding, so no row shows above it. */
    .conn-list { padding-block-start: 0; }
    .conn-list :global(.conn-row) { scroll-margin-block-start: var(--toolbar-height); }
  }
  @media (max-width: 1024px), (pointer: coarse) {
    .conn-root :global(.phone-top .hc-btn) { min-inline-size: 44px; }
  }
  .conn-empty-sec { margin: 0; padding: var(--sp-1) 0 var(--sp-3); font-size: var(--fs-s); color: var(--text-dim); }
  .empty-alt { display: flex; flex-wrap: wrap; justify-content: center; gap: var(--sp-2); margin-block-start: var(--sp-3); }
  .empty-note { margin: var(--sp-3) 0 0; color: var(--text-dim); font-size: var(--fs-s); }
</style>
