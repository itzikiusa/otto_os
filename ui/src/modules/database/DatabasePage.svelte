<script lang="ts">
  import { rightPanel } from '../../lib/stores/rightPanel.svelte';
  import { announce } from '../../lib/announce.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { NO_WORKSPACE } from '../../lib/labels';
  import { toastError } from '../../lib/toastError';
  // DB workbench (`#/database/<connection>`): open connections as tabs over a
  // schema / saved / history sidebar and the active view (Query / Builder /
  // Structure / Diagram / Dashboards). The connection list itself is its own
  // page (modules/connections/ConnectionsPage.svelte, `#/connections`).
  import { tick, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ConnectionWorkspace from '../../lib/components/ConnectionWorkspace.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte'; import { usePageActive } from '../../lib/pageActive.svelte'; import { hydrateEditorHistory } from '../../lib/editor-history';
  import { loadFlag } from '../../lib/stores/dbPrefs.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import SchemaTree from './SchemaTree.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import type { ConnectionPrefill } from '../connections/ConnectionForm.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent, whenIdle } from '../../lib/lazy-component.svelte';
  import DbConnErrorBanner from './DbConnErrorBanner.svelte';
  import { connDiagnose } from './diagnose.svelte';
  import { sshTabs } from './ssh-tabs.svelte';
  import { editorBar } from './workbenchBar.svelte';
  import { comparePin, toggleCompare } from './comparePin.svelte';
  import { closeDbWithGuard } from '../../lib/database/conn-close';
  import { connectionState, followTabs, isProdConn, isGuardedConn, envBadge, type EnvGuarded } from './workbenchTargets';
  import { databaseName, hostOf } from '../../lib/database/connectionTarget';
  import { targetLabels } from './targetLabels';
  import ConnectionTabActions from './ConnectionTabActions.svelte';
  import CompactTargets from './CompactTargets.svelte';
  import { KIND_LABEL, type KindWithLabel } from '../../lib/database/kindLabel';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { buildDbCliSnippet, cliLabelForKind } from '../../lib/database/cliSnippet';
  import { copyWithToast } from '../../lib/clipboard';
  import { databaseAccessChild } from '../../lib/access-options';
  import { database, engineGlyph, type DbMainTab, type DbSideTab, type SshTab } from '../../lib/stores/database.svelte';
  import { orderedWorkbenchTabs, workbenchTabCloseMenuItems, type WorkbenchTabRef } from '../../lib/database/workbenchTabs';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { ws, DB_PANE_ID } from '../../lib/stores/workspace.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { api } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { onTabKey } from '../../lib/tabKeys';
  import { popoutItems } from '../../lib/popoutMenu';
  import { router } from '../../lib/router.svelte';
  import { registry } from '../../lib/commands.svelte';
  import type { BrokerCluster, Connection } from '../../lib/api/types';
  // Editors and results are only needed for an open database connection.
  import { workbenchOpenState } from '../../lib/stores/workbenchOpenState.svelte';
  const SessionsLazy = lazyComponent(() => import('../../lib/database/SessionSwitcher.svelte'));
  const QueryEditorLazy = lazyComponent(() => import('./QueryEditor.svelte'));
  const StructureLazy = lazyComponent(() => import('./StructureView.svelte'));
  const DiagramLazy = lazyComponent(() => import('./DiagramView.svelte'));
  const DashboardsLazy = lazyComponent(() => import('./Dashboards.svelte'));
  const ClusterViewerLazy = lazyComponent(() => import('../brokers/ClusterViewer.svelte'));
  const ClusterFormLazy = lazyComponent(() => import('../brokers/ClusterForm.svelte'));
  const ConnectionComparisonLazy = lazyComponent(() => import('./ConnectionComparison.svelte'));
  const DiagnoseAsideLazy = lazyComponent(() => import('./DiagnoseAside.svelte'));
  const SshPaneLazy = lazyComponent(() => import('./SshPane.svelte'));
  const SftpLazy = lazyComponent(() => import('../connections/SftpBrowser.svelte'));
  const SavedHistoryLazy = lazyComponent(() => import('./DbSavedHistorySidebar.svelte'));
  let sftpConn = $state.raw<Connection | null>(null);
  // The assistant embeds a Terminal (xterm) — only loaded when it's opened.
  const AssistantLazy = lazyComponent(() => import('./DbAssistantPanel.svelte'));
  // Dialogs only ever shown as modals: off the first paint.
  const ImportDialogLazy = lazyComponent(() => import('./ImportDialog.svelte'));
  const ExportDialogLazy = lazyComponent(() => import('./ExportDialog.svelte'));
  const ProcessListLazy = lazyComponent(() => import('./ProcessList.svelte'));
  const DatabaseChangesLazy = lazyComponent(() => import('./DatabaseChanges.svelte'));
  const ResourceAccessLazy = lazyComponent(() => import('../../lib/components/ResourceAccess.svelte'));
  $effect(() =>
    whenIdle(() => {
      StructureLazy.prefetch();
      DashboardsLazy.prefetch();
      DiagramLazy.prefetch();
      SavedHistoryLazy.prefetch();
    }, 4000),
  );
  // Edit form, opened from a tab's menu, the connection-error banner or the
  // SSH pane (lazy: creating connections lives on the Connections page).
  const ConnectionFormLazy = lazyComponent(() => import('../connections/ConnectionForm.svelte'));
  const ALL_KINDS: ConnectionPrefill['kind'][] = ['ssh', 'mysql', 'postgres', 'redis', 'mongodb', 'clickhouse', 'custom'];
  let connFormOpen = $state(false);
  let editingConn = $state.raw<Connection | null>(null);
  // Kafka cluster form (New Cluster / edit a cluster row).
  let clusterFormOpen = $state(false);
  let editingCluster = $state.raw<BrokerCluster | null>(null);
  // Spinner guard while a terminal session is being spawned for a row.
  let opening = $state<Record<string, boolean>>({});
  // Dock this connection as a pane in the Agents split (beside an agent), with
  // the full DB Explorer. Right-clicked from a connection tab or sidebar row.
  function openConnInAgents(c: Connection): void {
    void database.openConnection(c.id);
    ws.openInSplit(DB_PANE_ID);
    router.go('agents');
  }
  $effect(()=>resourceAccess.subscribe(change=>{
    if(change.type==='reset' && change.identity){connFormOpen=false;editingConn=null;accessFor=null;processesFor=null;changesOpen=false;}
  }));
  let changesOpen = $state(false);
  let accessFor = $state<Connection | null>(null); let processesFor = $state<Connection | null>(null);
  const connectionAccess = (c: Connection, operation: string, capability: 'view'|'edit'|'admin'='edit') => resourceAccess.can('connection',c.id,operation,'connections',capability);
  $effect(() => { for (const id of database.openConnIds) void resourceAccess.load('connection', id); });
  /** A database connection's actions live on its tab's ⋯ / right-click. */
  function connItems(c: Connection): MenuItem[] {
    const cliCmd = buildDbCliSnippet(c, { activeDb: database.selectedConnId === c.id ? database.activeDb : null });
    const cliName = cliLabelForKind(c.kind);
    return [
      { label: c.name, disabled: true, hint: KIND_LABEL[c.kind] },
      { label: database.testing ? 'Testing…' : 'Test', icon: 'plug', disabled: database.testing, action: () => void database.testConnection(c.id) },
      ...(connectionAccess(c,'configure','admin') ? [{ label: 'Edit…', icon: 'edit', action: () => editConnection(c) }] : []),
      ...tabCloseItems({ kind: 'db', id: c.id }),
      { separator: true },
      { label: 'Open beside agents (split)', icon: 'split', action: () => openConnInAgents(c) },
      ...(connectionAccess(c,'shell') ? [{ label: 'Open terminal client', icon: 'terminal', action: () => void openTerminal(c) }] : []),
      ...(cliCmd && cliName ? [{ label: `Copy as ${cliName}`, icon: 'copy', action: () => void copyWithToast(cliCmd, `${cliName} command`) }] : []),
      ...(database.isWarming(c.id) ? [{ label: 'Stop connecting', icon: 'stop', action: () => database.stopConnecting(c.id) }] : []),
      ...(database.connStatus.get(c.id)?.phase === 'idle' && database.selectedConnId !== c.id ? [{ label: 'Connect in background', icon: 'refresh', action: () => void database.warm(c.id) }] : []),
      ...popoutItems(`database/${c.id}`, c.name),
      ...(['mysql', 'clickhouse', 'postgres', 'mongodb'].includes(c.kind) ? [{ label: 'Processes…', icon: 'gauge', action: () => (processesFor = c) }] : []), // = processEngine (process-list stays out of this chunk)
      { separator: true },
      ...(auth.isRoot || connectionAccess(c,'manage_access','admin') ? [{ label: 'Access', icon: 'key', action: () => {accessFor=c;} }] : []),
    ];
  }
  const tabCloseItems = (target: WorkbenchTabRef): MenuItem[] => workbenchTabCloseMenuItems(allWorkbenchTabs, target, { selectedDbId: database.selectedConnId, closeDb: (id) => void closeDbWithGuard(id), closeKafka: closeKafkaTab, closeSsh: (id) => sshTabs.close(id) }, { includeRight: false })
    .filter(item => !item.disabled && item.label !== 'Close all');
  function connMenu(e: MouseEvent, c: Connection): void {
    ctxMenu.show(e, connItems(c), { wide: true });
  }
  // ── The header's one ⋯ (grouped): view, query, connection, sidebar ───────
  const VIEWS: { id: DbMainTab; label: string; show: () => boolean }[] = [
    { id: 'query', label: 'Query', show: () => true },
    { id: 'structure', label: 'Structure', show: () => true },
    { id: 'diagram', label: 'Diagram', show: () => database.capabilities?.engine !== 'redis' },
    { id: 'dashboards', label: 'Dashboards', show: () => true },
  ];
  const viewLabel = $derived(VIEWS.find((v) => v.id === database.mainTab)?.label ?? 'Query');
  function headerMenu(): MenuItem[] {
    const c = database.selectedConn;
    if (!c || database.activePane !== null) return [];
    const query = database.mainTab === 'query' ? (editorBar.cur?.menu(null) ?? []) : [];
    return [
      // The views are header tabs on a desktop (C-128); a narrower header has no room, so there they stay here.
      ...(viewport.isMobile ? [...VIEWS.filter((v) => v.show()).map((v) => ({ label: v.label, checked: database.mainTab === v.id, action: () => database.setMainTab(v.id) })), { separator: true }] : []),
      ...query,
      { label: comparePin.value ? 'Clear comparison' : 'Compare results', icon: 'columns', title: 'Keep loaded results beside the current query', action: toggleCompare },
      ...(['mysql', 'postgres'].includes(c.kind) ? [{ label: 'Database changes', icon: 'branch', title: 'Reviewed database changes for this connection', action: () => (changesOpen = true) }] : []),
    ];
  }
  const SIDE_TABS: TabItem<DbSideTab>[] = [
    { id: 'schema', label: 'Tables' },
    { id: 'saved', label: 'Saved' },
    { id: 'history', label: 'History' },
  ];
  // Phone: the Tables / Saved / History pane is the page; whatever it opens
  // (a table, a structure, a saved or past query, another view) is pushed over
  // it with "‹ Tables" in the header, and Back returns with the pane as it was.
  // Arriving on a connection (a row on the Connections page, a link) opens its
  // workbench; "‹ Tables" goes to the list.
  let phoneOpen = $state(true);
  let openKey = '';
  $effect(() => {
    const k = `${database.activeTab}:${database.tabs.length}:${database.mainTab}:${database.selectedConnId}:${database.selectedObjectPath}:${database.activePane?.id}`;
    untrack(() => {
      if (openKey && k !== openKey) phoneOpen = true;
      openKey = k;
    });
  });
  const sideName = $derived(SIDE_TABS.find((t) => t.id === database.sideTab)?.label ?? 'Tables');
  function sideMenu(): MenuItem[] {
    return database.sideTab === 'schema' ? [{ label: 'Refresh schema', icon: 'refresh', action: () => database.refreshSchema() }] : [];
  }
  // Showing the hidden pane again (⌘B, "Show Tables") puts focus back on the
  // selected object, so the keyboard picks up where it left.
  let paneWasHidden = false;
  $effect(() => {
    const hidden = !!pageNav.show;
    untrack(() => {
      if (paneWasHidden && !hidden) void tick().then(focusSelectedNode);
      paneWasHidden = hidden;
    });
  });
  const connState = $derived(connectionState());
  let retrying = $state(false);
  let errDetails = $state(false);
  async function retryConn(): Promise<void> {
    retrying = true;
    try {
      await database.retryConnection();
    } finally {
      retrying = false;
    }
  }
  const scopeName = $derived(database.schemaRoot.some(n => n.kind === 'schema') ? 'schema' : 'database');
  function dbMenu(e: MouseEvent): void {
    const items = database.isRedis
      ? database.keyspaces.map((k) => ({ label: k.label, checked: (database.activeDb ?? database.keyspaces[0]?.id) === k.id, action: () => database.setActiveDb(k.id) }))
      : [{ label: 'Default ' + scopeName, checked: !database.activeDb, action: () => database.setActiveDb(null) }, ...database.databaseNames.map((n) => ({ label: n, checked: database.activeDb === n, action: () => database.setActiveDb(n) }))];
    ctxMenu.show(e, items, { filter: items.length > 12, filterPlaceholder: 'Find a ' + scopeName });
  }
  const dbChoice = $derived(database.isRedis ? database.keyspaces.length > 0 : !!database.capabilities?.sql && database.databaseNames.length > 0);
  const activeDbLabel = $derived(database.isRedis ? (database.keyspaces.find((k) => k.id === database.activeDb)?.label ?? database.keyspaces[0]?.label ?? '') : scopeName === 'schema' ? database.activeDb || 'Default schema' : databaseName(database.selectedConn, database.activeDb));
  /** A Kafka cluster's menu — its sidebar row and its open tab (right-click or ⋯). */
  function clusterMenu(e: MouseEvent, cl: BrokerCluster): void {
    ctxMenu.show(e, [
      { label: cl.name, disabled: true, hint: 'Kafka' },
      { label: 'Open in Message Brokers page', icon: 'split', action: () => openClusterStandalone(cl) },
      { separator: true },
      { label: 'Edit', icon: 'edit', action: () => editCluster(cl) },
      { label: 'Remove…', icon: 'trash', danger: true, action: () => void deleteCluster(cl) },
      { separator: true },
      ...tabCloseItems({ kind: 'kafka', id: cl.id }),
    ]);
  }
  function sshMenu(e: MouseEvent, s: SshTab): void {
    const sc = sshConn(s.connId);
    ctxMenu.show(e, [
      { label: s.name, disabled: true, hint: KIND_LABEL[s.kind as KindWithLabel] ?? s.kind },
      ...(sc ? [{ label: 'Reconnect', icon: 'refresh' as const, action: () => void openTerminal(sc, true) }, ...(connectionAccess(sc, 'configure', 'admin') ? [{ label: 'Edit…', icon: 'edit' as const, action: () => editConnection(sc) }] : []), { separator: true as const }] : []),
      ...tabCloseItems({ kind: 'ssh', id: s.connId }),
    ]);
  }
  function focusSelectedNode(): void {
    const page = document.querySelector('.db-page');
    const selected = [...(page?.querySelectorAll<HTMLElement>('[data-node-id]') ?? [])]
      .find((node) => node.dataset.nodeId === database.selectedObjectPath);
    (selected?.querySelector<HTMLButtonElement>('.node-label') ?? selected
      ?? page?.querySelector<HTMLInputElement>('[aria-label="Find an object"]'))?.focus();
  }
  const showConnections = () => router.go('connections');
  function editConnection(c: Connection): void {
    editingConn = c; connFormOpen = true;
  }
  const isPageActive = usePageActive();
  $effect(() => !isPageActive() ? undefined : registry.register('connections', [
      { id: 'conn.list', title: 'Show the connection list', group: 'Connections', keywords: 'picker sidebar profiles', run: showConnections },
      { id: 'conn.sidebar', title: 'Hide or show the tables', group: 'Connections', shortcut: '⌘B', keywords: 'toggle collapse tree schema sidebar', run: () => pageNav.toggle?.() },
      ...(!comparePin.value ? [{ id: 'db.compare-results', title: 'Compare results', group: 'Database', keywords: 'compare connection query results side by side', run: toggleCompare }] : []),
    ]),
  );
  async function onConnSaved(c: Connection): Promise<void> {
    connFormOpen = false;
    connectionList.upsert(c, true);
    await database.loadConnections();
    // The edit may have fixed (or broken) the open tab's connection: connect again.
    if (database.selectedConnId === c.id) void database.retryConnection(c.id);
  }
  function editCluster(cl: BrokerCluster): void { editingCluster = cl; clusterFormOpen = true; }
  // Open a Kafka cluster as a workbench tab (in place, next to the DB tabs) —
  // the brokers store owns the tab list + selection; `focusKafka` points the main
  // area at it. No navigation: the viewer renders right here.
  function openCluster(cl: BrokerCluster): void {
    brokers.select(cl.id);
    database.focusKafka(cl.id);
  }
  // Escape hatch: open the cluster in the standalone Message Brokers page.
  function openClusterStandalone(cl: BrokerCluster): void {
    brokers.select(cl.id);
    router.go('brokers');
  }
  async function deleteCluster(cl: BrokerCluster): Promise<void> {
    if (
      // Same verb + consequence as the Message Brokers page and ClusterViewer's
      // "Remove" button, which lands here.
      !(await confirmer.ask(
        `Remove cluster “${cl.name}”? Its saved settings and Keychain secrets are removed from Otto; topics on the broker are not touched.`,
        { title: 'Remove cluster', confirmLabel: 'Remove', danger: true },
      ))
    )
      return;
    try {
      await brokers.remove(cl.id);
    } catch (e) {
      toastError('Couldn’t remove', e);
    }
  }
  /** Open an ssh/custom profile (or a DB kind's CLI client) as a live terminal
   *  tab in the workbench — the terminal renders in place, seamlessly, like the
   *  DB kinds. `reconnect` (the pane's Reconnect / Restart) always spawns a
   *  fresh session into the existing tab. */
  async function openTerminal(c: Connection, reconnect = false): Promise<void> {
    // Already open and still running → just focus it (don't spawn a 2nd
    // session). A tab whose session ENDED reconnects instead of focusing it.
    if (!reconnect && sshTabs.action(c.id) === 'focus') {
      database.focusSsh(c.id);
      return;
    }
    if (opening[c.id]) return; // a double-click on Reconnect must not spawn two
    const wsId = ws.currentId;
    if (!wsId) {
      toasts.error(NO_WORKSPACE, 'The database session is attached to a workspace — create or pick one.');
      return;
    }
    opening[c.id] = true;
    announce(`Opening ${c.name}…`);
    try {
      // In place as a workbench tab (like the DB kinds); ssh-tabs.svelte.ts.
      await sshTabs.open(c, wsId);
    } catch (e) {
      toastError('Couldn’t open', e);
    } finally {
      opening[c.id] = false;
    }
  }
  // A route can point at an already visible tab while the library refreshes.
  // Closing it invalidates both the pending restore and the subsequent deep
  // link. A later explicit visit to the same id gets a fresh generation.
  const deepId = $derived(router.module === 'database' ? (router.parts[1] ?? '').split('?')[0] : '');
  const deepLink = $derived(deepId ? { id: deepId, epoch: database.epochs.of(deepId) } : null);
  function linkInvalidated(): boolean {
    return !!deepLink && database.epochs.of(deepLink.id) !== deepLink.epoch;
  }
  // Restore a known target immediately, even while refreshing the list.
  // Only the workspace drives this effect. Reading the rows reactively
  // would replay a stale route whenever a profile was refreshed or closed.
  $effect(() => {
    const wid = ws.currentId;
    if (!wid) return;
    let current = true;
    const target = untrack(() => deepLink);
    void hydrateEditorHistory();
    void untrack(async () => {
      if (connectionList.loaded && connectionList.rows.length && !database.connections.length) database.conn.applyRows(connectionList.rows);
      const load = database.loadConnections();
      if (target && database.connections.some(c => c.id === target.id) && !linkInvalidated()) {
        await Promise.all([load, database.restoreWorkbench(target.id)]);
      } else {
        await load;
        if (!current || wid !== ws.currentId) return;
        if (target === deepLink && !linkInvalidated()) await database.restoreWorkbench(target?.id);
      }
      if (current && wid === ws.currentId) connsSettled = true;
    });
    void brokers.ensure(wid);
    return () => { current = false; };
  });
  let savedFor: string | null = null;
  $effect(() => {
    const wid = ws.currentId;
    if (!wid || savedFor === wid || (database.sideTab !== 'saved' && !database.tabs[database.activeTab]?.savedQueryId)) return;
    savedFor = wid;
    void database.loadSavedQueries();
  });
  let dashboardsFor: string | null = null;
  $effect(() => {
    const wid = ws.currentId;
    if (database.mainTab !== 'dashboards' || !wid || dashboardsFor === wid) return;
    dashboardsFor = wid;
    void database.loadDashboards();
  });
  $effect(() => { if (database.selectedConnId && database.sideTab === 'history') database.conn.ensureHistoryLoaded(database.selectedConnId); });
  /** The first connection load + workbench restore has finished, so "no tab
   *  open" is real, not "not restored yet". */
  let connsSettled = $state(false);
  // The deep id already opened (or found gone): once its tab closes, the
  // id left in the URL must not hold the page on "restoring" for good.
  let deepTried = $state('');
  let deepSeq = 0;
  let syncedId = '';
  $effect(() => {
    const id = deepId;
    if (!connsSettled || !id) return;
    untrack(() => {
      if (syncedId === id || linkInvalidated()) { syncedId = ''; deepTried = id; return; }
      startDeep(id);
    });
  });
  /** Only the latest open counts: an older, slower one (A → B → A) neither opens nor claims the link. */
  function startDeep(id: string): void {
    const seq = ++deepSeq;
    deepTried = '';
    void openDeep(id, () => seq === deepSeq).finally(() => { if (seq === deepSeq && id === deepId) deepTried = id; });
  }
  // …and the URL follows the open connection (DB, SSH or Kafka tab switch), so
  // a reload, module resume, or copied link comes back to the active pane.
  $effect(() => {
    const id = database.activePane !== null ? database.activePane.id : database.selectedConnId;
    if (!id || !isPage || !connsSettled || id === deepId || (deepId && deepTried !== deepId)) return;
    untrack(() => { syncedId = id; router.replace(`database/${id}`); });
  });
  async function openDeep(id: string, latest: () => boolean): Promise<void> {
    if (database.activePane?.kind === 'ssh' && database.activePane.id === id && sshTabs.action(id) === 'focus') return;
    if (database.activePane?.kind === 'kafka' && database.activePane.id === id && brokers.openClusters.some((c) => c.id === id)) return;
    if (database.connections.some((c) => c.id === id)) {
      connectionList.stampOpened(id);
      await database.openConnection(id);
      return;
    }
    const other = database.otherConnections.find((c) => c.id === id);
    if (other) return openTerminal(other);
    const cl = brokers.clusters.find((c) => c.id === id) ?? (ws.currentId ? (await brokers.load(ws.currentId, { withSections: false }), brokers.clusters.find((c) => c.id === id)) : undefined);
    if (cl && latest()) openCluster(cl);
  }
  // Open connections as top-level tabs (Workbench-style), resolved to their
  // Connection records for name + engine glyph.
  const openConns = $derived(
    database.openConnIds
      .map((id) => database.connections.find((c) => c.id === id))
      .filter((c): c is NonNullable<typeof c> => c != null),
  );
  const allWorkbenchTabs = $derived(orderedWorkbenchTabs(openConns.map((c) => c.id), brokers.openClusters.map((c) => c.id), database.sshTabs.map((s) => s.connId)));
  const hasAnyTab = $derived(
    openConns.length > 0 || brokers.openClusters.length > 0 || database.sshTabs.length > 0,
  );
  // Return an empty workbench to the library, except when docked beside
  // Agents or while another page (e.g. Open beside agents) is loading.
  const isPage = $derived(router.module === 'database' && (router.pendingTarget?.[0] ?? 'database') === 'database');
  $effect(() => {
    if (isPage && !hasAnyTab && (linkInvalidated() || (connsSettled && (!deepId || deepTried === deepId)))) {
      untrack(() => router.replace('connections'));
    }
  });
  // The cluster / ssh session backing the active non-DB pane (null when a DB tab
  // is focused, or when the backing tab was closed out from under the pane).
  const activeCluster = $derived(
    database.activePane?.kind === 'kafka'
      ? (brokers.openClusters.find((c) => c.id === database.activePane!.id) ?? null)
      : null,
  );
  const activeSsh = $derived(
    database.activePane?.kind === 'ssh'
      ? (database.sshTabs.find((t) => t.connId === database.activePane!.id) ?? null)
      : null,
  );
  /** The profile behind an SSH/custom tab (null once it was deleted). */
  const sshConn = (id: string): Connection | null => database.otherConnections.find((c) => c.id === id) ?? database.connections.find((c) => c.id === id) ?? null;
  rightPanel.inspect('database', () => ({ kind: 'table', db: database }));
  const labels = $derived(targetLabels(connectionList.rows, brokers.clusters, database.sshTabs, sshConn));
  const workbenchTitle = $derived(labels.get(database.activePane?.id ?? database.selectedConnId ?? '') ?? 'Connections');
  const editableConn = (c: Connection | null) => (c && connectionAccess(c, 'configure', 'admin') ? editConnection : undefined);
  // Roving tabindex over the connection strip: the selected tab is the one Tab
  // stop; with none selected, the first tab is, so the strip stays reachable.
  const connTabActive = $derived(
    activeCluster != null ||
      activeSsh != null ||
      (database.activePane === null && openConns.some((c) => c.id === database.selectedConnId)),
  );
  const firstConnTab = $derived(
    openConns[0] ? `db:${openConns[0].id}`
      : brokers.openClusters[0] ? `kafka:${brokers.openClusters[0].id}`
      : database.sshTabs[0] ? `ssh:${database.sshTabs[0].connId}`
      : '',
  );
  const connTabStop = (on: boolean, key: string): number => (on || (!connTabActive && firstConnTab === key) ? 0 : -1);
  let sessionsOpen = $state(false);
  const draftIds = $derived(workbenchOpenState.draftIds());
  $effect(() => { if (!isPageActive() || !hasAnyTab) sessionsOpen = false; });
  let connTabsEl = $state<HTMLElement | null>(null);
  $effect(() => {
    void database.selectedConnId;
    void database.activePane;
    void allWorkbenchTabs;
    if (connTabsEl) return followTabs(connTabsEl);
  });
  // Close a Kafka cluster tab; follow the brokers store's neighbour reselection
  // (or drop back to the DB workbench when no clusters remain open).
  function closeKafkaTab(id: string): void {
    const wasActive = database.activePane?.kind === 'kafka' && database.activePane.id === id;
    brokers.close(id);
    if (!wasActive) return;
    if (brokers.selectedId) database.focusKafka(brokers.selectedId);
    else { database.activePane = null; if (!database.selectedConnId && database.openConnIds.length > 0) void database.openConnection(database.openConnIds[0]); }
  }
  const activeGuarded = $derived<EnvGuarded | null>(
    activeCluster ?? (activeSsh ? sshConn(activeSsh.connId) : database.selectedConn),
  );
  const activeIsProd = $derived(activeGuarded ? isProdConn(activeGuarded) : false);
  const activeIsGuarded = $derived(activeGuarded ? isGuardedConn(activeGuarded) : false);
</script>
<div class="db-root">
<!-- Keep the active connection and its health beside Run. The tabs below
     always carry per-connection tools, even with a single connection. -->
{#snippet viewTabs()}<Tabs size="s" label="Workbench view" tabs={VIEWS.filter((v) => v.show())} value={database.mainTab} onchange={(id) => database.setMainTab(id)} />{/snippet}
{#snippet scopeTitle()}
  {#if dbChoice}
    <button class="compact-scope ellipsis" onclick={dbMenu} aria-haspopup="menu" title="Query {scopeName}: {activeDbLabel}">{activeDbLabel} ▾</button>
  {:else}
    {activeDbLabel}
  {/if}
{/snippet}
<PageHeader titleContent={viewport.isMobile && database.selectedConn && !database.activePane ? scopeTitle : undefined} title={workbenchTitle} more={headerMenu} tabs={viewport.isDesktop && database.selectedConn && database.activePane === null ? viewTabs : undefined}>
  {#snippet leading()}
    {#if viewport.isDesktop}
      <button class="icon-btn" onclick={showConnections} aria-label="All connections" title="All connections">
        <Icon name="chevronLeft" size={16} />
      </button>
    {/if}
  {/snippet}
  {#snippet badge()}
    {#if database.selectedConn && database.activePane === null}
      <span class="db-conn-state" data-testid="db-conn-state" title={connState.tip}>
        <span class="db-word {connState.tone}">
          {#if viewport.navDrawer && connState.tone === 'success'}<Icon name="check" size={14} /><span class="sr-only">{connState.word}</span>
          {:else}{connState.word}{/if}
        </span>
        {#if connState.detail}<span class="db-sub ellipsis">{connState.tone === 'danger' ? '—' : '·'} {connState.detail}</span>{/if}
        {#if connState.tone === 'danger' && !viewport.navDrawer}
          <!-- Can't connect: this one line says it; the raw error and the ways
               to fix it (Diagnose, Edit connection) are behind Details. (A
               phone's header has no room: the details card shows under it.) -->
          <button class="chip" disabled={retrying} onclick={() => void retryConn()}>{retrying ? 'Retrying…' : 'Retry'}</button><!-- ui-guards: allow — the header's one "Can't connect" line (no LoadState there) -->
          <button class="chip" aria-expanded={errDetails} onclick={() => (errDetails = !errDetails)}>Details</button>
        {/if}
        {#if database.isGuarded}
          <span class="db-sub" class:db-prod={database.isProd} data-testid="db-guard-chip">· {database.isProd ? 'Production' : 'Read-only'}</span>
        {/if}
        {#if dbChoice && viewport.isDesktop}
          <button class="db-link" onclick={dbMenu} aria-haspopup="menu" title="Active {scopeName} — queries run scoped to it">· {activeDbLabel}</button>
        {/if}
        {#if database.mainTab !== 'query'}
          <button class="chip" onclick={() => database.setMainTab('query')} aria-label="Back to the query editor (showing {viewLabel})">{viewLabel} <Icon name="x" size={12} /></button>
        {/if}
        {#if editorBar.cur?.masked}
          <button class="chip" onclick={() => editorBar.cur?.unmask()} aria-label="Masked results — turn masking off">Masked <Icon name="x" size={12} /></button>
        {/if}
      </span>
    {/if}
  {/snippet}
  {#snippet actions()}
    {#if database.selectedConn && database.activePane === null}
      {#if database.mainTab === 'query' && editorBar.cur}
        {#if database.supportsBuilder}<div class="segmented" role="group" aria-label="Edit the query as"><!-- one statement, two editors of it (visual-builder.md 2.1) -->
          <button class:active={database.tab.mode !== 'visual'} aria-pressed={database.tab.mode !== 'visual'} onclick={() => database.setTabMode('sql')}>SQL</button><button class:active={database.tab.mode === 'visual'} aria-pressed={database.tab.mode === 'visual'} onclick={() => database.setTabMode('visual')} title="Build the query on a canvas of tables and joins">Visual</button>
        </div>{/if}
        {#if editorBar.cur.running}
          <button class="btn small qe-stop" data-keep onclick={() => editorBar.cur?.stop()} title="Stop the running query (Esc)"><Icon name="stop" size={12} /> Stop</button>
        {:else}
          <button
            class="btn small primary"
            disabled={!editorBar.cur.canRun || database.activeConnStatus?.phase === 'error'}
            title={database.activeConnStatus?.phase === 'error' ? `Can’t connect — ${connState.detail || 'see the error below'}` : editorBar.cur.runTitle}
            onclick={() => editorBar.cur?.run()}
          ><Icon name="play" size={12} /> {editorBar.cur.runLabel} <span class="kbd">⌘↵</span></button>
        {/if}
      {/if}
    {/if}
  {/snippet}
</PageHeader>
<PageBody fill padded={false}>
<div class="db-page" class:terminal-active={database.activePane?.kind === 'ssh'}>
  <ListDetail
    module="database"
    name={sideName}
    open={phoneOpen}
    onback={() => (phoneOpen = false)}
    empty={!database.selectedConnId || database.activeConnStatus?.phase === 'error'}
    legacy={{ w: 'db.sideW', hidden: () => (loadFlag('db.sidebarCollapsed', false) ? true : null) }}
  >
    {#snippet list()}
      <!-- Tables · Saved · History are the pane's views (its header); ⋯ holds
           Hide Tables ⌘B and Refresh schema. -->
      <ListPane menu={sideMenu} testid="db-side"
        onrefresh={database.sideTab === 'schema' ? () => database.refreshSchema() : undefined}>
        {#snippet views()}
          <Tabs size="s" label="Sidebar view" tabs={SIDE_TABS} value={database.sideTab === 'connections' ? 'schema' : database.sideTab} onchange={(id) => database.setSideTab(id)} />
        {/snippet}
        {@render schemaSideBody()}
      </ListPane>
    {/snippet}
  <div class="db-main" class:danger-rail={activeIsProd} class:guard-rail={activeIsGuarded && !activeIsProd}>
    {#if !hasAnyTab && !ws.currentId && ws.listSettled}
      <ConnectionWorkspace />
    {:else if !hasAnyTab && connsSettled && !isPage}
      <EmptyState icon="db" title="No connection open" body="Open one from the connection list." actionLabel="Open connections" onaction={showConnections} />
    {:else if !hasAnyTab}
      <!-- Restoring the open tabs, or about to go to the connection list. -->
      <LoadState what="the workbench" loading empty variant="page" />
    {:else}
      {#if viewport.isMobile}
        <CompactTargets {labels} {openConns} {sshConn} {openCluster} {connMenu} {clusterMenu} {sshMenu} onlibrary={showConnections} />
      {:else}
      <!-- Each column holds a tab and separate actions. Only tabs belong to the tablist. -->
      <div class="tab-bar">
      <div class="conn-tabs" style:--columns={allWorkbenchTabs.length} bind:this={connTabsEl}>
        <div class="conn-tablist" role="tablist" aria-label="Open connections" tabindex="-1" onkeydown={onTabKey}><!-- ui-guards: allow — closable document tabs with status and per-tab controls -->
        {#each openConns as c (c.id)}
          {@const st = database.connStatus.get(c.id)}
          {@const label = labels.get(c.id) ?? c.name}
          {@const on = database.activePane === null && database.selectedConnId === c.id}
          {@const stText = st?.phase === 'connecting' ? 'Connecting…' : st?.phase === 'error' ? (st.error ? `Couldn’t connect: ${st.error}` : 'Couldn’t connect — the server gave no reason') : st?.phase === 'idle' ? 'Not connected yet' : ''}
          <div use:rowMenu class="conn-tab" class:active={on} class:prod={isProdConn(c)} class:guarded={isGuardedConn(c) && !isProdConn(c)} role="presentation" oncontextmenu={(e) => { e.preventDefault(); connMenu(e, c); }}>
            <!-- The status glyphs below are decorative; the tab carries their state as its description. -->
            <button class="conn-tab-main" role="tab" aria-selected={on} aria-describedby={stText ? `conn-st-${c.id}` : undefined} tabindex={connTabStop(on, `db:${c.id}`)} onclick={() => database.openConnection(c.id)} title={[c.name, KIND_LABEL[c.kind], hostOf(c)].filter(Boolean).join(' · ')}>
              <span class="conn-tab-glyph {c.kind}" class:draft={draftIds.has(c.id)}>
                {#if st?.phase === 'connecting'}
                  <span class="spinner" style="--spinner-size: 10px" aria-hidden="true" title="Connecting…" data-testid="conn-tab-connecting"></span>
                {:else if st?.phase === 'error'}<span class="failed" title={st.error} aria-hidden="true">!</span>
                {:else}<Icon name={engineGlyph(c.kind)} size={12} />{/if}
              </span>
              <span class="conn-tab-name ellipsis">{c.name}</span>{#if label !== c.name}<span class="tag">{label.slice(c.name.length)}</span>{/if}
              {#if draftIds.has(c.id)}<span class="sr-only">{' · '}Draft</span>{/if}
              {#if envBadge(c)}<EnvBadge env={c.environment} readOnly={c.read_only} />{/if}
            </button>
            {#if stText}<span id="conn-st-{c.id}" class="sr-only">{stText}</span>{/if}
          </div>
        {/each}
        {#each brokers.openClusters as cl (cl.id)}
          {@const on = database.activePane?.kind === 'kafka' && database.activePane.id === cl.id}
          <div use:rowMenu class="conn-tab" class:active={on} class:prod={isProdConn(cl)} class:guarded={isGuardedConn(cl) && !isProdConn(cl)} role="presentation" oncontextmenu={(e) => { e.preventDefault(); clusterMenu(e, cl); }}>
            <button class="conn-tab-main" role="tab" aria-selected={on} tabindex={connTabStop(on, `kafka:${cl.id}`)} onclick={() => openCluster(cl)} title={labels.get(cl.id)}>
              <span class="conn-tab-glyph kafka"><Icon name={engineGlyph('kafka')} size={12} /></span>
              <span class="conn-tab-name ellipsis">{labels.get(cl.id)}</span>
              {#if envBadge(cl)}<EnvBadge env={cl.environment} readOnly={cl.read_only} />{/if}
            </button>
          </div>
        {/each}
        {#each database.sshTabs as s (s.connId)}
          {@const on = database.activePane?.kind === 'ssh' && database.activePane.id === s.connId}
          {@const sc = sshConn(s.connId)}
          {@const ended = sshTabs.liveness(s.sessionId) === 'exited'}
          <div use:rowMenu class="conn-tab" class:active={on} class:prod={!!sc && isProdConn(sc)} class:guarded={!!sc && isGuardedConn(sc) && !isProdConn(sc)} role="presentation" data-testid="ssh-tab" oncontextmenu={(e) => { e.preventDefault(); sshMenu(e, s); }}>
            <button class="conn-tab-main" role="tab" aria-selected={on} aria-describedby={ended ? `ssh-st-${s.connId}` : undefined} tabindex={connTabStop(on, `ssh:${s.connId}`)} onclick={() => database.focusSsh(s.connId)} title={labels.get(s.connId)}>
              <span class="conn-tab-glyph {s.kind}"><Icon name={engineGlyph(s.kind)} size={12} /></span>
              <span class="conn-tab-name ellipsis">{labels.get(s.connId)}</span>
              {#if sc && envBadge(sc)}<EnvBadge env={sc.environment} readOnly={sc.read_only} />{/if}
            </button>
            {#if ended}<span id="ssh-st-{s.connId}" class="sr-only">Session ended</span><span class="conn-tab-word" aria-hidden="true" title="Session ended — click the connection or Reconnect to start a new one" data-testid="ssh-tab-ended">Ended</span>{/if}
          </div>
        {/each}
        </div>
        {#each openConns as c, i (c.id)}
          <ConnectionTabActions index={i} kind="connection" label={labels.get(c.id)} active={database.activePane === null && database.selectedConnId === c.id}
            onmenu={e => connMenu(e, c)} onclose={() => void closeDbWithGuard(c.id)} />
        {/each}
        {#each brokers.openClusters as cl, i (cl.id)}
          <ConnectionTabActions index={openConns.length + i} kind="cluster" label={labels.get(cl.id)} active={database.activePane?.kind === 'kafka' && database.activePane.id === cl.id}
            onmenu={e => clusterMenu(e, cl)} onclose={() => closeKafkaTab(cl.id)} />
        {/each}
        {#each database.sshTabs as s, i (s.connId)}
          <ConnectionTabActions index={openConns.length + brokers.openClusters.length + i} kind="terminal" label={labels.get(s.connId)} active={database.activePane?.kind === 'ssh' && database.activePane.id === s.connId}
            onmenu={e => sshMenu(e, s)} onclose={() => void sshTabs.close(s.connId)} />
        {/each}
      </div>
      <button class="btn ghost switcher" aria-label="Open {allWorkbenchTabs.length}, search open sessions" title="Search open sessions" aria-haspopup="dialog" onclick={() => sessionsOpen = true}>
        <Icon name="search" size={14} /> Open {allWorkbenchTabs.length}
      </button>
      </div>
      {/if}
      {#if database.activePane?.kind === 'kafka'}
        {#if activeCluster}
          <LazyMount lazy={ClusterViewerLazy} what="the Kafka cluster viewer" props={{ cluster: activeCluster, embedded: true, onEdit: editCluster, onRemove: (c: BrokerCluster) => void deleteCluster(c) }} />
        {:else}
          <EmptyState icon="box" title="Cluster closed" body="This Kafka cluster tab is no longer open." />
        {/if}
      {:else if database.activePane?.kind === 'ssh'}
        {#if activeSsh}
          {@const sc = sshConn(activeSsh.connId)}
          <LazyMount lazy={SshPaneLazy} what="the terminal" variant="panel" props={{ tab: activeSsh, conn: sc, onreconnect: () => sc && void openTerminal(sc, true), onedit: editableConn(sc), onsftp: () => sc && (sftpConn = sc) }} />
        {:else}
          <EmptyState icon="terminal" title="Session closed" body="This terminal tab is no longer open." />
        {/if}
      {:else if database.selectedConnId}
      <!-- The active view (editor/results/…) and, when open, the DB Assistant
           agent panel side-by-side, separated by a draggable, persisted divider. -->
      <div class="main-split" class:assist-open={database.assistOpen}>
        <div class="main-body">
          {#if errDetails || viewport.navDrawer}<DbConnErrorBanner onedit={editableConn(database.selectedConn)} onretry={viewport.navDrawer ? retryConn : undefined} {retrying} />{/if}
          {#key database.accessRevision}
          {#if comparePin.value !== null}
            <LazyMount lazy={ConnectionComparisonLazy} what="the comparison view" variant="panel">
              {#snippet children(CC)}
                <CC enabled={database.mainTab === 'query'}>
                  {@render activeMainView()}
                </CC>
              {/snippet}
            </LazyMount>
          {:else}
            {@render activeMainView()}
          {/if}
          {/key}
        </div>
        <!-- The DB assistant is this row's Detail pane (DbAssistantPanel). -->
        {#if database.assistOpen}<LazyMount lazy={AssistantLazy} what="the assistant" quiet />{/if}
      </div>
      {:else}
        <EmptyState icon="db" title="Pick a tab" body="Choose an open connection above." />
      {/if}
    {/if}
  </div>
    {#snippet detail()}
      {#if connDiagnose.active || connDiagnose.consent}
        <LazyMount lazy={DiagnoseAsideLazy} what="the diagnosis panel" quiet props={{ editFor: editableConn }} />
      {/if}
    {/snippet}
  </ListDetail>
</div>
</PageBody>
</div>
{#snippet activeMainView()}
  {#if database.mainTab === 'query'}
    <LazyMount lazy={QueryEditorLazy} what="the query editor" variant="panel" />
  {:else if database.mainTab === 'structure'}
    <LazyMount lazy={StructureLazy} what="the structure view" />
  {:else if database.mainTab === 'diagram'}
    <LazyMount lazy={DiagramLazy} what="the diagram" />
  {:else}
    <LazyMount lazy={DashboardsLazy} what="dashboards" />
  {/if}
{/snippet}
{#snippet schemaSideBody()}
  {#if database.sideTab === 'saved' || database.sideTab === 'history'}
    <LazyMount lazy={SavedHistoryLazy} what="the saved queries" variant="panel" props={{ mode: database.sideTab }} />
  {:else}
    <!-- The header names the server; the tree starts right away. -->
    <SchemaTree />
  {/if}
{/snippet}
{#if sessionsOpen}
  <Modal title="Open sessions" width={620} onclose={() => sessionsOpen = false}>
    <LazyMount lazy={SessionsLazy} what="open sessions" quiet props={{ labels, selectRow: () => sessionsOpen = false, activate: startDeep }} />
  </Modal>
{/if}
{#if changesOpen && database.selectedConnId}<Modal title="Database changes" width={1040} onclose={() => changesOpen=false}><LazyMount lazy={DatabaseChangesLazy} what="database changes" variant="panel" props={{ connectionId: database.selectedConnId, node: database.activeDb }} /></Modal>{/if}
{#if accessFor}<Modal title={`Access · ${accessFor.name}`} width={820} onclose={() => accessFor=null}><LazyMount lazy={ResourceAccessLazy} what="access settings" variant="panel" props={{ kind: 'connection', resourceId: accessFor.id }} /></Modal>{/if}
{#if processesFor}<LazyMount lazy={ProcessListLazy} what="the process list" quiet onerror={() => (processesFor = null)} props={{ conn: processesFor, onclose: () => (processesFor = null) }} />{/if}
{#if connFormOpen && editingConn}
  {#key editingConn.id}
    <LazyMount lazy={ConnectionFormLazy} what="the connection form" quiet onerror={() => (connFormOpen = false)} props={{
      existing: editingConn, kinds: ALL_KINDS, onclose: () => { connFormOpen = false; }, onsaved: onConnSaved,
      ondiagnose: (p: { message: string; hint?: string | null; detail?: string | null }) => { const c = editingConn; connFormOpen = false; if (c) connDiagnose.request(c, p); },
    }} />
  {/key}
{/if}
{#if clusterFormOpen}
  <LazyMount lazy={ClusterFormLazy} what="the cluster form" quiet props={{ cluster: editingCluster, onclose: () => (clusterFormOpen = false) }} />
{/if}
<!-- File → table import dialog (launched from the schema-tree "Import into…"
     action or the results-grid toolbar). Keyed so it remounts fresh each open. -->
{#if database.importDialogOpen && database.selectedConnId}
  {#key database.importTable}
    <LazyMount lazy={ImportDialogLazy} what="the import dialog" quiet onerror={() => (database.importDialogOpen = false)} />
  {/key}
{/if}
<!-- "Export all rows…" an agent asked for (otto.ui_db_export): prefilled, but
     the person picks the folder + file and confirms. Closing without exporting
     reports `exported:false` back to the agent. -->
{#if database.exportRequest}
  {@const req = database.exportRequest}
  <LazyMount lazy={ExportDialogLazy} what="the export dialog" quiet props={{
    statement: req.statement,
    connectionId: req.connId,
    node: req.node,
    canExport: resourceAccess.can('connection', req.connId, 'db_export', 'database', 'view', databaseAccessChild(req.node ?? undefined)),
    mask: !!database.tab?.mask,
    initialFormat: req.format,
    initialMaxRows: req.maxRows,
    requestedBy: req.agentLabel,
    ondone: (r: { local_path: string; rows: number; bytes: number }) => {
      req.done({ exported: true, path: r.local_path, rows: r.rows, bytes: r.bytes });
    },
    onclose: () => {
      if (database.exportRequest === req) database.exportRequest = null;
      req.done({ exported: false });
    },
  }} />
{/if}
{#if sftpConn}
  <LazyMount lazy={SftpLazy} what="the SFTP browser" quiet onerror={() => (sftpConn = null)} props={{ conn: sftpConn, onclose: () => (sftpConn = null) }} />
{/if}
<style>
  .db-conn-state {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    min-width: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .db-word {
    font-weight: 600;
  }
  .db-word.success {
    color: var(--success);
  }
  .db-word.danger {
    color: var(--danger);
  }
  /* A long error yields to the title and tabs, keeping Retry and Details clickable. */
  .db-root :global(.ph-badge) { min-inline-size: 0; flex-shrink: 1; }
  .db-sub.ellipsis { min-inline-size: 0; }
  .db-prod {
    color: var(--danger);
    font-weight: 600;
  }
  .kbd {
    font-size: var(--fs-xs);
    opacity: 0.7;
    font-variant-numeric: tabular-nums;
  }
  .qe-stop {
    font-weight: 600;
  }
  .compact-scope {
    border: 0;
    padding: 0;
    max-width: 100%;
    min-height: 44px;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .db-link {
    border: 0;
    padding: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  .db-root {
    height: 100%;
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
  }
  .db-page {
    flex: 1;
    display: flex;
    min-height: 0;
    /* Let the page shrink inside its (flex) content pane instead of forcing its
       intrinsic width — belt-and-suspenders with .db-main's min-width:0 below. */
    min-width: 0;
  }
  .db-main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    min-height: 0;
    container: dbmain / inline-size;
  }
  /* Production connection → a persistent red rail down the main area. */
  .db-main.danger-rail {
    border-inline-start: 3px solid var(--status-exited);
  }
  /* Read-only (non-prod) connection → a softer amber rail. */
  .db-main.guard-rail {
    border-inline-start: 3px solid var(--status-warn);
  }
  /* Prod / guarded connection tabs get a tinted edge. */
  .conn-tab.prod {
    border-color: color-mix(in srgb, var(--status-exited) 45%, transparent);
  }
  .conn-tab.prod.active {
    border-color: color-mix(in srgb, var(--status-exited) 65%, transparent);
  }
  .conn-tab.guarded {
    border-color: color-mix(in srgb, var(--status-warn) 45%, transparent);
  }
  /* Top-level connection tabs (Workbench-style), above the main tab row. */
  .conn-tablist {
    display: grid;
    grid-column: 1 / -1;
    grid-row: 1;
    grid-template-columns: subgrid;
    align-items: center;
  }
  .tab-bar { display: flex; align-items: center; border-block-end: 1px solid var(--border); }
  .switcher { flex: none; margin-inline: var(--sp-3); font-size: var(--fs-s); }
  .conn-tabs {
    flex: 1;
    min-width: 0;
    --control: 24px;
    display: grid;
    grid-template-columns: repeat(var(--columns), max-content);
    align-items: center;
    gap: 2px;
    height: 36px;
    padding: 0 10px;
    background: var(--bg);
    overflow-x: auto;
    scrollbar-width: none;
    flex-shrink: 0;
  }
  .conn-tabs::-webkit-scrollbar {
    display: none;
  }
  .conn-tab {
    display: flex;
    align-items: center;
    height: 26px;
    padding-block: 0; padding-inline: 8px calc(8px + 2 * var(--control));
    border-radius: var(--radius-s);
    border: 1px solid transparent;
    color: var(--text-dim);
    cursor: pointer;
    white-space: nowrap;
    max-width: 320px;
    flex-shrink: 0;
    transition: background var(--dur-fast) ease-out, color var(--dur-fast) ease-out;
  }
  .conn-tab:hover {
    background: var(--hover);
  }
  .conn-tab.active {
    background: var(--surface);
    border-color: var(--border);
    color: var(--text);
  }
  .conn-tab-main {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    border: none;
    background: transparent;
    color: inherit;
    cursor: pointer;
    font-size: var(--fs-m);
    font-weight: 500;
    padding: 0;
    height: 100%;
  }
  .conn-tab-glyph.draft::after { content: ''; position: absolute; inset-block-start: -3px; inset-inline-end: -3px; width: 6px; height: 6px; background: var(--accent-solid); border-radius: 50%; }
  .conn-tab-glyph {
    width: 12px;
    position: relative;
    display: grid;
    place-items: center;
    flex-shrink: 0;
    color: var(--text-dim);
  }
  /* Engine glyphs stay neutral (no per-source hues); the kind tag names it. */
  .conn-tab.active .conn-tab-glyph {
    color: var(--accent-text);
  }
  .conn-tab-name {
    min-width: 0;
    max-width: 220px;
  }
  @media (hover: none), (pointer: coarse), (max-width: 1024px) {
    .conn-tabs { height: 48px; --control: 44px; }
    .conn-tab { height: 46px; max-width: min(320px, 100%); }
    .conn-tab-main { min-width: 44px; }
  }
  .failed { font-weight: 600; color: var(--danger); }
  .tag { font-size: var(--fs-xs); flex: none; }
  .conn-tab-word {
    color: var(--danger);
    font-size: var(--fs-xs);
    margin-inline-start: 4px;
    white-space: nowrap;
    flex-shrink: 0;
  }
  /* Horizontal split holding the active view + (optionally) the DB Assistant. */
  .main-split {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    flex-direction: row;
  }
  .main-body {
    flex: 1;
    min-height: 0;
    min-width: 0;
    padding: 12px 16px 16px;
    display: flex;
    flex-direction: column;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* ───────────────── Phone (≤640px) ─────────────────
     The results are the screen: the view fills the height under the header
     (the query tabs, the editor folded to one line after a run, then the rows
     down to the bottom bar); a view taller than that (Structure, Builder)
     scrolls inside it. Tables / Saved / History are the list page before it. */
  @media (max-width: 640px) {
    .db-page {
      flex-direction: column;
      overflow: hidden;
    }
    .db-main {
      flex: 1;
      min-height: 0;
    }
    .main-body {
      padding: 0;
      overflow-x: hidden;
      overflow-y: auto;
      -webkit-overflow-scrolling: touch;
    }
  }
  /* Finger-sized header controls on touch. */
  @media (hover: none), (pointer: coarse) {
    .db-link,
    .db-conn-state :global(.chip),
    .db-root :global(.page-header-bar .btn),
    .db-root :global(.page-header-bar .icon-btn) {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }
  /* No keyboard hints on touch. */
  @media (hover: none), (pointer: coarse) {
    .kbd {
      display: none;
    }
  }
  /* Phone: the title keeps its room; the state is its word (the details are
     in the error banner / the ⋯). */
  @media (max-width: 640px) {
    .db-conn-state .db-sub,
    .db-conn-state .db-link {
      display: none;
    }
  }
  @media (min-width: 641px) and (max-width: 1024px) {
    .main-tabs { height: auto; min-height: 44px; padding: 6px 12px; flex-wrap: wrap; row-gap: 4px; }
    .main-tabs .grow { flex-basis: 100%; height: 0; }
    .conn-status { flex-wrap: wrap; }
  }
  @media (max-height: 500px) and (pointer: coarse) {
    .main-tabs { min-height: 36px; padding: 4px 10px; }
  }
</style>
