<script lang="ts">
  import { customizeViewItems } from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs, type ViewCustomization } from '../../lib/stores/pagePrefs.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { onDestroy, tick, untrack } from 'svelte';
  import { settingsReturn as settingsUi } from '../../lib/stores/settingsReturn.svelte';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import { NO_WORKSPACE } from '../../lib/labels';
  import { plural } from '../../lib/plural';
  // MCP, in three tabs (mcpRoutes.ts): Requests (what is asking you, and the
  // history), Access (what agents can do with Otto's tools) and Connections
  // (clients of Otto, and the servers Otto runs for agents). Older addresses
  // still open their part. Approvals are ONE event-fed list for the page (the
  // badge and the queue read it): `mcp_approval_changed` fires on every
  // approval write — created, decided, consumed, expiry sweep — so no poll runs
  // while the event socket is up; the fallback poll is visible-only and runs
  // only while it is down.
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { router } from '../../lib/router.svelte';
  import { useOwnRouteParts, usePageActive } from '../../lib/pageActive.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { initialSelection, rememberSelection } from '../../lib/lastSelection';
  import type { McpServerDetail } from '../../lib/api/types';
  import { mcpUiState } from './mcpUiState.svelte';
  import { mcpCpExtraApi } from './cp-api';
  import { pendingOf } from './mcpHome';
  import { mcpView, TABS, type InspectionSource, type McpTab } from './mcpRoutes';
  import type { McpApproval, McpApprovalCursor } from '../../lib/api/types';
  import { EVENT_COMPLETE_SAFETY_MS } from '../../lib/live';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  // Profiles is its own section, behind a dynamic import so the editor and
  // tool-group tables don't ride on every MCP page open (bundle budget).
  const ProfilesTab = lazyComponent(() => import('./ProfilesTab.svelte'));
  // Load only the selected tab.
  const RequestsTab = lazyComponent(() => import('./RequestsTab.svelte'));
  const OttoServerHome = lazyComponent(() => import('./OttoServerHome.svelte'));
  const ServersTab = lazyComponent(() => import('./ServersTab.svelte'));

  const ServerForm = lazyComponent(() => import('./ServerForm.svelte'));

  const customization = {
    pageId: 'mcp',
    actions: [{ id: 'add-server', label: 'Add server' }, { id: 'rules', label: 'Policies' }, { id: 'refresh', label: 'Refresh' }],
    defaultActions: ['add-server', 'rules'],
    // The ids are saved per person: they outlive the tabs they first named.
    views: [
      { id: 'approvals', label: 'Requests' }, { id: 'tools', label: 'Access' },
      { id: 'servers', label: 'Connections' }, { id: 'audit', label: 'History' },
    ],
    fallbackView: 'approvals',
  } satisfies ViewCustomization;

  const pageActive = usePageActive();
  const mcpParts = useOwnRouteParts('mcp', () => router.parts, pageActive);

  const view = $derived.by(() => {
    if (mcpParts()[1]) return mcpView(mcpParts().slice(1));
    return mcpView([untrack(() => pagePrefs.defaultView(customization.pageId, customization.fallbackView, customization.views))]);
  });
  const tab = $derived(view.tab);

  const pinned = $derived(pagePrefs.pinnedActions(customization.pageId, customization.defaultActions));
  const wsId = $derived(ws.currentId);
  const canAdd = $derived(!!wsId && auth.isRoot);
  const rulesOpen = $derived(view.tab === 'connections' && view.rules);
  const serverId = $derived(mcpParts()[0] === 'mcp' && view.tab === 'connections' ? view.server : null);
  $effect(() => {
    if (serverId) mcpUiState.selectedServerId = serverId;
  });
  let addServerOpen = $state(false);
  let refreshKey = $state(0);

  // The registry is shared by the external-server view and activity filters.
  let accessRevision = $state(0);
  let loadGeneration = 0;
  $effect(() => {
    void tab;
    void wsId;
    void accessRevision;
    addServerOpen = false;
  });
  $effect(() =>
    resourceAccess.subscribe((change) => {
      if (
        change.type === 'decision' &&
        (change.kind !== 'mcp_server' ||
          !change.before ||
          !Object.keys(change.before.operations).some(
            (operation) =>
              change.before?.operations[operation]?.allowed &&
              !change.after?.operations[operation]?.allowed,
          ))
      )
        return;
      accessRevision++;
      loadGeneration++;
      servers = [];
      loadError = null;
      mcpUiState.loaded = false;
      mcpUiState.selectedServerId = null;
      void loadServers();
    }),
  );
  let servers = $state.raw<McpServerDetail[]>(
    untrack(() => (ws.currentId && mcpUiState.wsId === ws.currentId && mcpUiState.loaded ? mcpUiState.servers : [])),
  );
  let serversWsId = $state<string | null>(
    untrack(() => (ws.currentId && mcpUiState.wsId === ws.currentId && mcpUiState.loaded ? ws.currentId : null)),
  );
  const scopedServers = $derived(serversWsId === wsId ? servers : []);
  let loading = $state(false);
  /** Failed server-list load — ServersTab renders it inline with Retry. */
  let loadError = $state<string | null>(null);
  /** The pending requests (shared across the badge, landing, and Approvals queue). */
  let approvals = $state.raw<McpApproval[] | null>(null);
  let approvalsError = $state<string | null>(null);
  let approvalsCount = $state<number | null>(null);
  let approvalsHasMore = $state(false);
  let approvalsNextOffset = $state(0);
  let approvalsNextCursor = $state<McpApprovalCursor | null>(null);
  const pending = $derived(Math.max(approvalsCount ?? 0, pendingOf(approvals ?? []).length));

  async function loadServers(background = false): Promise<void> {
    const generation = ++loadGeneration;
    const id = wsId;
    if (!id) {
      servers = [];
      serversWsId = null;
      loading = false;
      return;
    }
    if (!background) loading = true;
    try {
      const result = await mcpCpApi.cpList(id);
      if (generation !== loadGeneration || wsId !== id) return;
      servers = result;
      serversWsId = id;
      loadError = null;
      mcpUiState.setServers(result, (items) => initialSelection('mcp-servers', items, (s) => s.id));
    } catch (e) {
      if (generation === loadGeneration && wsId === id && (!background || servers.length === 0)) {
        loadError = loadErrorText(e);
      }
    } finally {
      if (!background && generation === loadGeneration && wsId === id) loading = false;
    }
  }

  $effect(() => {
    if (mcpUiState.selectedServerId) rememberSelection('mcp-servers', mcpUiState.selectedServerId);
  });

  let approvalsReqId = 0;
  async function loadApprovals(): Promise<boolean> {
    const reqId = ++approvalsReqId;
    try {
      const [page, countRes] = await Promise.all([
        mcpCpExtraApi.approvalsPaged({ status: 'pending', limit: 200, offset: 0 }),
        mcpCpApi.cpApprovalsCount('pending').catch(() => null),
      ]);
      if (reqId !== approvalsReqId) return false;
      approvals = page.rows;
      approvalsHasMore = page.has_more;
      approvalsNextOffset = page.next_offset;
      approvalsNextCursor = page.next_cursor ?? null;
      approvalsCount = countRes?.count ?? null;
      approvalsError = null;
      return true;
    } catch (e) {
      if (reqId !== approvalsReqId) return false;
      // An old empty list is not evidence that nothing is waiting. Withdraw
      // the decisions, count and continuation until we have a current page.
      approvals = null;
      approvalsCount = null;
      approvalsHasMore = false;
      approvalsNextOffset = 0;
      approvalsNextCursor = null;
      approvalsError = loadErrorText(e);
      return false;
    }
  }

  $effect(() => {
    const id = wsId;
    const before = untrack(() => mcpUiState.wsId);
    const changed = untrack(() => mcpUiState.syncWorkspace(id));
    // The open server belongs to the workspace just left.
    if (changed && before && untrack(() => serverId)) router.replace('mcp/servers');
    if (!id) {
      servers = [];
      serversWsId = null;
      loading = false;
      loadError = null;
      return;
    }
    if (changed) {
      servers = [];
      serversWsId = null;
      loadError = null;
    }
    if (!changed && untrack(() => mcpUiState.loaded)) {
      servers = untrack(() => mcpUiState.servers);
      serversWsId = id;
      loading = false;
      void loadServers(true);
      return;
    }
    void loadServers(false);
  });

  // Event-fed (`mcp_approval_changed`, every approval write); the 15 s poll
  // only while the event socket is down, paused while the page is hidden.
  let approvalsQuery: ReturnType<typeof pageLiveQuery> | null = null;
  $effect(() => {
    const p = pageLiveQuery({ run: () => loadApprovals(), on: ['mcp_approval_changed'], fallbackMs: 15_000, safetyMs: EVENT_COMPLETE_SAFETY_MS }, pageActive);
    approvalsQuery = p;
    return () => p.stop();
  });
  const reloadApprovals = (): void => approvalsQuery?.now();

  // Servers added, edited or removed from another window or device
  // (`resource_changed` kind `mcp_server`, incl. allowlist writes): re-read in
  // the background. A removed server that was open closes with a notice.
  let removedNotice = $state(false);
  useResourceSync({
    kinds: ['mcp_server'],
    workspaceId: () => wsId,
    refetch: async () => {
      if (!wsId || serversWsId !== wsId) return;
      const open = mcpUiState.selectedServerId;
      await loadServers(true);
      if (open && serversWsId === wsId && !servers.some((s) => s.id === open)) {
        removedNotice = true;
        if (serverId === open) router.replace('mcp/servers');
      }
    },
  });

  function patchServer(updated: McpServerDetail): void {
    servers = servers.map((server) => (server.id === updated.id ? updated : server));
    mcpUiState.patchServer(updated);
  }

  onDestroy(() => { settingsUi.returnFromMcp = false; });
  // "Show its calls" and a server's approvals / history open in Requests and
  // come back to the same place: route, scroll and focus.
  let inspection = $state<InspectionSource | null>(null);
  let body = $state<HTMLDivElement>();
  let origin: { route: string; top: number; el: HTMLElement | null } | null = null;
  const scroller = (): Element | null | undefined => body?.querySelector('[data-mcp-scroll]');
  /** The queue narrows to one server only for an inspection; the plain link is the whole tab. */
  const part = $derived(view.tab !== 'requests' ? null : view.part !== 'queue' ? view.part : inspection && 'server' in inspection ? 'queue' : 'all');
  function inspect(source: InspectionSource, to: 'audit' | 'approvals' = 'audit'): void {
    origin = {
      route: mcpParts().join('/'),
      top: scroller()?.scrollTop ?? 0,
      el: document.activeElement instanceof HTMLElement ? document.activeElement : null,
    };
    inspection = source;
    router.go('mcp/' + to);
  }
  $effect(() => {
    void wsId;
    void accessRevision;
    inspection = null;
  });
  $effect(() => {
    const from = untrack(() => inspection);
    if (part === 'history' || part === 'queue' || !from) return;
    inspection = null;
    if (tab !== ('server' in from ? 'connections' : 'access')) return;
    void tick().then(() => {
      const pane = scroller();
      if (pane && origin) pane.scrollTop = origin.top;
      if (origin?.el?.isConnected) origin.el.focus({ preventScroll: true });
    });
  });

  function go(id: McpTab): void {
    if (id !== tab) router.go('mcp/' + id);
  }

  function toggleRules(): void {
    if (rulesOpen) router.backTo('mcp/servers');
    else router.go('mcp/servers/rules');
  }

  function refresh(): void {
    refreshKey++;
    reloadApprovals();
    if (wsId) void loadServers();
  }

  // Add server and Policies are on the bar where they apply, else under ⋯.
  const onBar = (id: string): boolean => pinned.includes(id) && (id === 'refresh' || tab === 'connections');
  function headerMenu(): MenuItem[] {
    return [
      ...(!onBar('add-server') && canAdd ? [{ label: 'Add server…', icon: 'plus', action: () => { addServerOpen = true; } }] : []),
      ...(!onBar('rules') && wsId ? [{ label: 'Policies', icon: 'listBullet', checked: rulesOpen, action: toggleRules }] : []),
      ...(!onBar('refresh') ? [{ label: 'Refresh', icon: 'refresh', disabled: loading, action: refresh }] : []),
      { separator: true },
      { label: 'Customize view', icon: 'sliders', children: customizeViewItems(customization) },
    ];
  }

  const tabItems = $derived<TabItem<McpTab>[]>(TABS.map((t) => ({
    ...t,
    testid: `mcp-nav-${t.id}`,
    count: t.id === 'requests' && pending > 0 ? pending : undefined,
    title: t.id === 'requests' && pending > 0 ? `${plural(pending, 'approval')} waiting for you` : undefined,
  })));

  // ⌘K: the page's verbs.
  $effect(() => {
    if (!pageActive()) return;
    return registry.register('mcp', [
      { id: 'mcp.home', title: 'Show what waits on you in MCP', group: 'MCP', keywords: 'overview approvals requests pending summary', run: () => router.go('mcp/requests') },
      { id: 'mcp.otto', title: 'Show what agents may do with Otto’s MCP tools', group: 'MCP', keywords: 'access built-in gateway tools catalog rules auto-approve attach sessions', run: () => router.go('mcp/access') },
      { id: 'mcp.profiles', title: 'Show MCP profiles', group: 'MCP', keywords: 'profile tool set subset database issues default session connection', run: () => router.go('mcp/profiles') },
      { id: 'mcp.clients', title: 'Connect a client to Otto’s MCP tools', group: 'MCP', keywords: 'connections expose token network troubleshooting outside setup', run: () => router.go('mcp/connections/clients') },
      { id: 'mcp.servers', title: 'Show external MCP servers', group: 'MCP', keywords: 'connections governed servers tools discover allowlist policy', run: () => router.go('mcp/servers') },
      { id: 'mcp.activity', title: 'Show the history of MCP calls', group: 'MCP', keywords: 'activity approvals decided audit log', run: () => router.go('mcp/audit') },
      { id: 'mcp.refresh', title: 'Refresh MCP', group: 'MCP', keywords: 'reload servers approvals audit', run: refresh },
    ]);
  });
