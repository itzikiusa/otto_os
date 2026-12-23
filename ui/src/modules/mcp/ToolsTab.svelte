<script lang="ts">
  import { untrack } from 'svelte';
  // Per-server discovered tools with their governance controls (enable,
  // require-approval, risk-label override), then the tool tester.
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { toastError } from '../../lib/toastError';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import type {
    McpRiskLabel,
    McpServerDetail,
    McpToolView,
  } from '../../lib/api/types';
  import McpPill from './McpPill.svelte';
  import ToolReviewBadge from './ToolReviewBadge.svelte';
  import ToolTester from './ToolTester.svelte';
  import { serverToolEffect } from './toolEffect';
  import { homeMember } from './serverScope';
  import { searchTools } from './toolSearch';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

  interface Props {
    wsId: string;
    servers: McpServerDetail[];
    selectedServerId: string | null;
    /** Bumped by parent after a server-level Discover so an open ToolsTab refreshes (Codex UX #126). */
    revision?: number;
    onSelect: (id: string) => void;
    embedded?: boolean;
    /** After a re-discovery, so the parent's per-server tool count isn't stale. */
    ondiscovered?: () => void;
  }
  let { wsId, servers, selectedServerId, revision = 0, onSelect, embedded = false, ondiscovered }: Props = $props();
  const NO_CONFIGURE = 'You need configure access to this server';

  // Settings stay with a shared server's home workspace (serverScope.ts).
  const can = (operation:string, child?:string) => !!selectedServerId && (operation !== 'configure' || (!!server && homeMember(server, wsId, auth.isRoot, ws.workspaces))) && resourceAccess.can('mcp_server',selectedServerId,operation,'mcp',operation==='invoke'?'edit':'admin',child);
  let tools = $state.raw<McpToolView[]>([]);
  let toolQuery = $state('');
  let loading = $state(false);
  /** Failed load — inline with Retry, never the empty state. */
  let loadError = $state<string | null>(null);
  let busyTool = $state<Record<string, boolean>>({});
  const filteredTools = $derived(searchTools(tools, toolQuery));
  const lw = new ListWindow('.trow', { min: 60, overscan: 12, rowH: 56 });
  const win = $derived(lw.range(filteredTools.length));
  $effect(() => {
    const serverId = selectedServerId;
    if (!serverId) return;
    if (!embedded) void resourceAccess.load('mcp_server', serverId);
    return resourceAccess.retainChildren('mcp_server', serverId, tools.map((tool) => tool.name));
  });

  const server = $derived(servers.find((s) => s.id === selectedServerId) ?? null);

  let toolsGeneration = 0;
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
    toolsGeneration++;
  });
  async function loadTools(): Promise<void> {
    const generation = ++toolsGeneration;
    const id = selectedServerId;
    if (!id) {
      tools = [];
      return;
    }
    loading = true;
    tools = [];
    try {
      const rows = await mcpCpApi.cpTools(id, wsId);
      if (generation !== toolsGeneration || id !== selectedServerId) return;
      tools = rows;
      loadError = null;
    } catch (e) {
      if (generation === toolsGeneration && id === selectedServerId) loadError = loadErrorText(e);
    } finally {
      if (generation === toolsGeneration && id === selectedServerId) loading = false;
    }
  }

  // Before the tester's own effects: it must not match the draft it restores
  // for the next server against the tools of the last one.
  $effect.pre(() => {
    void selectedServerId;
    void revision;
    void loadTools();
  });

  /** The server or its tools changed elsewhere (another window, a phone, an
   *  automatic re-discovery): new rows in place. The search, the tester draft
   *  and its result stay, and a failed read keeps the rows. */
  async function refreshTools(): Promise<void> {
    const id = selectedServerId;
    if (!id || (typeof destroyed === 'boolean' && destroyed)) return;
    if (loading) {
      // The read on the wire may predate the change: ask once it has landed.
      setTimeout(() => void refreshTools(), 500);
      return;
    }
    const generation = toolsGeneration;
    const before = tools;
    try {
      const rows = await mcpCpApi.cpTools(id, wsId);
      if (generation !== toolsGeneration || id !== selectedServerId) return;
      // A switch was flipped here meanwhile: this answer may predate it.
      if (tools !== before || Object.keys(busyTool).length > 0) {
        setTimeout(() => void refreshTools(), 1_000);
        return;
      }
      tools = rows;
      loadError = null;
    } catch {
      /* keep the rows on screen */
    }
  }
  useResourceSync({ kinds: ['mcp_server', 'mcp_policy'], workspaceId: () => wsId, refetch: refreshTools, ignoreOwn: true });

  // A save or a discovery answers with the tools alone. What a call to them
  // leads to is then read again, once per such answer (an older daemon never
  // says it, and is never asked twice).
  let saysEffect = false;
  let askedFor = '';
  $effect(() => {
    if (tools.some((t) => t.when_called)) saysEffect = true;
    const missing = tools.filter((t) => !t.when_called).map((t) => t.id).join();
    if (!missing) askedFor = '';
    if (!missing || missing === askedFor || !saysEffect || loading || Object.keys(busyTool).length > 0) return;
    askedFor = missing;
    untrack(() => void refreshTools());
  });

  function replaceTool(t: McpToolView): void {
    tools = tools.map((x) => (x.id === t.id ? t : x));
  }

  async function patchTool(
    t: McpToolView,
    patch: { enabled?: boolean; require_approval?: boolean; risk_label?: McpRiskLabel; acknowledge?: boolean },
  ): Promise<void> {
    if (busyTool[t.id] || (typeof destroyed === 'boolean' && destroyed)) return;
    const serverId = typeof selectedServerId === 'string' ? selectedServerId : undefined;
    busyTool = { ...busyTool, [t.id]: true };
    try {
      const updated = await mcpCpApi.cpPatchTool(t.id, patch);
      if ((typeof destroyed === 'boolean' && destroyed) || (serverId !== undefined && selectedServerId !== serverId)) return;
      replaceTool(updated);
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t update tool', e);
    } finally {
      const n = { ...busyTool };
      delete n[t.id];
      busyTool = n;
    }
  }

  async function toggleRequireApproval(t: McpToolView): Promise<void> {
    if (busyTool[t.id] || (typeof destroyed === 'boolean' && destroyed)) return;
    const serverId = typeof selectedServerId === 'string' ? selectedServerId : undefined;
    if (t.require_approval && t.risk_label !== 'read') {
      const ok = await confirmer.ask(
        `Stop requiring approval for “${t.name}” (${t.risk_label})? Agents will run this tool without asking a person first.`,
        { title: 'Remove approval gate?', confirmLabel: 'Allow without approval', danger: true },
      );
      if (!ok || busyTool[t.id] || (typeof destroyed === 'boolean' && destroyed) || (serverId !== undefined && selectedServerId !== serverId)) return;
    }
    await patchTool(t, { require_approval: !t.require_approval });
  }

  async function changeRiskLabel(
    t: McpToolView,
    next: McpRiskLabel,
    selectEl?: HTMLSelectElement,
  ): Promise<void> {
    if (next === t.risk_label) return;
    if (busyTool[t.id] || (typeof destroyed === 'boolean' && destroyed)) {
      if (selectEl) selectEl.value = t.risk_label;
      return;
    }
    const serverId = typeof selectedServerId === 'string' ? selectedServerId : undefined;
    if (t.risk_label === 'dangerous' && next !== 'dangerous') {
      const ok = await confirmer.ask(
        `Downgrade “${t.name}” from dangerous to ${next}? Policy rules targeting dangerous tools will stop matching it.`,
        { title: 'Downgrade tool risk?', confirmLabel: 'Downgrade risk', danger: true },
      );
      if (!ok || busyTool[t.id] || (typeof destroyed === 'boolean' && destroyed) || (serverId !== undefined && selectedServerId !== serverId)) {
        if (selectEl) selectEl.value = t.risk_label;
        return;
      }
    }
    await patchTool(t, { risk_label: next });
  }

  async function discover(): Promise<void> {
    const id = selectedServerId;
    if (!id) return;
    const generation = ++toolsGeneration;
    const current = () => generation === toolsGeneration && selectedServerId === id;
    loading = true;
    try {
      const found = await mcpCpApi.cpDiscover(id);
      if (!current()) return;
      tools = found;
      loadError = null;
      toasts.success('Discovered tools', `${found.length} found`);
      ondiscovered?.();
    } catch (e) {
      if (current()) toastError('Couldn’t discover tools', e);
    } finally {
      if (current()) loading = false;
    }
  }
