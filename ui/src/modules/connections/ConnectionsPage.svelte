<script module lang="ts">
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  // Remount the loaded strip synchronously so its height counts when restoring scroll on Back.
  const SessionsLazy = lazyComponent(() => import('./OpenSessionsStrip.svelte'));
  // Preserve search query and section filter across module switches.
  let savedQuery = '';
  let savedSection: string | null = null;
  let libraryPosition: { user?: string; workspace: string | null; workbench: string | null; scrollTop: number; id: string | null; keyboard: boolean } | null = null;
</script>

<script lang="ts">
  import { connectionLabels } from '../../lib/connectionLabels';
  import { untrack } from 'svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import CustomizeViewButton from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { connectionView, filterLabel } from './connectionView';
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
  import { loadErrorText } from '../../lib/loadError';
  import { copyWithToast } from '../../lib/clipboard';
  import { connectionUriWithoutPassword } from './connectionUriFormat';
  import { popoutItems } from '../../lib/popoutMenu';
  import { lsGet, lsSet } from '../../lib/storage';
  import { plural } from '../../lib/plural';
  import { buildDbCliSnippet, cliLabelForKind } from '../../lib/database/cliSnippet';
  import { nowMinute, rel } from '../../lib/stores/now.svelte';
  import type { ConnectionPrefill } from './ConnectionForm.svelte';
  import type { BrokerCluster, Connection, ConnectionKind, ConnectionSection, DbTestResult, TestConnectionResp } from '../../lib/api/types';
  import {
    DATABASE_KINDS as DB_KINDS, KIND_LABEL, KIND_ORDER, buildSectionIndex, fromCluster, fromConnection, groupItems, quickGroups, liveRowWord, rankItems,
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
  const density = createListDensity('connections');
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
  function moreItems(): MenuItem[] {
    return [
      { label: 'Compact view', checked: density.compact, action: density.toggle },
      ...tools.filter(({ id }) => !pinned.includes(id)),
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
  const previousKind = lsGet(FILTER_KEY);
  let kind = $state(pagePrefs.defaultView(connectionView.pageId, previousKind === 'kafka' ? 'broker' : previousKind || connectionView.fallbackView, connectionView.views));
  let section = $state<string | null>(savedSection);
  let searchInput = $state<HTMLInputElement>();
  let filterButton = $state<HTMLButtonElement>();
  function setKind(k: string): void { kind = k; lsSet(FILTER_KEY, k); }
  $effect(() => { savedQuery = q; });
  $effect(() => { savedSection = section; });
  $effect(() => {
    if (section && connectionList.loaded && !connectionList.sections.some((s) => s.id === section)) {
      section = null;
    }
  });

  let testing = $state<Record<string, true>>({});
  // Minute-grain: a check's freshness and "opened 4m ago" change per minute.
  const now = $derived(nowMinute());

  const openDbSet = $derived(new Set(workbenchOpenState.openConnIds));
  const openKafkaSet = $derived(new Set(brokers.openIds));
  const liveSshSet = $derived(new Set(workbenchOpenState.sshTabs.filter((t) => workbenchOpenState.sshLiveness.get(t.sessionId) !== 'exited').map((t) => t.connId)));
  function liveStateOf(item: ListItem): { live: 'connected' | 'connecting' | null; latencyMs?: number | null } {
    if (item.kind === 'kafka') {
      if (!openKafkaSet.has(item.id)) return { live: null };
      const chk = connectionList.checks[item.id];
      return chk?.ok ? { live: 'connected', latencyMs: chk.latencyMs } : { live: null };
    }
    if (liveSshSet.has(item.id)) return { live: 'connected' };
    if (openDbSet.has(item.id)) {
      const st = workbenchOpenState.connStatus.get(item.id);
      if (st?.phase === 'ready') return { live: 'connected', latencyMs: st.latencyMs };
      if (st?.phase === 'connecting') return { live: 'connecting' };
    }
    return { live: null };
  }

  function isConnectedItem(item: ListItem): boolean {
    return openKafkaSet.has(item.id) || liveSshSet.has(item.id)
      || (openDbSet.has(item.id) && workbenchOpenState.connStatus.get(item.id)?.phase !== 'error');
  }

  const allItems = $derived([
    ...connectionList.rows.map(fromConnection),
    ...brokers.clusters.map(fromCluster),
  ]);
  const labels = $derived(connectionLabels(allItems, row => row.kind === 'kafka' ? row.environment : row.host || row.environment));
  const presentKinds = $derived(KIND_ORDER.filter((k) => allItems.some((i) => i.kind === k)));
  const hasQuery = $derived(q.trim().length > 0);
  const narrowed = $derived(hasQuery || kind !== 'all' || section !== null);
  const shown = $derived(rankItems(allItems, { q, kind, section }, connectionList.sections, isConnectedItem));
  let byName = $state(lsGet('otto_connections_by_name') === '1');
  const groups = $derived(
    hasQuery
      ? [{ key: 'search', label: null, items: shown, section: null }]
      : narrowed || byName
        ? groupItems(shown, connectionList.sections, narrowed, undefined, pins.isPinned)
        : quickGroups(shown, connectionList.sections, pins.isPinned, isConnectedItem),
  );
  let listEl = $state<HTMLDivElement | null>(null);
  // Previewing a profile does not open it. Keep that selection on Back unless
  // the user moved to a different workbench tab while the list was away.
  const savedPosition = () => libraryPosition?.workspace === ws.currentId && libraryPosition.user === auth.me?.id ? libraryPosition : null;
  const prior = untrack(savedPosition);
  const workbench = untrack(() => workbenchOpenState.focusedId());
  let activeSearchId = $state<string | null>(prior?.workbench === workbench ? prior.id : workbench ?? prior?.id ?? null);
  let detailsId = $state<string | null>(null);
  const details = $derived(allItems.find(item => item.id === detailsId));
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
  const activeSearchItem = $derived(hasQuery ? resolveActiveSearchItem(shown, activeSearchId) : null);
  let wasPageActive = untrack(() => isPageActive());
  $effect(() => {
    const active = isPageActive(), returning = active && !wasPageActive;
    wasPageActive = active;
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
  const prewarmed = new Set<string>();
  function handleRowActivate(e: MouseEvent, item: ListItem): void { if (e.detail < 2) open(item); }
  function handleRowDetails(item: ListItem): void { selectRow(item.id); detailsId = item.id; }
  function handleRowWarm(item: ListItem): void { warmRowAccess(item.conn); }
  function handleRowPrewarm(item: ListItem): void {
    if (!item.conn || item.kind === 'ssh' || item.kind === 'custom') return;
    if (openDbSet.has(item.id) || prewarmed.has(item.id)) return;
    prewarmed.add(item.id);
    setTimeout(() => prewarmed.delete(item.id), 10_000);
    const id = item.conn.id;
    void import('../../shell/pages.svelte').then((m) => m.loadPage('database')).catch(() => {});
    void import('../../lib/stores/database.svelte').then(({ database }) => database.warm(id)).catch(() => {});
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
  function previewAction(id: string): MenuItem {
    return { label: 'Show details', icon: 'eye', action: () => {
      selectRow(id);
      detailsId = id;
    } };
  }
  function onSearchKeydown(e: KeyboardEvent): void {
    // Never confirm a match while an IME composition is active.
    if (e.isComposing || e.keyCode === 229) return;
    if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && hasQuery && shown.length > 0) {
      e.preventDefault();
      const nextId = stepSearchSelection(shown, activeSearchId, e.key === 'ArrowDown' ? 1 : -1);
      if (nextId) {
        selectRow(nextId, true);
        void scrollSearchRowIntoView(listEl, nextId, shown.findIndex((i) => i.id === nextId), density.compact ? 40 : 54);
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
    const { live, latencyMs } = liveStateOf(item);
    return testing[item.id] ? null : liveRowWord(live, latencyMs, connectionList.checks[item.id], now, rel);
  }
  let form = $state<{ existing: Connection | null; prefill: ConnectionPrefill | null; kinds: ConnectionKind[] } | null>(null);
  let importOpen = $state(false);
  let clusterForm = $state<{ cluster: BrokerCluster | null } | null>(null);
  let sftpFor = $state<Connection | null>(null);
  let accessFor = $state<Connection | null>(null);
  function closeSftp(): void {
    sftpFor = null; // SftpBrowser releases its state and in-flight operations on destroy.
  }
  $effect(() =>
    resourceAccess.subscribe((change) => {
      if (change.type !== 'reset' || !change.identity) return;
      form = clusterForm = null;
      sftpFor = accessFor = null;
      importOpen = false;
      q = '';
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
    try {
      const p = JSON.parse(raw) as ConnectionPrefill;
      if (p && typeof p === 'object' && typeof p.host === 'string' && p.host.trim()) untrack(() => newConnection(ALL_KINDS, p));
    } catch {
      /* ignore a malformed prefill */
    }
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

  async function test(c: Connection): Promise<void> {
    if (testing[c.id]) return;
    const current = connectionList.captureRevision(c);
    testing = { ...testing, [c.id]: true };
    try {
      if (isDb(c)) {
        const r = await api.post<DbTestResult>(`/connections/${c.id}/db/test`, {});
        if (current()) connectionList.recordCheck(c.id, { ok: r.ok, message: r.message, latencyMs: r.latency_ms ?? null, serverVersion: r.server_version ?? null });
      } else {
        const r = await api.post<TestConnectionResp>(`/connections/${c.id}/test`, {});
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
      const saved = await api.patch<Connection>(`/connections/${c.id}`, {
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

  function clusterMenu(e: MouseEvent, cl: BrokerCluster): void {
    ctxMenu.show(e, [
      { label: 'Open', icon: 'split', action: () => open(fromCluster(cl)) },
      previewAction(cl.id),
      pins.action(fromCluster(cl)),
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
      const updated = await api.post<ConnectionSection>(`/connection-sections/${sec.id}/move`, { parent_id: parentId });
      connectionList.sections = connectionList.sections.map(s => s.id === sec.id ? updated : s);
    } catch (e) {
      toastError('Couldn’t move', e);
    }
  }

  function envWord(i: ListItem): string {
    const env = i.environment === 'prod' ? 'Production' : i.environment === 'staging' ? 'Staging' : '';
    return [env, i.readOnly ? 'read-only' : ''].filter(Boolean).join(' · ');
  }
  const subtitle = $derived(ws.currentId && connectionList.loaded && allItems.length > 0 ? `${allItems.length} saved` : undefined);
</script>
<svelte:window onkeydown={focusSearch} />
<div class="conn-root">
<PageHeader title="Connections" {subtitle} more={moreItems}>
  {#snippet actions()}
    {#each tools.filter(({ id }) => pinned.includes(id)) as tool (tool.id)}
      <button class="icon-btn" data-icon={tool.icon} disabled={tool.disabled} onclick={tool.action} aria-label={tool.label} title={tool.label}><Icon name={tool.icon} size={14} /></button>
    {/each}
    <CustomizeViewButton {...connectionView} />
    {#if ws.currentId && !isEmpty}
      <button class="btn small primary" disabled={!auth.isRoot} aria-label="New connection" title={auth.isRoot ? 'New connection — database, SSH host, custom CLI or Kafka cluster' : ownerOnly} aria-haspopup="menu" onclick={newMenu}>
        <Icon name="plus" size={12} /><span class="ph-action-label">New connection <Icon name="chevronDown" size={12} /></span>
      </button>
    {/if}
  {/snippet}
</PageHeader>
<PageBody onrefresh={refreshConnections}>
  <div class="list-col conn-page" tabindex="-1" bind:this={library}>
    {#if !ws.currentId && ws.listSettled}
      <LazyMount lazy={WorkspaceLazy} what="workspace options" />
    {:else}
      {#if !isEmpty}
        <div class="quick-title">
          <h2>Open a connection</h2>
          {#if !narrowed}
            <button class="btn small ghost" onclick={() => { byName = !byName; lsSet('otto_connections_by_name', byName ? '1' : '0'); }}>
              {byName ? 'Show recent first' : 'Sort by name'}
            </button>
          {/if}
        </div>
        <div class="conn-find" role="search">
          <div class="input-group conn-search-field">
            <Icon name="search" size={14} />
            <input
              type="search"
              role="combobox"
              aria-autocomplete="list"
              aria-expanded={hasQuery && shown.length > 0}
              aria-controls={hasQuery && shown.length > 0 ? 'conn-search-listbox' : undefined}
              aria-activedescendant={activeSearchItem ? searchOptionId(activeSearchItem.id) : undefined}
              bind:this={searchInput}
              bind:value={q}
              oninput={(e) => selectRow(null, e.currentTarget.value.trim().length > 0)}
              onkeydown={onSearchKeydown}
              placeholder={viewport.isPhone ? 'Name or host' : 'Name, host, engine or environment'}
              enterkeyhint="go"
              aria-label="Search connections"
              spellcheck="false"
              dir="auto"
            />
            {#if viewport.isDesktop && !q}<kbd>/</kbd>{/if}
          </div>
          {#if activeSearchItem}
            {@const item = activeSearchItem}
            <!-- Skip intervening rows. Return focus to Search before Modal captures its return target. -->
            <button type="button" class="btn small ghost conn-filter" aria-label="Details for {labels.get(item.id) ?? item.name}"
              aria-haspopup="dialog" onclick={() => { searchInput?.focus(); detailsId = item.id; }}>Details</button>
          {/if}
          <button class="btn small ghost conn-filter" bind:this={filterButton} aria-haspopup="menu" onclick={filterMenu} data-testid="conn-filter">
            <Icon name="filter" size={12} /> Filter
          </button>
        </div>
        <span role="status" class="sr-only">{hasQuery ? `${shown.length} matching connections` : ''}</span>
        {#if activeSearchItem}
          {@const activeEnv = envWord(activeSearchItem)}
          <div class="conn-search-hint">
            <span class="matches">{shown.length} {shown.length === 1 ? 'match' : 'matches'}</span>
            {#if viewport.isDesktop}<kbd>↑↓ ↵</kbd>{/if}
            <button type="button" class="btn ghost small ellipsis" onclick={() => activeSearchItem && open(activeSearchItem)}>
              Open <strong>{activeSearchItem.name}</strong>{#if activeEnv}{' · '}<span class:prod={activeSearchItem.environment === 'prod'}>{activeEnv}</span>{/if}{#if activeSearchItem.host}{' · '}<span class="mono">{activeSearchItem.host}</span>{/if}{#if activeSearchItem.database}{' · '}{activeSearchItem.database}{/if}
            </button>
          </div>
        {/if}
        {#if kind !== 'all' || section !== null}
          <div class="conn-chips">
            {#if kind !== 'all'}
              {@const label = filterLabel(kind)}
              <button class="chip conn-filter-chip" onclick={() => { setKind('all'); filterButton?.focus(); }} aria-label="Clear the {label} filter"><span class="ellipsis">{label}</span> <Icon name="x" size={12} /></button>
            {/if}
            {#if section !== null}
              {@const label = section === '' ? 'Ungrouped' : pathOfSection(section)}
              <button class="chip conn-filter-chip" onclick={() => { section = null; filterButton?.focus(); }} aria-label="Clear the section filter" title={label}><span class="ellipsis">{label}</span> <Icon name="x" size={12} /></button>
            {/if}
          </div>
        {/if}
      {/if}

      {#if openDbSet.size || openKafkaSet.size || workbenchOpenState.sshTabs.length}
        <LazyMount lazy={SessionsLazy} what="open sessions" quiet props={{ selectRow: opening, labels }} />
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
        {#if shown.length === 0 && narrowed}
          <EmptyState icon="search" title="No matches" body="No connection matches this search or filter." actionLabel="Clear" actionKind="secondary" onaction={() => { q = ''; setKind('all'); section = null; }} />
        {:else}
          <div
            class="conn-list"
            bind:this={listEl}
            use:rememberBody
            id={hasQuery ? 'conn-search-listbox' : undefined}
            role={hasQuery ? 'listbox' : undefined}
            aria-label={hasQuery ? 'Matching connections' : undefined}
          >
            {#each groups as g (g.key)}
              {#if g.label === null}
                {@render rows(g.items, g.key === 'recent')}
              {:else if g.section}
                {@const sec = g.section}
                <InboxFold label={g.label} count={g.items.length}>
                  {#snippet actions()}
                    <button class="icon-btn" aria-label="Section actions for {sec.name}" title="Section actions" onclick={(e) => sectionMenu(e, sec)}><Icon name="more" size={14} /></button>
                  {/snippet}
                  {#if g.items.length === 0 && !connectionList.sections.some((s) => s.parent_id === sec.id)}<p class="conn-empty-sec">{g.allPinned ? 'All connections pinned above.' : 'No connections in this section.'}</p>{/if}
                  {@render rows(g.items, g.key === 'recent')}
                </InboxFold>
              {:else}
                <InboxFold label={g.label}>{@render rows(g.items, g.key === 'recent')}</InboxFold>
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
      item, label: labels.get(item.id) ?? item.name, pin: pins.action(item), pinned: pins.isPinned(item),
      status: rowStatus(item), environment: envWord(item), onopen: () => open(item),
      check: connectionList.checks[item.id], ontest: item.conn ? () => item.conn && void test(item.conn) : undefined,
    }} />
  </Modal>
{/if}

{#snippet rows(items: ListItem[], recent: boolean)}
  <WindowedRows {items} keyOf={(i) => i.id} rowSel=".conn-row" min={40} rowH={density.compact ? 40 : 54} overscan={8}>{#snippet render(item)}
    <ConnectionRow {item} label={labels.get(item.id) ?? item.name} status={rowStatus(item)} env={envWord(item)} compact={density.compact}
      pinned={pins.isPinned(item)} section={hasQuery || recent || pins.isPinned(item) ? pathOfSection(item.sectionId) : ''}
      selected={(activeSearchItem?.id ?? activeSearchId) === item.id} optionId={hasQuery ? searchOptionId(item.id) : undefined}
      onactivate={handleRowActivate} ondetails={handleRowDetails} onwarm={handleRowWarm} onprewarm={handleRowPrewarm} onmenu={itemMenu} ontest={test} />
  {/snippet}</WindowedRows>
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
  /* The lazy sessions strip appears above the rows after the saved offset
     has been restored. Native anchoring must not add its height a second time. */
  .conn-root > :global(.page-body) { overflow-anchor: none; }
  .conn-page { display: flex; flex-direction: column; gap: var(--sp-3); padding-block: var(--sp-6) var(--sp-8); min-inline-size: 0; max-inline-size: 748px; }
  .quick-title { justify-content: space-between; }
  .quick-title h2 { margin: 0; font-size: var(--fs-l); font-weight: 600; }
  .quick-title button, .conn-search-hint button { color: var(--accent-text); }
  .conn-find .conn-search-field { min-block-size: 46px; padding-inline: var(--sp-4); border-radius: var(--radius-l); }
  .conn-search-field input { font-size: max(16px, var(--fs-l)); }
  .conn-filter { min-block-size: 44px; flex: none; }
  .quick-title, .conn-find, .conn-chips, .conn-search-hint { display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; }
  .conn-search-field { flex: 1; }
  .conn-search-field, .conn-filter-chip { min-inline-size: 0; }
  .conn-filter-chip :global(svg) { flex: none; }
  .conn-list { display: flex; flex-direction: column; min-inline-size: 0; max-inline-size: 100%; }
  .conn-list :global(.if-group) { margin-block-end: var(--sp-4); }
  .conn-search-hint {
    padding-inline: var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .conn-search-hint button { min-width: 0; text-align: start; }
  @media (max-width: 1024px) {
    .conn-search-hint button { min-block-size: 44px; }
    .conn-page { padding: 0; }
  }
  .conn-search-hint .prod { color: var(--danger); font-weight: 600; }
  .matches, kbd { white-space: nowrap; }
  .conn-empty-sec { margin: 0; padding: var(--sp-2) var(--sp-5); font-size: var(--fs-s); color: var(--text-dim); }
  .empty-alt { display: flex; flex-wrap: wrap; justify-content: center; gap: var(--sp-2); margin-block-start: var(--sp-3); }
  .empty-note { margin: var(--sp-3) 0 0; color: var(--text-dim); font-size: var(--fs-s); }
  @media (hover: none), (pointer: coarse) {
    .quick-title button,
    .conn-filter,
    .conn-filter-chip,
    .conn-list :global(.if-head .icon-btn) {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }
</style>