</script>

<div class="mcp-page" bind:this={body}>
  <PageHeader title="MCP" more={headerMenu} tabsPlacement={viewport.navDrawer ? 'below' : 'inline'}
    leading={settingsUi.returnFromMcp ? toSettings : undefined}>
    {#snippet tabs()}
      <Tabs label="MCP sections" tabs={tabItems} value={tab} onchange={go} />
    {/snippet}
    {#snippet actions()}
      {#if onBar('refresh')}
        <button type="button" class="icon-btn" aria-label="Refresh MCP" title="Refresh MCP" data-icon="refresh" disabled={loading} onclick={refresh}><Icon name="refresh" size={14} /></button>
      {/if}
      {#if onBar('rules') && wsId}
        <button type="button" class={viewport.isPhone ? 'icon-btn' : 'btn small'} data-testid="mcp-rules-btn"
          aria-label="Policies" title="Allowlists and policies of every server" data-icon="listBullet" aria-pressed={rulesOpen} onclick={toggleRules}>
          {#if viewport.isPhone}<Icon name="listBullet" size={14} />{:else}Policies{/if}
        </button>
      {/if}
      {#if onBar('add-server')}
        <button
          class="btn primary add-server"
          aria-label="Add server"
          data-icon="plus"
          data-testid="mcp-add-server"
          disabled={!canAdd}
          title={!wsId ? NO_WORKSPACE : !auth.isRoot ? 'Only an Otto admin can add MCP servers' : 'Add server'}
          onclick={() => (addServerOpen = true)}
        >
          <Icon name="plus" size={13} />{#if !viewport.isPhone} Add server{/if}
        </button>
      {/if}
    {/snippet}
  </PageHeader>

  <!-- Access and Connections are list pane | content | Detail pane and fill the
       body; Requests is one scrolling column. -->
  <PageBody padded={false} fill={tab !== 'requests'}>
    {#key accessRevision}
      {#if view.tab === 'access' && view.part === 'profiles'}
        <LazyMount lazy={ProfilesTab} what="MCP profiles" props={{ refreshKey, onback: () => router.backTo('mcp/access') }} />
      {:else if tab === 'access' || (part === 'history' && inspection && 'tool' in inspection)}
        <div class="access" hidden={tab !== 'access'}>
          <LazyMount lazy={OttoServerHome} what="Otto’s tools" props={{ wsId, refreshKey, onaudit: (tool: string, rule: string, name: string) => inspect({tool, rule, name}) }} />
        </div>
      {/if}
      {#if part}
        <LazyMount lazy={RequestsTab} what="the requests" props={{
          wsId, refreshKey, part, inspection, onreturn: () => router.backTo(origin?.route ?? 'mcp/requests'),
          approvals, approvalsError, pendingTotal: pending, hasMore: approvalsHasMore,
          nextOffset: approvalsNextOffset, nextCursor: approvalsNextCursor,
          servers: scopedServers, serversLoaded: mcpUiState.loaded && serversWsId === wsId, serversError: loadError,
          onretry: () => { reloadApprovals(); void loadServers(false); }, ondecided: reloadApprovals,
        }} />
      {:else if view.tab === 'connections'}
        {#if removedNotice}
          <Notice title="Server removed" ondismiss={() => (removedNotice = false)}>The server you had open was removed elsewhere.</Notice>
        {/if}
        <LazyMount
          lazy={ServersTab}
          what="the connections"
          props={{
            wsId, servers: scopedServers, loading, loaded: mcpUiState.loaded && serversWsId === wsId, error: loadError,
            clients: view.clients, routeId: serverId, selectedServerId: mcpUiState.selectedServerId, open: view.open,
            rulesOpen, refreshKey, onToggleRules: toggleRules,
            onReload: () => loadServers(false), onPatch: patchServer,
            onInspect: (server: string, to: 'audit' | 'approvals') => inspect({server}, to),
            onClients: () => router.go('mcp/connections/clients'),
            onSelect: (id: string | null) => (id ? router.go('mcp/servers/' + id) : router.replace('mcp/servers')),
            onBack: () => router.backTo(view.tab === 'connections' && view.clients ? 'mcp/connections' : 'mcp/servers'),
          }}
        />
      {/if}
    {/key}
  </PageBody>
</div>

{#if addServerOpen && wsId && auth.isRoot}
  <LazyMount lazy={ServerForm} what="the MCP server form" quiet onerror={() => (addServerOpen = false)}
    props={{ wsId, onclose: () => (addServerOpen = false), onsaved: () => void loadServers() }} />
{/if}

{#snippet toSettings()}
  <button class="btn small ghost" aria-label="Back to Settings" title="Back to Settings" onclick={() => {
    settingsUi.restoreFocus = 'mcp-servers';
    router.backTo('settings/' + settingsUi.lastPage);
  }}><Icon name="chevronLeft" size={14} /> Settings</button>
{/snippet}

<style>
  .mcp-page {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
    font-variant-numeric: tabular-nums;
  }
  .add-server { flex: none; }
  .access {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-block-size: 0;
  }
  .access[hidden] { display: none; }
  /* Someone is waiting: the same pill as beside MCP in the sidebar. */
  .mcp-page :global([data-testid='mcp-nav-requests'] .otab-count) {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-inline-size: 18px;
    block-size: 18px;
    padding-inline: var(--sp-2);
    border-radius: 999px;
    background: var(--badge-needs-bg);
    color: var(--badge-needs-text);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
</style>
