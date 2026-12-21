<script lang="ts">
  import CustomizeViewButton from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs, type ViewCustomization } from '../../lib/stores/pagePrefs.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { onDestroy, tick, untrack } from 'svelte';
  import { settingsReturn as settingsUi } from '../../lib/stores/settingsReturn.svelte';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import { NO_WORKSPACE } from '../../lib/labels';
  import { plural } from '../../lib/plural';
  // MCP Control Plane. It opens on what needs a person (McpHome: waiting
  // approvals, else four sentences); Tools is Otto's own server and its
  // catalog; then Profiles, External servers and Activity (approvals history +
  // audit). Approvals are ONE event-fed list for the page (the badge and the
  // landing read it): `mcp_approval_changed` fires on every approval write —
  // created, decided, consumed, expiry sweep — so no poll runs while the event
  // socket is up; the fallback poll is visible-only and runs only while it is down.
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { router } from '../../lib/router.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { liveQuery } from '../../lib/live';
  import { loadErrorText } from '../../lib/loadError';
  import { initialSelection, rememberSelection } from '../../lib/lastSelection';
  import type { McpServerDetail } from '../../lib/api/types';
  import { mcpUiState } from './mcpUiState.svelte';
  import { mcpCpExtraApi } from './cp-api';
  import { pendingOf } from './mcpHome';
  import type { McpApproval, McpApprovalCursor } from '../../lib/api/types';
  import { EVENT_COMPLETE_SAFETY_MS } from '../../lib/live';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  // Profiles is its own section, behind a dynamic import so the editor and
  // tool-group tables don't ride on every MCP page open (bundle budget).
  const ProfilesTab = lazyComponent(() => import('./ProfilesTab.svelte'));
  // Load only the selected section. A direct visit to Audit or Tools
  // doesn't need the overview's inbox or approval detail components.
  const McpHome = lazyComponent(() => import('./McpHome.svelte'));
  const OttoServerHome = lazyComponent(() => import('./OttoServerHome.svelte'));
  const ServersTab = lazyComponent(() => import('./ServersTab.svelte'));
  const ApprovalsTab = lazyComponent(() => import('./ApprovalsTab.svelte'));
  const AuditTab = lazyComponent(() => import('./AuditTab.svelte'));

  const ServerForm = lazyComponent(() => import('./ServerForm.svelte'));

  const customization = {
    pageId: 'mcp',
    actions: [{ id: 'add-server', label: 'Add server' }, { id: 'rules', label: 'Rules' }, { id: 'refresh', label: 'Refresh' }],
    defaultActions: ['add-server', 'rules'],
    views: [
      { id: 'servers', label: 'External servers' }, { id: 'tools', label: 'Tools' },
      { id: 'approvals', label: 'Approvals' }, { id: 'audit', label: 'Audit' },
    ],
    fallbackView: 'home',
  } satisfies ViewCustomization;

  const SECTIONS = [
    { id: 'home', label: 'Overview' },
    { id: 'otto', label: 'Tools' },
    { id: 'profiles', label: 'Profiles' },
    { id: 'servers', label: 'External servers' },
    { id: 'approvals', label: 'Approvals' },
    { id: 'audit', label: 'Audit' },
    { id: 'activity', label: 'Activity' },
  ] as const;
  type Section = (typeof SECTIONS)[number]['id'];
  const section = $derived.by((): Section => {
    const id = router.parts[1] || untrack(() => pagePrefs.defaultView(customization.pageId, customization.fallbackView, customization.views));
    return id === 'tools' ? 'otto' : SECTIONS.find((item) => item.id === id)?.id ?? 'home';
  });

  const pinned = $derived(pagePrefs.pinnedActions(customization.pageId, customization.defaultActions));
  const wsId = $derived(ws.currentId);
  const canAdd = $derived(!!wsId && auth.isRoot);
  const rulesOpen = $derived(router.parts[1] === 'servers' && router.parts[2] === 'rules');
  let addServerOpen = $state(false);
  let refreshKey = $state(0);

  // The registry is shared by the external-server view and activity filters.
  let accessRevision = $state(0);
  let loadGeneration = 0;
  $effect(() => {
    void section;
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
      mcpUiState.expandedServerId = null;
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
    const changed = untrack(() => mcpUiState.syncWorkspace(id));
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
  let approvalsQuery: ReturnType<typeof liveQuery> | null = null;
  $effect(() => {
    const p = liveQuery({ run: () => loadApprovals(), on: ['mcp_approval_changed'], fallbackMs: 15_000, safetyMs: EVENT_COMPLETE_SAFETY_MS });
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
      if (open && serversWsId === wsId && !servers.some((s) => s.id === open)) removedNotice = true;
    },
  });

  function patchServer(updated: McpServerDetail): void {
    servers = servers.map((server) => (server.id === updated.id ? updated : server));
    mcpUiState.patchServer(updated);
  }

  onDestroy(() => { settingsUi.returnFromMcp = false; });
  type InspectionSource = { tool: string; rule: string; name: string } | { server: string };
  let inspection = $state<InspectionSource | null>(null);
  let body = $state<HTMLDivElement>();
  let restoreTop = 0;
  let origin: HTMLElement | null = null;
  function inspect(source: InspectionSource, view: 'audit' | 'approvals' = 'audit'): void {
    origin = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    restoreTop = body?.querySelector('.page-body')?.scrollTop ?? 0;
    inspection = source;
    go(view);
  }
  $effect(() => {
    void wsId;
    void accessRevision;
    inspection = null;
  });
  $effect(() => {
    const from = untrack(() => inspection);
    if (section === 'audit' || (section === 'approvals' && from && 'server' in from)) return;
    if (!from) return;
    inspection = null;
    if (section !== ('server' in from ? 'servers' : 'otto')) return;
    void tick().then(() => {
      const pane = body?.querySelector('.page-body');
      if (pane) pane.scrollTop = restoreTop;
      if (origin?.isConnected) origin.focus({ preventScroll: true });
    });
  });

  function go(id: Section): void {
    if (id !== section) router.go('mcp/' + id);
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

  const hasMore = $derived(!pinned.includes('refresh') || (!pinned.includes('add-server') && canAdd) || (!pinned.includes('rules') && !!wsId));
  function headerMenu(): MenuItem[] {
    return [
      ...(!pinned.includes('add-server') && canAdd ? [{ label: 'Add server', icon: 'plus', action: () => { addServerOpen = true; } }] : []),
      ...(!pinned.includes('rules') && wsId ? [{ label: 'Rules', icon: 'list', checked: rulesOpen, action: toggleRules }] : []),
      ...(!pinned.includes('refresh') ? [{ label: 'Refresh', icon: 'refresh', disabled: loading, action: refresh }] : []),
    ];
  }

  const sectionTabs = $derived<TabItem<Section>[]>(
    SECTIONS.filter((s) => s.id !== 'activity' || section === 'activity').map((s) => ({
      ...s,
      testid: `mcp-nav-${s.id}`,
      count: s.id === 'servers' && wsId && !loading && !loadError ? servers.length : s.id === 'home' && pending > 0 ? pending : undefined,
      title: s.id === 'home' && pending > 0 ? `${plural(pending, 'approval')} waiting for you` : undefined,
    })),
  );

  // ⌘K: the page's verbs.
  $effect(() =>
    registry.register('mcp', [
      { id: 'mcp.home', title: 'Show what waits on you in MCP', group: 'MCP', keywords: 'overview approvals pending summary', run: () => go('home') },
      { id: 'mcp.otto', title: 'Show Otto’s MCP tools', group: 'MCP', keywords: 'built-in gateway tools catalog expose attach sessions token', run: () => go('otto') },
      { id: 'mcp.profiles', title: 'Show MCP profiles', group: 'MCP', keywords: 'profile tool set subset database issues default session connection', run: () => go('profiles') },
      { id: 'mcp.servers', title: 'Show external MCP servers', group: 'MCP', keywords: 'governed servers tools discover allowlist policy', run: () => go('servers') },
      { id: 'mcp.activity', title: 'Show MCP approvals and audit', group: 'MCP', keywords: 'activity pending approve deny audit log', run: () => go('activity') },
      { id: 'mcp.refresh', title: 'Refresh MCP', group: 'MCP', keywords: 'reload servers approvals audit', run: refresh },
    ]),
  );
</script>

<div class="mcp-page" bind:this={body}>
  <PageHeader
    title="MCP Control Plane"
    more={hasMore ? headerMenu : undefined}
  >
    {#snippet leading()}
      {#if settingsUi.returnFromMcp}
        <button class="btn small ghost" aria-label="Back to Settings" title="Back to Settings" onclick={() => {
          settingsUi.restoreFocus = 'mcp-servers';
          router.backTo('settings/' + settingsUi.lastPage);
        }}><Icon name="chevronLeft" size={14} /> Settings</button>
      {/if}
    {/snippet}
    {#snippet titleContent()}MCP<span class:sr-only={viewport.isPhone || viewport.isTablet}>{' Control Plane'}</span>{/snippet}
    {#snippet badge()}
      {#if ws.current}
        <span class="workspace-badge">
          <Badge variant="outline" label={ws.current.name} title="Workspace: {ws.current.name}" />
        </span>
      {/if}
    {/snippet}
    {#snippet tabs()}
      <Tabs label="MCP sections" tabs={sectionTabs} value={section} onchange={(id) => go(id)} />
    {/snippet}
    {#snippet actions()}
      <CustomizeViewButton {...customization} />
      {#if pinned.includes('refresh')}
        <button type="button" class="icon-btn" aria-label="Refresh MCP" title="Refresh MCP" data-icon="refresh" disabled={loading} onclick={refresh}><Icon name="refresh" size={14} /></button>
      {/if}
      {#if pinned.includes('rules') && wsId}
        <button type="button" class={viewport.isPhone ? 'icon-btn' : 'btn small'} data-testid="mcp-rules-btn"
          aria-label="Rules" title="Rules" data-icon="listBullet" aria-pressed={rulesOpen} onclick={toggleRules}>
          {#if viewport.isPhone}<Icon name="listBullet" size={14} />{:else}Rules{/if}
        </button>
      {/if}
      {#if pinned.includes('add-server') && (canAdd || section === 'servers')}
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

  <!-- The Otto-server panel is a readable page and takes the shared body
       gutter; the server and activity sections are full-bleed lists whose own
       toolbars span the pane, so they manage their edges themselves. Home and
       Profiles fill the body: a list pane / Detail pane beside their content. -->
  <PageBody padded={section === 'otto'} fill={section === 'profiles' || section === 'home'}>
    {#key accessRevision}
      {#if section === 'otto' || (section === 'audit' && inspection && 'tool' in inspection)}
        <div hidden={section !== 'otto'}>
          <LazyMount lazy={OttoServerHome} what="Otto’s tools" props={{ wsId, refreshKey, onaudit: (tool: string, rule: string, name: string) => inspect({tool, rule, name}) }} />
        </div>
      {/if}
      {#if section === 'home'}
        <LazyMount lazy={McpHome} what="MCP overview" props={{
          wsId, refreshKey, approvals, approvalsError, pendingTotal: pending,
          servers: scopedServers, serversLoaded: mcpUiState.loaded && serversWsId === wsId,
          serversError: loadError, onretry: () => { reloadApprovals(); void loadServers(false); },
          ondecided: reloadApprovals,
        }} />
      {:else if section === 'profiles'}
        <LazyMount lazy={ProfilesTab} what="MCP profiles" props={{ refreshKey }} />
      {:else if section === 'servers'}
        {#if !wsId}
          <EmptyState
            variant="page"
            icon="plug"
            title={NO_WORKSPACE}
            body="MCP servers that run through Otto, and their tools, belong to a workspace."
          />
        {:else}
          {#if removedNotice}
            <Notice title="Server removed" ondismiss={() => (removedNotice = false)}>The server you had open was removed elsewhere.</Notice>
          {/if}
          <LazyMount
            lazy={ServersTab}
            what="the external servers"
            props={{
              wsId, servers: scopedServers, loading, error: loadError, selectedServerId: mcpUiState.selectedServerId,
              rulesOpen, showRulesButton: !pinned.includes('rules'), onToggleRules: toggleRules,
              onReload: () => loadServers(false), onPatch: patchServer,
              onInspect: (server: string, view: 'audit' | 'approvals') => inspect({server}, view),
              onSelect: (id: string | null) => (mcpUiState.selectedServerId = id),
            }}
          />
        {/if}
      {:else if section !== 'otto'}
        <div class="activity">
          {#if section !== 'audit'}
            <LazyMount lazy={ApprovalsTab} what="approvals" variant="panel" props={{
              server: inspection && 'server' in inspection ? inspection.server : undefined,
              servers: scopedServers, onback: () => router.backTo('mcp/servers'),
              pendingApprovals: approvals, pendingApprovalsError: approvalsError, pendingTotalCount: pending,
              pendingHasMore: approvalsHasMore, pendingNextOffset: approvalsNextOffset, pendingNextCursor: approvalsNextCursor,
              ondecided: reloadApprovals, refreshKey,
            }} />
          {/if}
          {#if section !== 'approvals'}
            <LazyMount lazy={AuditTab} what="the audit log" variant="panel" props={{
              servers: scopedServers, refreshKey,
              initialServer: inspection && 'server' in inspection ? inspection.server : undefined,
              initialTool: inspection && 'tool' in inspection ? inspection.tool : undefined,
              initialRule: inspection && 'rule' in inspection ? inspection.rule : undefined,
              initialRuleName: inspection && 'rule' in inspection ? inspection.name : undefined,
              onback: inspection ? () => router.backTo(inspection && 'server' in inspection ? 'mcp/servers' : 'mcp/otto') : undefined,
            }} />
          {/if}
        </div>
      {/if}
    {/key}
  </PageBody>
</div>

{#if addServerOpen && wsId && auth.isRoot}
  <LazyMount lazy={ServerForm} what="the MCP server form" quiet onerror={() => (addServerOpen = false)}
    props={{ wsId, onclose: () => (addServerOpen = false), onsaved: () => void loadServers() }} />
{/if}

<style>
  .mcp-page {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
    font-variant-numeric: tabular-nums;
  }
  .mcp-page :global(.page-header-bar) { --ph-h: 46px; background: var(--surface); }
  .mcp-page :global(.ph-title) { font-size: var(--fs-xl); font-weight: 600; }
  .add-server { flex: none; }
  .mcp-page :global(.otab.on) {
    background: var(--accent-soft);
    color: var(--accent-text);
    border-block-end-color: transparent;
    border-radius: var(--radius-s);
  }
  .workspace-badge {
    display: flex;
    max-inline-size: min(180px, 20vw);
  }
  .activity {
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
  }
  @media (max-width: 640px) {
    .workspace-badge {
      display: none;
    }
  }
</style>
