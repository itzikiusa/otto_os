<script lang="ts">
  import { plural } from '../../lib/plural';
  // The Connections tab: what connects to Otto (Clients) and what Otto's
  // agents connect to (the workspace's MCP servers), each on its own page. A
  // governed server's page has its health, tools, allowlist and policies; a
  // native one (the agent CLI launches it from `.mcp.json`) says it is not
  // governed and offers Edit / Remove, through the `/mcp-servers` routes. ⋯
  // switches a server's mode.
  import ResourceAccess from '../../lib/components/ResourceAccess.svelte';
  import { toastError } from '../../lib/toastError';
  import Modal from '../../lib/components/Modal.svelte';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { NO_WORKSPACE } from '../../lib/labels';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import SideSection from '../../lib/components/side/SideSection.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { mcpApi } from '../../lib/api/mcpConfig';
  import NativeServerForm from './NativeServerForm.svelte';
  import { isRemote, needsSignIn, RUNS_LABEL, serverRuns, switchBlocked, switchConfirm, type McpRunMode } from './runMode';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import type { McpServerDetail } from '../../lib/api/types';
  import ClientsPane from './ClientsPane.svelte';
  import RulesDrawer from './RulesDrawer.svelte';
  import ServerForm from './ServerForm.svelte';
  import ServerPage from './ServerPage.svelte';
  import { signIn, signOut } from './mcpOAuth';
  import AvailableIn from './AvailableIn.svelte';
  import { homeMember as isHomeMember, scopeBadge, scopeBody, scopeConfirm, scopeMode, scopeOf, widens, type Scope, type ScopeMode } from './serverScope';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { onDestroy } from 'svelte';

  interface Props {
    wsId: string | null;
    servers: McpServerDetail[];
    loading: boolean;
    /** The list was read at least once: an unknown id is then really unknown. */
    loaded: boolean;
    /** Last list-load failure (human text) — inline with Retry, never "no servers". */
    error?: string | null;
    /** The Clients page is open, not a server's. */
    clients: boolean;
    /** The server the link names; without one, the last one opened. */
    routeId?: string | null;
    selectedServerId: string | null;
    /** Phone: a page is open (the list is its Back). */
    open: boolean;
    rulesOpen: boolean;
    refreshKey?: number;
    onToggleRules: () => void;
    onReload: () => Promise<void> | void;
    onPatch: (s: McpServerDetail) => void;
    onInspect?: (id: string, view: 'audit' | 'approvals') => void;
    onClients: () => void;
    /** Open a server's page; null = back to the list, on whatever is left. */
    onSelect: (id: string | null) => void;
    onBack: () => void;
  }
  let {
    wsId, servers, loading, loaded, error = null, clients, routeId = null, selectedServerId, open, rulesOpen, refreshKey = 0,
    onToggleRules, onReload, onPatch, onInspect, onClients, onSelect, onBack,
  }: Props = $props();
  const current = $derived(clients ? null : (servers.find((s) => s.id === (routeId ?? selectedServerId)) ?? null));

  let accessId = $state<string | null>(null);
  const can = (id: string, op: string) => resourceAccess.can('mcp_server',id,op,'mcp','admin');
  // A server shared from another workspace keeps its settings there: only
  // that workspace's members change it (the daemon's `require_reach`).
  const wsName = (id: string) => ws.workspaceById.get(id)?.name ?? 'another workspace';
  const homeMember = (s: McpServerDetail) => isHomeMember(s, wsId ?? '', auth.isRoot, ws.workspaces);
  const configurable = (s: McpServerDetail) => homeMember(s) && can(s.id, 'configure');
  const noConfigure = (s: McpServerDetail) => (homeMember(s) ? NO_CONFIGURE : `Shared from ${wsName(s.workspace_id)}: only its members can change it`);
  const loadedAccessIds = new Set<string>();
  $effect(() => {
    for (const server of servers) {
      if (loadedAccessIds.has(server.id)) continue;
      loadedAccessIds.add(server.id);
      void resourceAccess.load('mcp_server', server.id);
    }
  });
  let editing = $state<McpServerDetail | null>(null);
  let editingGoverned = $state<McpServerDetail | null>(null);
  $effect(() => {
    void wsId;
    editing = null;
    editingGoverned = null;
    scoping = null;
    accessId = null;
  });
  let serverQuery = $state('');
  /** Per-server discovery revision passed to an open ToolsTab so clicking Discover refreshes it (Codex UX #126). */
  let toolsRev = $state<Record<string, number>>({});
  /** Per-server in-flight action so the right buttons spin without blocking others. */
  let busy = $state<Record<string, string>>({});

  const filteredServers = $derived.by(() => {
    const q = serverQuery.trim().toLowerCase();
    if (!q) return servers;
    return servers.filter(
      (s) =>
        s.name.toLowerCase().includes(q) ||
        (s.description?.toLowerCase().includes(q) ?? false) ||
        s.transport.toLowerCase().includes(q) ||
        (s.url?.toLowerCase().includes(q) ?? false) ||
        (s.command?.toLowerCase().includes(q) ?? false),
    );
  });
  const unhealthy = $derived(servers.filter((s) => s.enabled && serverRuns(s) === 'governed' && s.health_status === 'unhealthy').length);
  const count = $derived(loading || error ? '' : serverQuery.trim() ? `${filteredServers.length} of ${servers.length}` : plural(servers.length, 'server'));
  /** The row's second line: how it runs and what it brings. */
  const rowMeta = (s: McpServerDetail): string =>
    serverRuns(s) === 'native' ? `${RUNS_LABEL.native} · ${s.transport}` : `${RUNS_LABEL.governed} · ${plural(s.tools_count, 'tool')}`;
  /** What needs a look, in a word; nothing when it works. */
  const rowState = (s: McpServerDetail): string =>
    !s.enabled ? 'Off' : serverRuns(s) === 'native' ? '' : needsSignIn(s) ? 'Sign in' : s.health_status === 'unhealthy' ? 'Unhealthy' : '';

  function bumpToolsRev(id: string): void {
    toolsRev = { ...toolsRev, [id]: (toolsRev[id] ?? 0) + 1 };
  }

  function setBusy(id: string, what: string | null): void {
    if (what) busy = { ...busy, [id]: what };
    else {
      const n = { ...busy };
      delete n[id];
      busy = n;
    }
  }

  async function discover(s: McpServerDetail): Promise<void> {
    setBusy(s.id, 'discover');
    try {
      const tools = await mcpCpApi.cpDiscover(s.id);
      toasts.success('Discovered tools', `${plural(tools.length, 'tool')} from ${s.name}`);
      bumpToolsRev(s.id);
      await onReload();
    } catch (e) {
      toastError('Couldn’t discover tools', e);
    } finally {
      setBusy(s.id, null);
    }
  }

  async function health(s: McpServerDetail): Promise<void> {
    setBusy(s.id, 'health');
    try {
      const updated = await mcpCpApi.cpHealth(s.id);
      onPatch(updated);
      if (updated.health_status === 'healthy') {
        toasts.success('Healthy', `${s.name} · ${updated.health_latency_ms ?? '?'}ms`);
      } else {
        toasts.warn('Unhealthy', updated.health_error ?? s.name);
      }
    } catch (e) {
      toastError('Couldn’t check the server', e);
    } finally {
      setBusy(s.id, null);
    }
  }

  async function toggleEnabled(s: McpServerDetail): Promise<void> {
    setBusy(s.id, 'toggle');
    try {
      // Native: the `/mcp-servers` route, which also sweeps the launcher env
      // files holding a disabled server's resolved secrets.
      if (serverRuns(s) === 'native') {
        await mcpApi.update(s.id, { enabled: !s.enabled });
        onPatch({ ...s, enabled: !s.enabled });
        return;
      }
      const updated = await mcpCpApi.cpUpdate(s.id, { enabled: !s.enabled });
      onPatch(updated);
    } catch (e) {
      toastError('Couldn’t update server', e);
    } finally {
      setBusy(s.id, null);
    }
  }

  async function remove(s: McpServerDetail): Promise<void> {
    if (busy[s.id] || (typeof gone !== 'undefined' && gone.signal.aborted)) return;
    const native = serverRuns(s) === 'native';
    const what = native
      ? `Remove MCP server “${s.name}”? It stops being written to this workspace’s .mcp.json for new sessions${s.secret_env_keys.length ? ', and its secret values are removed from the Keychain' : ''}.`
      : `Delete MCP server "${s.name}"? Its discovered tools and allowlist entries are deleted too.`;
    const ok = await confirmer.ask(what, {
      title: 'Delete server',
      confirmLabel: 'Delete',
      danger: true,
    });
    if (!ok || busy[s.id] || (typeof gone !== 'undefined' && gone.signal.aborted)) return;
    setBusy(s.id, 'delete');
    try {
      await (native ? mcpApi.remove(s.id) : mcpCpApi.cpDelete(s.id));
      if (typeof gone !== 'undefined' && gone.signal.aborted) return;
      toasts.success('Server deleted', s.name);
      if (routeId === s.id) onSelect(null);
      await onReload();
    } catch (e) {
      if (!(typeof gone !== 'undefined' && gone.signal.aborted)) toastError('Couldn’t delete the server', e);
    } finally {
      setBusy(s.id, null);
    }
  }

  /** Native ⇄ governed, behind a confirm that says exactly what changes. */
  async function switchMode(s: McpServerDetail, to: McpRunMode): Promise<void> {
    if (busy[s.id] || (typeof gone !== 'undefined' && gone.signal.aborted)) return;
    const c = switchConfirm(s.name, to);
    if (!(await confirmer.ask(c.message, { title: c.title, confirmLabel: c.confirmLabel }))) return;
    if (busy[s.id] || (typeof gone !== 'undefined' && gone.signal.aborted)) return;
    setBusy(s.id, 'runs');
    try {
      const updated = await mcpCpApi.cpUpdate(s.id, { runs: to });
      if (typeof gone !== 'undefined' && gone.signal.aborted) return;
      onPatch(updated);
      toasts.success(to === 'governed' ? `${s.name} is now governed` : `${s.name} now runs natively`, 'Applies to agent sessions started from now on.');
      // A governed server's tools come from discovery; best effort, the row's
      // Discover button retries.
      if (to === 'governed') {
        await mcpCpApi.cpDiscover(s.id).then(
          () => {
            if (typeof gone !== 'undefined' && gone.signal.aborted) return;
            bumpToolsRev(s.id);
            return onReload();
          },
          () => undefined,
        );
      }
    } catch (e) {
      if (!(typeof gone !== 'undefined' && gone.signal.aborted)) toastError('Couldn’t change how the server runs', e);
    } finally {
      setBusy(s.id, null);
    }
  }

  /** Tooltip for a greyed-out row action — never a disabled button with no reason. */
  const NO_CONFIGURE = 'You need configure access to this server';

  function rowMenu(s: McpServerDetail): MenuItem[] {
    const working = !!busy[s.id];
    const configure = configurable(s);
    const to: McpRunMode = serverRuns(s) === 'native' ? 'governed' : 'native';
    const blocked = !auth.isRoot ? 'Only the owner can change how a server runs' : switchBlocked(s, to);
    const items: MenuItem[] = serverRuns(s) === 'native'
      ? [{ label: 'Edit…', icon: 'edit', disabled: !configure, action: () => (editing = s) }]
      : [
          { label: 'Edit…', icon: 'edit', disabled: !configure, action: () => (editingGoverned = s) },
          { label: busy[s.id] === 'health' ? 'Checking health…' : 'Check health', icon: 'radar', disabled: !configure, action: () => void health(s) },
          { label: 'Discover tools', icon: 'refresh', disabled: !configure || working, title: configure ? undefined : noConfigure(s), action: () => void discover(s) },
          ...(current?.id === s.id ? [] : [{ label: 'View tools', icon: 'eye', action: () => onSelect(s.id) }]),
        ];
    if (onInspect && serverRuns(s) !== 'native') items.push(
      { label: 'View approvals', icon: 'check', action: () => onInspect?.(s.id, 'approvals') },
      { label: 'View audit history', icon: 'listBullet', action: () => onInspect?.(s.id, 'audit') },
    );
    if (serverRuns(s) !== 'native' && isRemote(s)) {
      items.push({ label: 'Sign in…', icon: 'key', disabled: !configure, action: () => void oauth(s, signIn) }, { label: 'Sign out…', icon: 'key', disabled: !configure, action: () => void oauth(s, signOut) });
    }
    items.push({
      label: to === 'governed' ? 'Run through Otto…' : 'Run directly…',
      icon: 'server',
      disabled: !configure || blocked != null,
      title: blocked ?? undefined,
      action: () => void switchMode(s, to),
    });
    items.push({
      label: 'Available in…',
      icon: 'share',
      disabled: !auth.isRoot || !homeMember(s),
      title: !auth.isRoot ? 'Only the owner can change where a server is available' : homeMember(s) ? undefined : noConfigure(s),
      action: () => {
        scopeDraft = scopeOf(s);
        scopeDraftMode = scopeMode(scopeDraft);
        scoping = s;
      },
    });
    if (auth.isRoot || (homeMember(s) && can(s.id, 'manage_access'))) items.push({ label: 'Manage access…', icon: 'key', action: () => (accessId = s.id) });
    items.push({ separator: true }, { label: 'Delete…', icon: 'trash', danger: true, disabled: !configure, action: () => void remove(s) });
    // One action at a time per server: the rest wait for it.
    return working ? items.map((i) => ('separator' in i ? i : { ...i, disabled: true })) : items;
  }

  // Leaving the tab ends a sign-in's status poll (no late toast elsewhere).
  const gone = new AbortController();
  onDestroy(() => gone.abort());
  async function oauth(s: McpServerDetail, run: (s: McpServerDetail, signal: AbortSignal) => Promise<boolean>): Promise<void> {
    setBusy(s.id, 'oauth');
    try {
      if (await run(s, gone.signal)) await onReload();
    } finally {
      setBusy(s.id, null);
    }
  }

  let scoping = $state<McpServerDetail | null>(null);
  let scopeDraft = $state<Scope>({ all: false, shared: [] });
  let scopeDraftMode = $state<ScopeMode>('this');
  /** Save where `scoping` is available; a wider scope confirms first. */
  async function saveScope(): Promise<void> {
    const s = scoping;
    if (!s || busy[s.id] || (typeof gone !== 'undefined' && gone.signal.aborted)) return;
    const draftSnap: Scope = { all: scopeDraft.all, shared: [...scopeDraft.shared] };
    if (widens(scopeOf(s), draftSnap)) {
      const c = scopeConfirm(s.name, draftSnap, wsName);
      if (!(await confirmer.ask(c.message, { title: c.title, confirmLabel: c.confirmLabel }))) return;
      if (busy[s.id] || (typeof gone !== 'undefined' && gone.signal.aborted) || scoping?.id !== s.id) return;
    }
    setBusy(s.id, 'scope');
    try {
      await mcpCpApi.cpUpdate(s.id, scopeBody(draftSnap));
      if (typeof gone !== 'undefined' && gone.signal.aborted) return;
      scoping = null;
      toasts.success('Availability saved', s.name);
      await onReload();
    } catch (e) {
      if (!(typeof gone !== 'undefined' && gone.signal.aborted)) toastError('Couldn’t change where the server is available', e);
    } finally {
      setBusy(s.id, null);
    }
  }
