<script module lang="ts">
  // Preserve search query and section filter across module switches.
  let savedQuery = '';
  let savedSection: string | null = null;
</script>

<script lang="ts">
  import { tick, untrack } from 'svelte';
  import CustomizeViewButton from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { connectionView, filterLabel } from './connectionView';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import ConnectionOverview from './ConnectionOverview.svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { sftp } from '../../lib/stores/sftp.svelte';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { workbenchOpenState } from '../../lib/stores/workbenchOpenState.svelte';
  import { orderedWorkbenchTabs, workbenchTabCloseMenuItems, type WorkbenchTabRef } from '../../lib/database/workbenchTabs';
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
  import { connectionUriWithoutPassword } from './connectionUri';
  import { popoutItems } from '../../lib/popoutMenu';
  import { lsGet, lsSet } from '../../lib/storage';
  import { plural } from '../../lib/plural';
  import { buildDbCliSnippet, cliLabelForKind } from '../../lib/database/cliSnippet';
  import { nowMinute, rel } from '../../lib/stores/now.svelte';
  import type { ConnectionPrefill } from './ConnectionForm.svelte';
  import type { BrokerCluster, Connection, ConnectionKind, ConnectionSection, DbTestResult, TestConnectionResp } from '../../lib/api/types';
  import {
    DATABASE_KINDS as DB_KINDS, KIND_LABEL, KIND_ORDER, buildSectionIndex, fromCluster, fromConnection, groupItems, liveRowWord, rankItems,
    resolveActiveSearchItem, stepSearchSelection, type ListItem,
  } from './connectionRows';
  import OpenSessionsStrip, { type OpenSessionItem } from './OpenSessionsStrip.svelte';

  const FormLazy = lazyComponent(() => import('./ConnectionForm.svelte'));
  const ImportLazy = lazyComponent(() => import('./ConnectionImportDialog.svelte'));
  const ClusterFormLazy = lazyComponent(() => import('../brokers/ClusterForm.svelte')); // ui-guards: allow — Kafka clusters are created from this list
  const SftpLazy = lazyComponent(() => import('./SftpBrowser.svelte'));
  const AccessLazy = lazyComponent(() => import('../../lib/components/ResourceAccess.svelte'));

  const ALL_KINDS: ConnectionKind[] = ['ssh', ...DB_KINDS, 'custom'];

  const pinned = $derived(pagePrefs.pinnedActions(connectionView.pageId, connectionView.defaultActions));
  const tools = $derived([
    { id: 'import', label: 'Import connections…', icon: 'download', disabled: !auth.isRoot || !ws.currentId, action: () => (importOpen = true) },
    { id: 'export', label: 'Export connections…', icon: 'external', disabled: !auth.isRoot, action: () => router.go('settings/backup') },
    { id: 'refresh', label: 'Refresh connections', icon: 'refresh', disabled: !ws.currentId || connectionList.loading || brokers.loading, action: refreshConnections },
  ] as const);
  function refreshConnections(): void {
    void connectionList.refresh();
    if (ws.currentId) void brokers.load(ws.currentId, { withSections: false });
  }
  function moreItems(): MenuItem[] { return tools.filter(({ id }) => !pinned.includes(id)); }

  $effect(() => {
    const wid = ws.currentId;
    if (!wid) return;
    untrack(() => {
      void connectionList.ensure();
      void brokers.load(wid, { withSections: false });
    });
  });
  // Load per-row capabilities on interaction for non-root users.
  const sectionIdx = $derived(buildSectionIndex(connectionList.sections));
  const pathOfSection = (id: string | null): string => (id ? (sectionIdx.paths.get(id) ?? '') : '');
  $effect(() => {
    if (connectionList.loaded && connectionList.rows.length > 0) {
      const dbIds = connectionList.rows.filter((c) => DB_KINDS.includes(c.kind)).map((c) => c.id);
      untrack(() => workbenchOpenState.hydratePersistedDbIds(dbIds));
    }
  });
  const FILTER_KEY = 'otto_connhub_filter';
  let q = $state(savedQuery);
  const previousKind = lsGet(FILTER_KEY);
  let kind = $state(pagePrefs.defaultView(connectionView.pageId, previousKind === 'kafka' ? 'broker' : previousKind || connectionView.fallbackView, connectionView.views));
  let section = $state<string | null>(savedSection);
  let filterButton = $state<HTMLButtonElement>();
  function setKind(k: string): void { kind = k; lsSet(FILTER_KEY, k); }
  $effect(() => {
    savedQuery = q;
  });
  $effect(() => {
    savedSection = section;
  });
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
  const connById = $derived(new Map(connectionList.rows.map((c) => [c.id, c])));

  const openSessions = $derived.by((): OpenSessionItem[] => {
    const out: OpenSessionItem[] = [];
    for (const id of workbenchOpenState.openConnIds) {
      const c = connById.get(id);
      if (!c) continue;
      const st = workbenchOpenState.connStatus.get(id);
      const status = st?.phase === 'ready' ? 'connected' : st?.phase === 'connecting' ? 'connecting' : st?.phase === 'error' ? 'error' : 'idle';
      const statusTitle = st?.phase === 'error' ? (st.error || 'Can’t connect') : st?.phase === 'ready' ? 'Connected' : st?.phase === 'connecting' ? 'Connecting…' : 'Open tab';
      out.push({ kind: 'db', id: c.id, name: c.name, engineKind: c.kind, status, statusTitle, prod: c.environment === 'prod' });
    }
    for (const cl of brokers.openClusters) {
      const chk = connectionList.checks[cl.id];
      const status = chk ? (chk.ok ? 'connected' : 'error') : 'idle';
      const statusTitle = chk
        ? (chk.ok ? 'Connected' : (chk.message || 'Can’t connect'))
        : 'Open tab';
      out.push({ kind: 'kafka', id: cl.id, name: cl.name, engineKind: 'kafka', status, statusTitle, prod: cl.environment === 'prod' });
    }
    for (const t of workbenchOpenState.sshTabs) {
      const ended = workbenchOpenState.sshLiveness.get(t.sessionId) === 'exited';
      const sc = connById.get(t.connId);
      out.push({ kind: 'ssh', id: t.connId, name: t.name, engineKind: t.kind, status: ended ? 'ended' : 'connected', statusTitle: ended ? 'Session ended' : 'Connected', prod: sc?.environment === 'prod' });
    }
    return out;
  });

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
    if (openKafkaSet.has(item.id) || liveSshSet.has(item.id)) return true;
    if (openDbSet.has(item.id) && workbenchOpenState.connStatus.get(item.id)?.phase !== 'error') return true;
    return false;
  }

  async function closeDbHome(id: string): Promise<void> {
    if (!workbenchOpenState.dbStoreLoaded) {
      workbenchOpenState.removePersistedDbId(id);
      return;
    }
    const { database } = await import('../../lib/stores/database.svelte');
    database.closeConnection(id);
  }

  async function closeKafkaHome(id: string): Promise<void> {
    brokers.close(id);
    if (!workbenchOpenState.dbStoreLoaded) return;
    const { database } = await import('../../lib/stores/database.svelte');
    if (database.activePane?.kind === 'kafka' && database.activePane.id === id) {
      database.activePane = brokers.selectedId ? { kind: 'kafka', id: brokers.selectedId } : null;
    }
  }

  async function closeSshHome(id: string): Promise<void> {
    const { sshTabs } = await import('../../lib/stores/sshTabs.svelte');
    await sshTabs.close(id);
  }

  function openSessionTab(s: OpenSessionItem): void {
    connectionList.stampOpened(s.id);
    if (s.kind === 'kafka') brokers.select(s.id);
    if (workbenchOpenState.dbStoreLoaded && (s.kind === 'kafka' || s.kind === 'ssh')) {
      void import('../../lib/stores/database.svelte').then(({ database }) => {
        if (s.kind === 'kafka') database.focusKafka(s.id);
        else database.focusSsh(s.id);
      });
    }
    router.go(`database/${s.id}`);
  }

  function closeSessionTab(s: OpenSessionItem): void {
    if (s.kind === 'db') void closeDbHome(s.id);
    else if (s.kind === 'kafka') void closeKafkaHome(s.id);
    else void closeSshHome(s.id);
  }

  function sessionTabMenu(e: MouseEvent, s: OpenSessionItem): void {
    const all = orderedWorkbenchTabs(
      openSessions.filter((x) => x.kind === 'db').map((x) => x.id),
      openSessions.filter((x) => x.kind === 'kafka').map((x) => x.id),
      openSessions.filter((x) => x.kind === 'ssh').map((x) => x.id),
    );
    const target: WorkbenchTabRef = { kind: s.kind, id: s.id };
    ctxMenu.show(e, [
      { label: 'Open', icon: engineGlyph(s.engineKind), action: () => openSessionTab(s) },
      { separator: true },
      ...workbenchTabCloseMenuItems(all, target, {
        selectedDbId: workbenchOpenState.selectedConnId,
        closeDb: (id) => void closeDbHome(id),
        closeKafka: (id) => void closeKafkaHome(id),
        closeSsh: closeSshHome,
      }),
    ]);
  }

  const allItems = $derived([
    ...connectionList.rows.map(fromConnection),
    ...brokers.clusters.map(fromCluster),
  ]);
  const presentKinds = $derived(KIND_ORDER.filter((k) => allItems.some((i) => i.kind === k)));
  const hasQuery = $derived(q.trim().length > 0);
  const narrowed = $derived(hasQuery || kind !== 'all' || section !== null);
  const shown = $derived(rankItems(allItems, { q, kind, section }, connectionList.sections, isConnectedItem));
  const groups = $derived(
    hasQuery
      ? [{ key: 'search', label: null, items: shown, section: null }]
      : groupItems(shown, connectionList.sections, narrowed, isConnectedItem),
  );
  let listEl = $state<HTMLDivElement | null>(null);
  let activeSearchId = $state<string | null>(null);
  $effect(() => {
    void q;
    activeSearchId = null;
  });
  const activeSearchItem = $derived(hasQuery ? resolveActiveSearchItem(shown, activeSearchId) : null);
  let previewId = $state<string | null>(null);
  const preview = $derived(viewport.isDesktop ? activeSearchItem ?? shown.find((item) => item.id === previewId) ?? shown[0] : undefined);
  function previewAction(id: string): MenuItem[] {
    return preview ? [{ label: 'Show details', icon: 'eye', action: () => { if (hasQuery) activeSearchId = id; else previewId = id; } }] : [];
  }
  const searchOptionId = (id: string): string => `conn-search-opt-${id}`;
  async function scrollSearchRowIntoView(id: string): Promise<void> {
    await tick();
    const escaped =
      typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
        ? CSS.escape(id)
        : id.replace(/["\\]/g, '\\$&');
    listEl?.querySelector<HTMLElement>(`.conn-row[data-connection-id="${escaped}"]`)?.scrollIntoView?.({ block: 'nearest' });
  }
  function onSearchKeydown(e: KeyboardEvent): void {
    // Never confirm a match while an IME composition is active.
    if (e.isComposing || e.keyCode === 229) return;
    if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && hasQuery && shown.length > 0) {
      e.preventDefault();
      const nextId = stepSearchSelection(shown, activeSearchId, e.key === 'ArrowDown' ? 1 : -1);
      if (nextId) {
        activeSearchId = nextId;
        void scrollSearchRowIntoView(nextId);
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

  function filterMenu(e: MouseEvent): void {
    const items: MenuItem[] = [
      ...connectionView.views.map(({ id, label }) => ({ label, checked: kind === id, action: () => setKind(id) })),
      ...presentKinds.filter((k) => k !== 'ssh' && k !== 'kafka').map((k) => ({ label: KIND_LABEL[k], checked: kind === k, action: () => setKind(k) })),
    ];
    if (connectionList.sections.length > 0) {
      items.push(
        { separator: true },
        { label: 'All sections', checked: section === null, action: () => (section = null) },
        ...connectionList.sections.map((s) => ({
          label: pathOfSection(s.id),
          checked: section === s.id,
          action: () => (section = s.id),
        })),
        { label: 'Ungrouped', checked: section === '', action: () => (section = '') },
      );
    }
    ctxMenu.show(e, items);
  }

  function open(item: ListItem): void {
    connectionList.stampOpened(item.id);
    router.go(`database/${item.id}`);
  }
  function rowStatus(item: ListItem) {
    const { live, latencyMs } = liveStateOf(item);
    return testing[item.id] ? null : liveRowWord(live, latencyMs, connectionList.checks[item.id], now, (at) => rel(at));
  }
  let form = $state<{ existing: Connection | null; prefill: ConnectionPrefill | null; kinds: ConnectionKind[] } | null>(null);
  let importOpen = $state(false);
  let clusterForm = $state<{ cluster: BrokerCluster | null } | null>(null);
  let sftpFor = $state<Connection | null>(null);
  let accessFor = $state<Connection | null>(null);
  function closeSftp(): void {
    const id = sftpFor?.id;
    sftpFor = null;
    if (id) sftp.reset(id);
  }
  $effect(() =>
    resourceAccess.subscribe((change) => {
      if (change.type !== 'reset' || !change.identity) return;
      form = clusterForm = null;
      if (sftpFor) sftp.reset(sftpFor.id);
      sftpFor = accessFor = null;
      importOpen = false;
      q = '';
      section = previewId = null;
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
    if (wasNew && DB_KINDS.includes(c.kind)) open(fromConnection(c));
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
      { label: 'New section…', icon: 'folder', action: () => void createSection(null) },
    ]);
  }

  $effect(() =>
    registry.register('connections', [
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
  const isDb = (c: Connection): boolean => DB_KINDS.includes(c.kind);

  async function test(c: Connection): Promise<void> {
    if (testing[c.id]) return;
    testing = { ...testing, [c.id]: true };
    try {
      if (isDb(c)) {
        const r = await api.post<DbTestResult>(`/connections/${c.id}/db/test`, {});
        connectionList.recordCheck(c.id, { ok: r.ok, message: r.message, latencyMs: r.latency_ms ?? null, serverVersion: r.server_version ?? null });
      } else {
        const r = await api.post<TestConnectionResp>(`/connections/${c.id}/test`, {});
        connectionList.recordCheck(c.id, { ok: r.ok, message: r.message, latencyMs: r.latency_ms });
      }
    } catch (e) {
      const reason = loadErrorText(e);
      connectionList.recordCheck(c.id, { ok: false, message: `Test couldn’t complete — ${reason}`, latencyMs: null });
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

  async function duplicate(c: Connection): Promise<void> {
    try {
      const copy = await api.post<Connection>(`/connections/${c.id}/duplicate`, {});
      connectionList.upsert(copy);
      edit(copy);
      toasts.info('Configuration duplicated', 'Set a password for the new connection. Access grants were not copied.');
    } catch (e) {
      toastError('Couldn’t duplicate connection', e);
    }
  }

  /** Delete asks first (patterns.md §5): it destroys the saved password in
   *  the Keychain too, so there is nothing to undo. */
  async function remove(c: Connection): Promise<void> {
    const ok = await confirmer.ask(`Delete “${c.name}”? The connection profile and its saved password are removed from Otto.`, { title: 'Delete connection', confirmLabel: 'Delete', danger: true });
    if (!ok) return;
    try {
      await api.del(`/connections/${c.id}`);
      connectionList.remove(c.id);
    } catch (e) {
      toastError(`Couldn’t delete ${c.name}`, e);
    }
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

  function moveItems(current: string | null, move: (id: string | null) => void): MenuItem[] {
    return [
      { label: 'Ungrouped', checked: !current, action: () => move(null) },
      ...connectionList.sections.map((s) => ({ label: pathOfSection(s.id), checked: current === s.id, action: () => move(s.id) })),
    ];
  }

  function connMenu(e: MouseEvent, c: Connection): void {
    warmRowAccess(c);
    const cli = buildDbCliSnippet(c, { activeDb: null });
    const cliName = cliLabelForKind(c.kind);
    const uri = connectionUriWithoutPassword(c);
    const admin = can(c, 'configure', 'admin');
    ctxMenu.show(e, [
      { label: isDb(c) ? 'Open' : 'Open terminal', icon: isDb(c) ? 'db' : 'terminal', action: () => open(fromConnection(c)) },
      ...previewAction(c.id),
      ...(isDb(c) ? [{ label: 'Open beside agents (split)', icon: 'split', action: () => void openBesideAgents(c) }] : []),
      ...(c.kind === 'ssh' && can(c, 'sftp_read', 'view') ? [{ label: 'Browse files (SFTP)', icon: 'folder', action: () => (sftpFor = c) }] : []),
      ...(cli && cliName ? [{ label: `Copy as ${cliName}`, icon: 'copy', action: () => void copyWithToast(cli, `${cliName} command`) }] : []),
      ...(uri ? [{ label: 'Copy connection URI (no password)', icon: 'copy', action: () => void copyWithToast(uri, 'Connection URI') }] : []),
      ...(isDb(c) ? popoutItems(`database/${c.id}`, c.name) : []),
      { separator: true },
      { label: 'Test', icon: 'refresh', disabled: !!testing[c.id], action: () => void test(c) },
      ...(admin ? [{ label: 'Edit', icon: 'edit', action: () => edit(c) }] : []),
      ...(admin && auth.isRoot ? [{ label: 'Duplicate without password', icon: 'copy', action: () => void duplicate(c) }] : []),
      ...(admin && connectionList.sections.length > 0 ? [{ label: 'Move to section', icon: 'folder', children: moveItems(c.section_id, (id) => void moveTo(c, id)) }] : []),
      ...(auth.isRoot || can(c, 'manage_access', 'admin') ? [{ label: 'Access…', icon: 'key', action: () => (accessFor = c) }] : []),
      ...(admin ? [{ separator: true }, { label: 'Delete…', icon: 'trash', danger: true, action: () => void remove(c) }] : []),
    ]);
  }

  function clusterMenu(e: MouseEvent, cl: BrokerCluster): void {
    ctxMenu.show(e, [
      { label: 'Open', icon: 'split', action: () => open(fromCluster(cl)) },
      ...previewAction(cl.id),
      { label: 'Open in Message Brokers page', icon: 'split', action: () => { brokers.select(cl.id); router.go('brokers'); } },
      { separator: true },
      { label: 'Edit…', icon: 'edit', action: () => (clusterForm = { cluster: cl }) },
      ...(connectionList.sections.length > 0 ? [{ label: 'Move to section', icon: 'folder', children: moveItems(cl.section_id ?? null, (id) => void brokers.moveCluster(cl.id, id).catch((err: unknown) => toastError('Couldn’t move', err))) }] : []),
      { separator: true },
      { label: 'Remove…', icon: 'trash', danger: true, action: () => void removeCluster(cl) },
    ]);
  }

  async function removeCluster(cl: BrokerCluster): Promise<void> {
    const ok = await confirmer.ask(`Remove cluster “${cl.name}”? Its saved settings and Keychain secrets are removed from Otto; topics on the broker are not touched.`, { title: 'Remove cluster', confirmLabel: 'Remove', danger: true });
    if (!ok) return;
    try {
      await brokers.remove(cl.id);
    } catch (e) {
      toastError('Couldn’t remove', e);
    }
  }

  function itemMenu(e: MouseEvent, item: ListItem): void {
    e.preventDefault();
    if (item.conn) connMenu(e, item.conn);
    else if (item.cluster) clusterMenu(e, item.cluster);
  }

  async function createSection(parentId: string | null): Promise<void> {
    if (!ws.currentId) return;
    const name = await confirmer.promptText(parentId ? 'Sub-section name' : 'Section name', { title: parentId ? 'New sub-section' : 'New section', confirmLabel: 'Create', placeholder: 'e.g. AWS · STG' });
    if (!name) return;
    try {
      const sec = await api.post<ConnectionSection>(`/workspaces/${ws.currentId}/connection-sections`, { name, parent_id: parentId });
      connectionList.sections = [...connectionList.sections, sec];
    } catch (e) {
      toastError('Couldn’t create the section', e);
    }
  }
  async function renameSection(sec: ConnectionSection): Promise<void> {
    const name = await confirmer.promptText('Rename section', { title: 'Rename section', confirmLabel: 'Rename', initial: sec.name });
    if (!name || name === sec.name) return;
    try {
      const updated = await api.patch<ConnectionSection>(`/connection-sections/${sec.id}`, { name });
      connectionList.sections = connectionList.sections.map((s) => (s.id === sec.id ? updated : s));
    } catch (e) {
      toastError('Couldn’t rename', e);
    }
  }
  async function deleteSection(sec: ConnectionSection): Promise<void> {
    const ok = await confirmer.ask(`Delete section “${sec.name}”? Sub-sections are removed too and their connections become ungrouped.`, { title: 'Delete section', confirmLabel: 'Delete', danger: true });
    if (!ok) return;
    try {
      await api.del(`/connection-sections/${sec.id}`);
      void connectionList.refresh();
      if (ws.currentId) void brokers.load(ws.currentId, { withSections: false });
    } catch (e) {
      toastError('Couldn’t delete', e);
    }
  }
  function sectionMenu(e: MouseEvent, sec: ConnectionSection): void {
    ctxMenu.show(e, [
      { label: 'Add sub-section…', icon: 'plus', action: () => void createSection(sec.id) },
      { label: 'Rename…', icon: 'edit', action: () => void renameSection(sec) },
      { label: 'Move into', icon: 'folder', children: [
        { label: 'Top level', checked: !sec.parent_id, action: () => void moveSection(sec, null) },
        ...connectionList.sections.filter((s) => s.id !== sec.id).map((s) => ({ label: pathOfSection(s.id), checked: sec.parent_id === s.id, action: () => void moveSection(sec, s.id) })),
      ] },
      { separator: true },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void deleteSection(sec) },
    ]);
  }
  async function moveSection(sec: ConnectionSection, parentId: string | null): Promise<void> {
    if ((sec.parent_id ?? null) === parentId) return;
    try {
      const updated = await api.post<ConnectionSection>(`/connection-sections/${sec.id}/move`, { parent_id: parentId });
      connectionList.sections = connectionList.sections.map((s) => (s.id === sec.id ? updated : s));
    } catch (e) {
      toastError('Couldn’t move', e);
    }
  }

  function envWord(i: ListItem): string {
    const env = i.environment === 'prod' ? 'Production' : i.environment === 'staging' ? 'Staging' : '';
    return [env, i.readOnly ? 'read-only' : ''].filter(Boolean).join(' · ');
  }
  const subtitle = $derived(connectionList.loaded && allItems.length > 0 ? `${allItems.length} saved` : undefined);
</script>
<div class="conn-root">
<PageHeader title="Connections" {subtitle} more={tools.some(({ id }) => !pinned.includes(id)) ? moreItems : undefined}>
  {#snippet actions()}
    {#each tools.filter(({ id }) => pinned.includes(id)) as tool (tool.id)}
      <button class="icon-btn" data-icon={tool.icon} disabled={tool.disabled} onclick={tool.action} aria-label={tool.label} title={tool.label}><Icon name={tool.icon} size={14} /></button>
    {/each}
    <CustomizeViewButton {...connectionView} />
    {#if !isEmpty}
      <button class="btn small primary" disabled={!auth.isRoot} aria-label="New connection" title={auth.isRoot ? 'New connection — database, SSH host, custom CLI or Kafka cluster' : ownerOnly} aria-haspopup="menu" onclick={newMenu}>
        <Icon name="plus" size={12} /><span class="ph-action-label">New connection <Icon name="chevronDown" size={12} /></span>
      </button>
    {/if}
  {/snippet}
</PageHeader>
<PageBody>
  <div class="conn-layout" class:split={preview}>
  <div class="list-col conn-page">
    <OpenSessionsStrip sessions={openSessions} onopen={openSessionTab} onclose={closeSessionTab} onmenu={sessionTabMenu} />
    {#if !isEmpty}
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
            bind:value={q}
            onkeydown={onSearchKeydown}
            placeholder="Search connections"
            aria-label="Search connections"
            spellcheck="false"
            dir="auto"
          />
        </div>
        <button class="btn small ghost conn-filter" bind:this={filterButton} aria-haspopup="menu" onclick={filterMenu} data-testid="conn-filter">
          <Icon name="filter" size={12} /> Filter
        </button>
      </div>
      {#if activeSearchItem}
        {@const activeEnv = envWord(activeSearchItem)}
        <div class="conn-search-hint">
          <span class="kbd-hint">↑↓</span>
          <span class="kbd-hint">↵</span>
          <span class="ellipsis">
            Open <strong>{activeSearchItem.name}</strong>{#if activeEnv} · <span class:prod={activeSearchItem.environment === 'prod'}>{activeEnv}</span>{/if}{#if activeSearchItem.host} · <span class="mono">{activeSearchItem.host}</span>{/if}
          </span>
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

    {#if brokers.loadError}
      <LoadState what="Kafka clusters" variant="compact" error={brokers.loadError} loading={brokers.loading} empty={brokers.clusters.length === 0}
        onretry={() => ws.currentId && void brokers.load(ws.currentId, { withSections: false })} />
    {/if}
    <LoadState
      what="connections"
      variant="page"
      loading={connectionList.loading || !connectionList.loaded || (allItems.length === 0 && brokers.loading)}
      error={connectionList.error}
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
          id={hasQuery ? 'conn-search-listbox' : undefined}
          role={hasQuery ? 'listbox' : undefined}
          aria-label={hasQuery ? 'Matching connections' : undefined}
        >
          {#each groups as g (g.key)}
            {#if g.label === null}
              {@render rows(g.items)}
            {:else if g.section}
              {@const sec = g.section}
              <InboxFold label={g.label} count={g.items.length}>
                {#snippet actions()}
                  <button class="icon-btn" aria-label="Section actions for {sec.name}" title="Section actions" onclick={(e) => sectionMenu(e, sec)}><Icon name="more" size={14} /></button>
                {/snippet}
                {#if g.items.length === 0 && !connectionList.sections.some((s) => s.parent_id === sec.id)}<p class="conn-empty-sec">No connections in this section.</p>{/if}
                {@render rows(g.items)}
              </InboxFold>
            {:else}
              <InboxFold label={g.label}>{@render rows(g.items)}</InboxFold>
            {/if}
          {/each}
        </div>
      {/if}
    </LoadState>
  </div>
  {#if preview}
    {@const item = preview}
    <ConnectionOverview {item} status={rowStatus(item)} environment={envWord(item)} onopen={() => open(item)} />
  {/if}
  </div>
</PageBody>
</div>

{#snippet rows(items: ListItem[])}
  {#each items as item (item.id)}
    {@const check = connectionList.checks[item.id]}
    {@const w = rowStatus(item)}
    {@const env = envWord(item)}
    {@const secLabel = hasQuery ? pathOfSection(item.sectionId) : ''}
    <div
      class="conn-row"
      data-connection-id={item.id}
      id={hasQuery ? searchOptionId(item.id) : undefined}
      role={hasQuery ? 'option' : undefined}
      aria-selected={hasQuery ? activeSearchItem?.id === item.id : undefined}
    >
      <InboxRow
        twoLine
        onPage
        strong
        selected={(preview ?? activeSearchItem)?.id === item.id}
        title={item.name}
        word={testing[item.id] ? 'Testing…' : w?.word}
        tone={w?.tone ?? ''}
        tip={w?.tip}
        state={w?.word}
        onclick={() => open(item)}
        oncontextmenu={(e) => itemMenu(e, item)}
      >
        {#snippet titleEnd()}
          {#if env}
            <EnvBadge env={item.environment} readOnly={item.readOnly} label={env} />
          {/if}
        {/snippet}
        {#snippet line3()}
          <Icon name={engineGlyph(item.kind)} size={12} />
          <span class="conn-meta ellipsis" dir="auto">
            {KIND_LABEL[item.kind]}{item.host ? ` · ${item.host}` : ''}{secLabel ? ` · ${secLabel}` : ''} · {w?.reason ?? (item.lastOpened ? `opened ${rel(item.lastOpened)}` : 'never opened')}
          </span>
          {#if w?.latency}<span class="conn-latency">{w.latency}</span>{/if}
        {/snippet}
        {#snippet actions()}
          <button class="icon-btn" aria-label="Actions for {item.name}" title="Actions" onpointerenter={() => warmRowAccess(item.conn)} onfocus={() => warmRowAccess(item.conn)} onclick={(e) => itemMenu(e, item)}><Icon name="more" size={14} /></button>
        {/snippet}
      </InboxRow>
      {#if !testing[item.id] && check && !check.ok && item.conn}
        {@const failedConn = item.conn}
        <div class="conn-check-err">
          <span class="conn-check-msg ellipsis" title={check.message}>{check.message || 'Test couldn’t complete'}</span>
          <span class="conn-check-at">{rel(check.at)}</span>
          <button type="button" class="btn small ghost" onclick={() => void test(failedConn)}>Test again</button>
        </div>
      {/if}
    </div>
  {/each}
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
    props={{ cluster: clusterForm.cluster, onclose: () => { clusterForm = null; if (ws.currentId) void brokers.load(ws.currentId, { withSections: false }); } }} />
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
  .conn-root > :global(.page-header-bar .ph-sub) { font-variant-numeric: tabular-nums; }
  .conn-layout { min-inline-size: 0; } .conn-layout.split { display: grid; grid-template-columns: minmax(360px, 42%) minmax(0, 1fr); align-items: start; }
  .conn-page { display: flex; flex-direction: column; gap: var(--sp-3); padding-block: var(--sp-4) var(--sp-8); min-inline-size: 0; }
  .split .conn-page { inline-size: 100%; max-inline-size: 100%; margin-inline: 0; min-inline-size: 0; overflow-x: hidden; border-inline-end: 1px solid var(--separator); padding-inline: var(--sp-5) var(--sp-4); }
  .conn-find, .conn-chips { display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; }
  .conn-search-field { flex: 1; min-inline-size: 0; }
  .conn-filter { flex: none; }
  .conn-filter-chip { min-inline-size: 0; }
  .conn-filter-chip :global(svg) { flex: none; }
  .conn-list { display: flex; flex-direction: column; min-inline-size: 0; max-inline-size: 100%; }
  .conn-row { border-block-end: 1px solid var(--separator); min-inline-size: 0; max-inline-size: 100%; }
  .conn-row :global(.tr-row) { border-radius: 0; --tr-pad-block: var(--sp-2); }
  .split .conn-row :global(.tr-row.two-line .tr-main) { min-block-size: 48px; }
  .conn-row :global(.tr-row.selected) { --tr-tint: var(--accent-soft); box-shadow: none; }
  .conn-row :global(.tr-row.selected .tr-title) { color: var(--accent-text); }
  .conn-meta { min-width: 0; font-variant-numeric: tabular-nums; }
  .conn-search-hint {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    min-width: 0;
    padding-inline: var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .conn-search-hint .prod { color: var(--danger); font-weight: 600; }
  .kbd-hint { flex-shrink: 0; padding: 0 var(--sp-1); border: 1px solid var(--border); border-radius: var(--radius-s); font-size: var(--fs-xs); font-variant-numeric: tabular-nums; }
  .conn-check-err { display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; max-inline-size: 100%; padding: var(--sp-1) var(--sp-4) var(--sp-2); font-size: var(--fs-xs); color: var(--danger); }
  .conn-check-msg { min-width: 0; flex: 1; }
  .conn-check-at { flex-shrink: 0; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .conn-latency { flex-shrink: 0; margin-inline-start: auto; padding-inline: 6px; border-radius: 999px; background: var(--surface-2); font-variant-numeric: tabular-nums; }
  @media (hover: hover) {
    .conn-row:is(:hover, :focus-within) :global(.tr-l3) { padding-inline-end: calc(24px + var(--sp-2) + var(--sp-3) - var(--sp-5)); }
  }
  .conn-empty-sec { margin: 0; padding: var(--sp-2) var(--sp-5); font-size: var(--fs-s); color: var(--text-dim); }
  .empty-alt { display: flex; flex-wrap: wrap; justify-content: center; gap: var(--sp-2); margin-block-start: var(--sp-3); }
  .empty-note { margin: var(--sp-3) 0 0; color: var(--text-dim); font-size: var(--fs-s); }
  @media (hover: none), (pointer: coarse) {
    .conn-search-field { min-block-size: 46px; }
    .conn-filter,
    .conn-filter-chip,
    .conn-list :global(.if-head .icon-btn),
    .conn-list :global(.tr-actions .icon-btn) {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }
</style>