</script>

<div class="tools" class:embedded>
  <!-- Embedded, the page around it has Discover and the injection risk: only the
       filter is left. -->
  {#if !embedded || tools.length > 0}
  <div class="bar">
    {#if !embedded}
      <label class="picker">
        <span>Server</span>
        <select
          value={selectedServerId ?? ''}
          onchange={(e) => onSelect((e.currentTarget as HTMLSelectElement).value)}
        >
          {#if servers.length === 0}
            <option value="">No servers</option>
          {/if}
          {#each servers as s (s.id)}
            <option value={s.id}>{s.name}</option>
          {/each}
        </select>
      </label>
    {/if}
    {#if server}
      {#if !embedded}<McpPill kind="injection" value={server.injection_risk} />{/if}
      {#if tools.length > 0}
        <label class="input-group tool-search">
          <Icon name="search" size={14} />
          <input type="search" dir="auto" bind:value={toolQuery} placeholder="Filter tools…" aria-label="Filter tools" />
        </label>
      {/if}
      {#if !embedded}
        <span class="grow"></span>
        <button class="btn small" onclick={() => void discover()} disabled={loading || !can('configure')} title={can('configure') ? undefined : NO_CONFIGURE}>
          {loading ? 'Discovering…' : 'Discover'}
        </button>
      {/if}
    {/if}
  </div>
  {/if}

  {#if !server}
    <EmptyState variant="panel" icon="server" title="No server selected" body="Add a server in Connections to manage its tools." />
  {:else if tools.length === 0}
    <LoadState what="tools" {loading} error={loadError} empty onretry={() => void loadTools()}>
      {#snippet emptyView()}
        <EmptyState
          icon="zap"
          title={`No tools discovered yet for ${server?.name ?? 'this server'}`}
          body={can('configure') ? 'Discover asks the server which tools it offers.' : `${NO_CONFIGURE} to discover its tools.`}
          actionLabel={can('configure') ? 'Discover tools' : undefined}
          onaction={() => void discover()}
        />
      {/snippet}
    </LoadState>
  {:else}
    {#if filteredTools.length === 0}
      <p class="muted pad">No tools match “{toolQuery}”.</p>
    {:else}
    <div class="grid">
      <div class="thead">
        <span>Tool</span>
        <span>Risk</span>
        <span>Injection</span>
        <span>Enabled</span>
        <span>Approval</span>
        <span>Override risk</span>
      </div>
      <div {@attach lw.attach}>
      {#if win.top}<div style:height="{win.top}px" aria-hidden="true"></div>{/if}
      {#each filteredTools.slice(win.start, win.end) as t (t.id)}
        {@const e = serverToolEffect(t.when_called)}
        <div class="trow">
          <div class="tname">
            <span class="nm">{t.title || t.name}</span>
            <code class="code">{t.name}</code>
            {#if t.description}<span class="desc" title={t.description}>{t.description}</span>{/if}
            {#if e}<span class="when" data-testid="mcp-server-tool-effect">When an agent calls it: <b class={e.tone}>{e.what}</b> · {e.why}</span>{/if}
            <ToolReviewBadge tool={t} busy={busyTool[t.id]} canConfigure={can('configure', t.name)} onacknowledge={() => void patchTool(t, { acknowledge: true })} />
          </div>
          <span class="cell">
            <span class="cl">Risk</span>
            <McpPill kind="risk" value={t.risk_label} small />
            {#if t.risk_overridden}<span class="pinned" title="Human-pinned override (survives re-discovery)"><Icon name="key" size={12} /></span>{/if}
          </span>
          <span class="cell">
            <span class="cl">Injection</span>
            <McpPill kind="injection" value={t.injection_risk} small />
          </span>
          <span class="cell">
            <span class="cl">Enabled</span>
            <Switch
              checked={t.enabled}
              disabled={busyTool[t.id] || !can('configure', t.name)}
              onchange={() => void patchTool(t, { enabled: !t.enabled })}
              label={`Enable ${t.name}`}
              title={!can('configure', t.name) ? NO_CONFIGURE : t.enabled ? 'Enabled — click to disable' : 'Disabled — click to enable'}
            />
          </span>
          <span class="cell">
            <span class="cl">Approval</span>
            <Switch
              checked={t.require_approval}
              disabled={busyTool[t.id] || !can('configure', t.name)}
              onchange={() => void toggleRequireApproval(t)}
              label={`Require approval for ${t.name}`}
              title={!can('configure', t.name) ? NO_CONFIGURE : t.require_approval ? 'Requires approval — click to allow without approval' : 'No approval required — click to require it'}
            />
          </span>
          <span class="cell">
            <span class="cl">Override risk</span>
            <select
              value={t.risk_label}
              aria-label={`Risk label for ${t.name}`}
              disabled={busyTool[t.id] || !can('configure',t.name)}
              onchange={(e) => {
                const select = e.currentTarget as HTMLSelectElement;
                void changeRiskLabel(t, select.value as McpRiskLabel, select);
              }}
            >
              <option value="read">read</option>
              <option value="write">write</option>
              <option value="dangerous">dangerous</option>
              <option value="unknown">unknown</option>
            </select>
          </span>
        </div>
      {/each}
      {#if win.bottom}<div style:height="{win.bottom}px" aria-hidden="true"></div>{/if}
      </div>
    </div>
    {/if}
  {/if}
  <ToolTester {wsId} {selectedServerId} {tools} {embedded} {can} shown={!!server && tools.length > 0} />
</div>

<style>
  .tools {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    border-bottom: 1px solid var(--border);
  }
  .tools.embedded .bar,
  .tools.embedded .thead,
  .tools.embedded .trow {
    padding-inline: 10px;
  }
  .grow {
    flex: 1;
  }
  .tool-search {
    inline-size: 220px;
    max-inline-size: 100%;
  }
  .picker {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .grid {
    overflow: auto;
  }
  .thead,
  .trow {
    display: grid;
    grid-template-columns: minmax(220px, 2fr) 110px 90px 70px 80px 130px;
    align-items: center;
    gap: 8px;
    padding: 8px 14px;
  }
  .thead {
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .trow {
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
  }
  .trow:hover {
    background: var(--hover);
  }
  .tname {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .tname .nm {
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .desc {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .when {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .when b {
    font-weight: 600;
    color: var(--text);
  }
  .when b.ask {
    color: var(--warning);
  }
  .when b.off {
    color: var(--text-dim);
  }
  .cell {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .pinned {
    color: var(--text-dim);
  }
  select {
    height: 28px;
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 4px 8px;
    font-size: var(--fs-m);
  }
  .muted {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-xs);
  }
  .pad {
    padding: 16px;
  }

  .cl {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }

  @media (max-width: 640px) {
    .thead {
      display: none;
    }
    .trow {
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 6px 12px;
    }
    .tname {
      grid-column: 1 / -1;
    }
    .cl {
      position: static;
      inline-size: auto;
      block-size: auto;
      overflow: visible;
      clip-path: none;
      font-size: var(--fs-xs);
      color: var(--text-dim);
    }
  }
</style>