</script>

{#snippet filterBox()}
  <input type="search" dir="auto" class="input server-filter" bind:value={serverQuery} placeholder="Filter servers…" aria-label="Filter servers" />
{/snippet}

<ListDetail module="mcp" pane="connections" name="Connections" title={clients ? 'Clients' : current?.name} defaultWidth={260} {open} onback={onBack} testid="mcp-connections">
  {#snippet list()}
    <ListPane searchRow={servers.length > 0 ? filterBox : undefined}>
      <SideSection title="Clients" foldable={false}>
        <SideRow title="Connect a client" icon="plug" meta="Setup, tokens, network access" selected={clients} testid="mcp-clients-row" onclick={onClients} />
      </SideSection>
      <SideSection title={ws.current ? `Servers in ${ws.current.name}` : 'Servers'} count={wsId && !loading && !error ? servers.length : null} foldable={false} testid="mcp-servers-section">
        <span class="sr-only" aria-live="polite">{count}</span>
        {#if unhealthy > 0}<p class="note unhealthy" data-testid="mcp-servers-unhealthy">{unhealthy} unhealthy</p>{/if}
        {#if !wsId}
          <p class="note">{NO_WORKSPACE}</p>
        {:else if error && !clients && servers.length === 0}
          <!-- The page beside it says why, with the one Retry. -->
        {:else if error}
          <LoadState what="MCP servers" variant="compact" {loading} {error} empty onretry={() => void onReload()} />
        {:else if loading && servers.length === 0}
          <LoadState what="MCP servers" variant="compact" loading empty rows={3} />
        {:else if servers.length === 0}
          <p class="note">None yet</p>
        {:else if filteredServers.length === 0}
          <p class="note">No servers match “{serverQuery}”</p>
        {/if}
        {#each filteredServers as s (s.id)}
          <div data-testid="mcp-server-row" data-runs={serverRuns(s)} data-selected={current?.id === s.id ? 'true' : undefined}>
            <SideRow title={s.name} icon="server" meta={rowMeta(s)} selected={current?.id === s.id} tip={s.description || undefined} menu={() => rowMenu(s)} onclick={() => onSelect(s.id)}>
              {#snippet trailing()}{#if rowState(s)}<span class:warn={s.enabled}>{rowState(s)}</span>{/if}{/snippet}
            </SideRow>
          </div>
        {/each}
      </SideSection>
    </ListPane>
  {/snippet}

  <div class="page" data-mcp-scroll>
    {#if clients}
      <ClientsPane {refreshKey} />
    {:else if !wsId}
      <EmptyState variant="page" icon="plug" title={NO_WORKSPACE} body="MCP servers that run through Otto, and their tools, belong to a workspace." />
    {:else}
      {#if error && servers.length === 0}
        <LoadState what="MCP servers" {loading} {error} empty onretry={() => void onReload()} />
      {:else if loading && servers.length === 0}
        <LoadState what="MCP servers" loading empty rows={3} />
      {:else if servers.length === 0}
        <EmptyState
          variant="page"
          icon="server"
          title="No external servers yet"
          body="Add an MCP server for this workspace’s agents: governed through Otto’s gateway (policies, approvals, audit) or native (the agent CLI launches it). Otto’s own tools live under Access."
        />
      {:else if current}
        {@const s = current}
        {#key s.id}
          <ServerPage
            {wsId}
            server={s}
            {servers}
            busy={busy[s.id]}
            editable={configurable(s)}
            blocked={noConfigure(s)}
            scope={scopeBadge(s, wsId, wsName)}
            revision={toolsRev[s.id] ?? 0}
            menu={() => rowMenu(s)}
            ontoggle={() => void toggleEnabled(s)}
            ondiscover={() => void discover(s)}
            onedit={() => (serverRuns(s) === 'native' ? (editing = s) : (editingGoverned = s))}
            onsignin={() => void oauth(s, signIn)}
            onrules={() => bumpToolsRev(s.id)}
            ondiscovered={() => void onReload()}
          />
        {/key}
      {:else if routeId && loaded}
        <EmptyState variant="page" icon="server" title="This server isn’t in this workspace" body="It was removed, or it belongs to another workspace." actionLabel="Show the servers here" actionKind="secondary" onaction={() => onSelect(null)} />
      {/if}
    {/if}
  </div>

  {#snippet detail()}
    {#if rulesOpen && wsId}<RulesDrawer {wsId} {servers} onClose={onToggleRules} />{/if}
  {/snippet}
</ListDetail>

{#if accessId}<Modal title="MCP server access" width={820} onclose={() => accessId=null}><ResourceAccess kind="mcp_server" resourceId={accessId} /></Modal>{/if}

{#if scoping}
  <Modal title={`Where “${scoping.name}” is available`} width={460} onclose={() => (scoping = null)}>
    {@const native = serverRuns(scoping) === 'native'}
    <AvailableIn home={scoping.workspace_id} bind:scope={scopeDraft} bind:mode={scopeDraftMode} {native} disabled={busy[scoping.id] === 'scope'} />
    {#snippet footer()}
      <button class="btn" onclick={() => (scoping = null)}>Cancel</button>
      {#if serverRuns(scoping!) === 'native'}
        <button class="btn primary" onclick={() => { const s = scoping!; scoping = null; void switchMode(s, 'governed'); }}>Run through Otto…</button>
      {:else}
        <button
          class="btn primary"
          data-testid="mcp-scope-save"
          disabled={busy[scoping!.id] === 'scope' || (scopeDraftMode === 'selected' && scopeDraft.shared.length === 0)}
          onclick={() => void saveScope()}>Save</button
        >
      {/if}
    {/snippet}
  </Modal>
{/if}

{#if editing}
  <NativeServerForm server={editing} onclose={() => (editing = null)} onsaved={() => void onReload()} />
{/if}

{#if editingGoverned && wsId}
  <ServerForm {wsId} server={editingGoverned} onclose={() => (editingGoverned = null)} onsaved={() => void onReload()} />
{/if}

<style>
  .page {
    flex: 1;
    min-inline-size: 0;
    min-block-size: 0;
    overflow-y: auto;
    font-variant-numeric: tabular-nums;
  }
  .server-filter {
    inline-size: 100%;
    min-inline-size: 0;
  }
  .note {
    margin: 0;
    padding: var(--sp-3) var(--sp-6);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .note.unhealthy,
  .warn {
    color: var(--warning);
  }
  .sr-only {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
</style>
