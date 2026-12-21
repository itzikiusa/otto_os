<script lang="ts">
  import { plural } from '../../lib/plural';
  // Every MCP server of the workspace, in one list. Each row says how it RUNS
  // (runMode.ts): governed rows show transport, health, tools, injection risk
  // and Discover / Health / Delete; native rows (the agent CLI launches them
  // from `.mcp.json`) carry a "Not governed" badge and Edit / Remove, through
  // the `/mcp-servers` routes Settings used. ⋯ switches a server's mode.
  import ResourceAccess from '../../lib/components/ResourceAccess.svelte';
  import { toastError } from '../../lib/toastError';
  import Modal from '../../lib/components/Modal.svelte';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { mcpApi, mcpCpApi } from '../../lib/api/mcp';
  import NativeServerForm from './NativeServerForm.svelte';
  import { isRemote, needsSignIn, NOT_GOVERNED_NOTE, RUNS_LABEL, serverRuns, switchBlocked, switchConfirm, type McpRunMode } from './runMode';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import type { McpServerDetail } from '../../lib/api/types';
  import Switch from '../../lib/components/Switch.svelte';
  import { mcpUiState } from './mcpUiState.svelte';
  import McpPill from './McpPill.svelte';
  import RulesDrawer from './RulesDrawer.svelte';
  import CatalogOpsPanel from './CatalogOpsPanel.svelte';
  import ServerForm from './ServerForm.svelte';
  import ToolsTab from './ToolsTab.svelte';
  import { signIn, signOut } from './mcpOAuth';
  import AvailableIn from './AvailableIn.svelte';
  import { homeMember as isHomeMember, scopeBadge, scopeBody, scopeConfirm, scopeMode, scopeOf, widens, type Scope, type ScopeMode } from './serverScope';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { onDestroy } from 'svelte';

  interface Props {
    wsId: string;
    servers: McpServerDetail[];
    loading: boolean;
    /** Last list-load failure (human text) — inline with Retry, never "no servers". */
    error?: string | null;
    selectedServerId: string | null;
    rulesOpen: boolean;
    showRulesButton: boolean;
    onToggleRules: () => void;
    onReload: () => Promise<void> | void;
    onPatch: (s: McpServerDetail) => void;
    onInspect?: (id: string, view: 'audit' | 'approvals') => void;
    onSelect: (id: string) => void;
  }
  let { wsId, servers, loading, error = null, selectedServerId, rulesOpen, showRulesButton, onToggleRules, onReload, onPatch, onSelect, onInspect }: Props = $props();

  let accessId = $state<string | null>(null);
  let selfOnly = $state(false);
  const can = (id: string, op: string) => resourceAccess.can('mcp_server',id,op,'mcp','admin');
  // A server shared from another workspace keeps its settings there: only
  // that workspace's members change it (the daemon's `require_reach`).
  const wsName = (id: string) => ws.workspaceById.get(id)?.name ?? 'another workspace';
  const homeMember = (s: McpServerDetail) => isHomeMember(s, wsId, auth.isRoot, ws.workspaces);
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
  const expandedId = $derived(mcpUiState.expandedServerId);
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

  function rowMenu(e: MouseEvent, s: McpServerDetail): void {
    onSelect(s.id);
    const configure = configurable(s);
    const to: McpRunMode = serverRuns(s) === 'native' ? 'governed' : 'native';
    const blocked = !auth.isRoot ? 'Only the owner can change how a server runs' : switchBlocked(s, to);
    const items: MenuItem[] = serverRuns(s) === 'native'
      ? [{ label: 'Edit…', icon: 'edit', disabled: !configure, action: () => (editing = s) }]
      : [
          { label: 'Edit…', icon: 'edit', disabled: !configure, action: () => (editingGoverned = s) },
          { label: busy[s.id] === 'health' ? 'Checking health…' : 'Check health', icon: 'radar', disabled: !configure, action: () => void health(s) },
          { label: expandedId === s.id ? 'Hide tools' : 'View tools', icon: 'eye', action: () => toggleExpanded(s.id) },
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
    const manage = auth.isRoot || (homeMember(s) && can(s.id, 'manage_access'));
    items.push({ label: manage ? 'Manage access…' : 'My access…', icon: 'key', action: () => { selfOnly = !manage; accessId = s.id; } });
    items.push({ separator: true }, { label: 'Delete…', icon: 'trash', danger: true, disabled: !configure, action: () => void remove(s) });
    ctxMenu.show(e, items);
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

  function toggleExpanded(id: string): void {
    onSelect(id);
    mcpUiState.expandedServerId = mcpUiState.expandedServerId === id ? null : id;
  }
</script>

<!-- The registry | Rules (the Detail pane), one row. -->
<div class="srv-row">
<div class="servers">
  <div class="bar">
    <span class="num count">{count}</span>
    {#if unhealthy > 0}<span class="unhealthy"><Icon name="warning" size={13} /> {unhealthy} unhealthy</span>{/if}
    <span class="sr-only" aria-live="polite">{count}</span>
    {#if servers.length > 0}
      <input
        type="search"
        dir="auto"
        class="input server-filter"
        bind:value={serverQuery}
        placeholder="Filter servers…"
        aria-label="Filter servers"
      />
    {/if}
    {#if showRulesButton}
      <button type="button" class="btn small" data-testid="mcp-rules-btn" aria-pressed={rulesOpen} onclick={onToggleRules}>Rules</button>
    {/if}
  </div>

  {#if servers.length > 0}
    <CatalogOpsPanel {wsId} {servers} />
  {/if}

  {#if error}
    <!-- Inline error (nothing loaded) or a stale bar over the last good list. -->
    <LoadState what="MCP servers" {loading} {error} empty={servers.length === 0} onretry={() => void onReload()} />
  {/if}
  {#if error && servers.length === 0}
    <!-- rendered above -->
  {:else if loading && servers.length === 0}
    <LoadState what="MCP servers" loading empty rows={3} />
  {:else if servers.length === 0}
    <EmptyState
      icon="server"
      title="No external servers yet"
      body="Add an MCP server for this workspace’s agents: governed through Otto’s gateway (policies, approvals, audit) or native (the agent CLI launches it). Otto’s own tools live under Tools."
    />
  {:else if filteredServers.length === 0}
    <EmptyState variant="panel" icon="search" title={`No servers match “${serverQuery}”`} />
  {:else}
    <div class="grid">
      <div class="thead">
        <span>Name</span>
        <span>Transport</span>
        <span>Health</span>
        <span class="num">Tools</span>
        <span>Injection</span>
        <span>Enabled</span>
        <span class="actions-h"><span class="sr-only">Actions</span></span>
      </div>
      {#each filteredServers as s (s.id)}
        {@const endpoint = s.transport === 'stdio' ? `${s.command} ${s.args.join(' ')}`.trim() : (s.url ?? '')}
        {@const native = serverRuns(s) === 'native'}
        {@const isSelected = selectedServerId === s.id}
        <div class="srow" class:selected={isSelected} data-selected={isSelected ? 'true' : undefined} data-testid="mcp-server-row" data-runs={serverRuns(s)}>
          <div class="name-cell">
          {#if native}
            <button
              class="name"
              aria-current={isSelected ? 'true' : undefined}
              disabled={!configurable(s)}
              onclick={() => {
                onSelect(s.id);
                editing = s;
              }}
              title={configurable(s) ? `Edit ${s.name}` : noConfigure(s)}
            >
              <span class="nm">{s.name}</span>
              <span class="endpoint mono" title={endpoint}>{endpoint}</span>
            </button>
          {:else}
          <button
            class="name"
            aria-current={isSelected ? 'true' : undefined}
            onclick={() => toggleExpanded(s.id)}
            title={expandedId === s.id ? 'Hide tools' : 'View tools'}
            aria-expanded={expandedId === s.id}
          >
            <span class="nm">{s.name}</span>
            {#if s.has_secret}<Icon name="key" size={12} />{/if}
            {#if s.description}<span class="desc" title={s.description}>{s.description}</span>{/if}
            <span class="endpoint mono" title={endpoint}>{endpoint}</span>
          </button>
          {/if}
            <span class="runs" data-testid="mcp-server-runs-badge">
              <span class="runs-mode">Runs: {RUNS_LABEL[serverRuns(s)]}</span>
              {#if scopeBadge(s, wsId, wsName)}<span class="scope" data-testid="mcp-server-scope">{scopeBadge(s, wsId, wsName)}</span>{/if}
              {#if native}
                <span class="ungoverned" title={NOT_GOVERNED_NOTE}>No policy or audit</span>
                <span class="runs-note">{NOT_GOVERNED_NOTE}</span>
              {/if}
            </span>
          </div>
          <span class="cell" data-label="Transport"><span class="transport">{s.transport}</span></span>
          {#if native}
            <!-- Otto never connects to a native server: nothing to probe or list. -->
            <span class="cell dim" data-label="Health" title="The agent CLI runs it; Otto doesn’t connect to it">—</span>
            <span class="cell num dim" data-label="Tools">—</span>
            <span class="cell dim" data-label="Injection">—</span>
          {:else}
          <span class="cell" data-label="Health">
            {#if needsSignIn(s)}
              <span class="needs">Needs sign-in</span>
              <button class="btn small" data-testid="mcp-server-sign-in" disabled={!!busy[s.id] || !configurable(s)} title={configurable(s) ? `Sign in to ${s.name}` : noConfigure(s)} onclick={() => void oauth(s, signIn)}>{busy[s.id] === 'oauth' ? 'Signing in…' : 'Sign in'}</button>
            {:else}
            <McpPill kind="health" value={s.health_status} small />
            {/if}
            {#if s.health_latency_ms != null && s.health_status === 'healthy'}<span class="lat">{s.health_latency_ms}ms</span>{/if}
          </span>
          <span class="cell num" data-label="Tools">{s.tools_count}</span>
          <span class="cell" data-label="Injection"><McpPill kind="injection" value={s.injection_risk} small /></span>
          {/if}
          <span class="cell" data-label="Enabled">
            <Switch
              checked={s.enabled}
              disabled={busy[s.id] === 'toggle' || !configurable(s)}
              onchange={() => void toggleEnabled(s)}
              label={`Enable ${s.name}`}
              title={!configurable(s) ? noConfigure(s) : native ? (s.enabled ? 'Written to .mcp.json for new sessions — click to stop' : 'Not written to .mcp.json — click to enable') : s.enabled ? 'Enabled — click to disable' : 'Disabled — click to enable'}
            />
          </span>
          <span class="cell actions">
            {#if native}
              <button class="btn small" disabled={!!busy[s.id] || !configurable(s)} title={configurable(s) ? `Edit ${s.name}` : noConfigure(s)} onclick={() => { onSelect(s.id); editing = s; }}>Edit</button>
            {:else}
            <button class="btn small" disabled={!!busy[s.id] || !configurable(s)} title={configurable(s) ? 'Fetch the tool list from this server' : noConfigure(s)} onclick={() => { onSelect(s.id); void discover(s); }}>
              {busy[s.id] === 'discover' ? 'Discovering…' : 'Discover'}
            </button>
            {/if}
            <button
              class="icon-btn"
              aria-label={`More actions for ${s.name}`}
              title={`More actions for ${s.name}`}
              disabled={!!busy[s.id]}
              onclick={(e) => rowMenu(e, s)}
            >
              <Icon name="more" size={14} />
            </button>
          </span>
          {#if expandedId === s.id && !native}
            <div class="row-body" data-testid="mcp-server-tools">
              <ToolsTab
                {wsId}
                {servers}
                selectedServerId={s.id}
                revision={toolsRev[s.id] ?? 0}
                onSelect={() => {}}
                embedded
                ondiscovered={() => void onReload()}
              />
            </div>
          {/if}
        </div>
      {/each}
    </div>
  {/if}
</div>
{#if rulesOpen}
  <RulesDrawer {wsId} {servers} onClose={onToggleRules} />
{/if}
</div>

{#if accessId}<Modal title="MCP server access" width={820} onclose={() => accessId=null}><ResourceAccess kind="mcp_server" resourceId={accessId} {selfOnly} /></Modal>{/if}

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

{#if editingGoverned}
  <ServerForm {wsId} server={editingGoverned} onclose={() => (editingGoverned = null)} onsaved={() => void onReload()} />
{/if}

<style>
  .srv-row {
    display: flex;
    height: 100%;
    min-height: 0;
    font-variant-numeric: tabular-nums;
  }
  .servers {
    flex: 1;
    container-type: inline-size;
    min-width: 0;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    padding: var(--sp-4) var(--sp-6);
    flex-wrap: wrap;
    background: var(--surface);
    border-block-end: 1px solid var(--separator);
  }
  .count { font-size: var(--fs-m); font-weight: 600; }
  .unhealthy { display: inline-flex; align-items: center; gap: var(--sp-2); color: var(--warning); }
  .server-filter {
    inline-size: 180px;
    min-inline-size: 0;
  }
  .grid {
    flex: 1;
    overflow: auto;
    min-height: 0;
  }
  .thead,
  .srow {
    display: grid;
    grid-template-columns: minmax(160px, 1fr) 70px 112px 42px 76px 58px 108px;
    align-items: center;
    gap: 8px;
    padding: 8px 14px;
  }
  .thead {
    position: sticky;
    top: 0;
    background: var(--surface);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-xs);
    letter-spacing: 0.06em;
    text-transform: uppercase;
    font-weight: 600;
    color: var(--text-dim);
    z-index: 1;
  }
  .srow {
    border-block-end: 1px solid var(--separator);
  }
  .srow:hover {
    background: var(--hover);
  }
  .srow.selected {
    background: var(--accent-soft);
  }
  .srow.selected .nm { color: var(--accent-text); }
  .srow.selected:hover {
    background: var(--accent-soft-strong);
  }
  .num {
    text-align: end;
  }
  .name {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    border: none;
    background: transparent;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    padding: 0;
    min-width: 0;
    width: 100%;
  }
  .name-cell {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .name:disabled {
    cursor: default;
  }
  .runs {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ungoverned {
    padding: 1px 6px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--text);
    font-weight: 600;
  }
  .scope {
    padding: 1px 6px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    color: var(--text);
  }
  .runs-note {
    flex-basis: 100%;
    min-width: 0;
  }
  .dim {
    color: var(--text-dim);
  }
  .name .nm {
    font-weight: 600;
    font-size: var(--fs-m);
  }
  .name:hover .nm {
    color: var(--accent-text);
  }
  .desc {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }
  .endpoint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    opacity: 0.8;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }
  .cell {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .cell.num {
    justify-content: flex-end;
  }
  .transport {
    font-size: var(--fs-xs);
    font-family: var(--font-mono);
    color: var(--text-dim);
  }
  .lat {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .actions {
    gap: 4px;
    justify-content: flex-end;
  }
  .actions-h {
    text-align: start;
  }
  .row-body {
    grid-column: 1 / -1;
    min-width: 0;
    margin: 4px -14px -8px;
    border-block-start: 1px solid var(--separator);
    background: var(--surface);
  }
  .mono {
    font-family: var(--font-mono);
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }

  @container (max-width: 720px) {
    .thead {
      display: none;
    }
    .srow {
      grid-template-columns: 1fr;
      gap: 4px;
      padding: 12px 14px;
    }
    .actions {
      justify-content: flex-start;
    }
    /* Stacked: each value carries its column name. */
    .cell[data-label]::before {
      content: attr(data-label);
      min-width: 84px;
      font-size: var(--fs-xs);
      color: var(--text-dim);
    }
    .cell.num {
      justify-content: flex-start;
      text-align: start;
    }
  }
  .needs { font-size: var(--fs-xs); color: var(--warning); margin-inline-end: 6px; }
</style>
