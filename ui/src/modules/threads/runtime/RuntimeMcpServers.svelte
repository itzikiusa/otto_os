<!--
  Thread ⋯ ▸ "MCP servers": every server this thread's agent has — Otto's
  own tools, the workspace's servers (handed to the CLI or reached through
  Otto), the CLI's own config — each with a status word and, when it is not
  connected, why (mcpServers.ts). One column, readable on a phone.
-->
<script module lang="ts">
  import type { McpServerStatus } from '../../../lib/api/types';

  // Reopening the sheet during a reload should attach to that request.
  // Keep only pending operations, never a history of previous results.
  class Reconnect {
    before: McpServerStatus[];
    busy = $state(true);
    failed = $state(false);
    message = $state('Checking Otto tools in Codex…');

    constructor(before: McpServerStatus[]) {
      this.before = before;
    }
  }
  const pending = new Map<string, Reconnect>();
  // A closed sheet drops its banner, but an unchanged report stays unconfirmed
  // until Codex verifies it. Don't keep the snapshot alive after replacement.
  const unconfirmed = new WeakMap<McpServerStatus[], string>();
</script>

<script lang="ts">
  import { untrack } from 'svelte';
  import { api } from '../../../lib/api/client';
  import { reloadRuntimeMcp } from '../../../lib/api/runtimeMcp';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { harnessLabel, sessionProviderSlug } from '../../../lib/providers';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { ws as workspace } from '../../../lib/stores/workspace.svelte';
  import { router } from '../../../lib/router.svelte';
  import type { McpServerDetail } from '../../../lib/api/types';
  import { mcpServerRows, type GovernedServer } from './mcpServers';
  import { mcpReloadMessage, mcpReloadReport, mcpReloadTarget } from './mcpReload';
  import { mcpServersSheet } from './mcpServersSheet.svelte';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';

  const id = $derived(mcpServersSheet.id);
  const session = $derived(id ? runtimeThreads.get(id) : undefined);
  const agent = $derived(session ? harnessLabel(sessionProviderSlug(session)).replace(/ Code$/, '') : 'The agent');
  let governed = $state.raw<GovernedServer[]>([]);
  let lastServers = $state.raw<McpServerDetail[] | null>(null);
  let lastTools = $state.raw<{ server_name: string }[] | null>(null);
  let loadingGoverned = $state(false);
  let serversError = $state<string | null>(null);
  let toolsError = $state<string | null>(null);
  let serverList = $state<HTMLUListElement>();
  let reconnectButton = $state<HTMLButtonElement>();
  let lastWsId: string | null = null;
  let governedSeq = 0;

  $effect(() => {
    const open = id;
    if (!open) {
      governedSeq++;
      loadingGoverned = false;
      return;
    }
    const ws = untrack(() => session?.workspace_id ?? null);
    if (ws !== lastWsId) {
      lastWsId = ws;
      governed = [];
      lastServers = null;
      lastTools = null;
    }
    serversError = null;
    toolsError = null;
    if (ws && auth.can('mcp', 'view')) void loadGoverned(open, ws);
    const stopView = untrack(() => runtimeViews.open(open));
    return () => {
      governedSeq++;
      loadingGoverned = false;
      stopView();
    };
  });

  // A server added, changed or removed elsewhere while the sheet is open.
  useResourceSync({
    kinds: ['mcp_server'],
    workspaceId: () => lastWsId,
    refetch: () => {
      const open = id;
      if (open && lastWsId && auth.can('mcp', 'view')) return loadGoverned(open, lastWsId);
    },
  });

  const view = $derived(id ? runtimeViews.projections[id] : undefined);
  const servers = $derived(view?.mcpServers ?? []);
  const neverStarted = $derived(servers.length === 0);
  const target = $derived(mcpReloadTarget(
    session, view, auth.me?.id,
    !auth.isImpersonating && !auth.me?.disabled && auth.can('agents', 'edit'),
    workspace.workspaces.find(w => w.id === session?.workspace_id)?.my_role,
  ));
  let action = $state.raw<Reconnect>();
  const report = $derived(mcpReloadReport(servers, action && !action.busy && !action.failed ? action.before : undefined));
  // Retrying does not confirm an old report. A newer event or a verified
  // reply can replace it, including when the sheet reattaches mid-request.
  const priorOtto = $derived(action && !action.busy
    ? action.failed && servers === action.before
    : !!target && unconfirmed.get(servers) === target);
  const rows = $derived(mcpServerRows(report.servers, governed, agent, priorOtto));
  let generation = 0;
  $effect.pre(() => {
    // Keep focus inside the still-open sheet if a live update removes the action.
    if (id && !target && reconnectButton && document.activeElement === reconnectButton) serverList?.focus();
  });
  $effect(() => {
    action = target ? pending.get(target) : undefined;
    return () => { generation++; };
  });

  async function reconnect(): Promise<void> {
    const key = target;
    const open = id;
    const current = generation;
    if (!key || !open || pending.has(key)) return;
    const ok = await confirmer.ask(
      'Codex will reload the MCP configuration for this thread. This may also restart other MCP helpers in this Codex process. Your chat stays open and no commands are replayed.',
      { title: 'Reconnect Otto to this thread?', confirmLabel: 'Reconnect' },
    );
    if (!ok || current !== generation || key !== target || pending.has(key)) return;
    const job = new Reconnect(servers);
    action = job;
    pending.set(key, job);
    try {
      const result = await reloadRuntimeMcp(open);
      job.message = mcpReloadMessage(result?.tool_count);
      unconfirmed.delete(job.before);
    } catch (error) {
      unconfirmed.set(job.before, key);
      job.failed = true;
      job.message = `Couldn’t confirm the Otto connection. ${loadErrorText(error)}`;
    } finally {
      job.busy = false;
      pending.delete(key);
    }
  }

  /** The workspace's governed servers and how many of their tools are on. */
  async function loadGoverned(open: string, ws: string): Promise<void> {
    const seq = ++governedSeq;
    loadingGoverned = true;
    serversError = null;
    toolsError = null;
    const q = encodeURIComponent(ws);
    try {
      const [srvRes, toolRes] = await Promise.allSettled([
        api.get<McpServerDetail[]>(`/workspaces/${q}/mcp/servers`),
        api.get<{ tools: { server_name: string }[] }>(`/mcp/gateway/tools?workspace_id=${q}`),
      ]);
      if (seq !== governedSeq || mcpServersSheet.id !== open) return;
      if (srvRes.status === 'fulfilled') {
        lastServers = srvRes.value;
      } else {
        serversError = loadErrorText(srvRes.reason);
      }
      if (toolRes.status === 'fulfilled') {
        lastTools = toolRes.value.tools;
      } else {
        toolsError = loadErrorText(toolRes.reason);
      }
      const baseServers = lastServers ?? [];
      const baseTools = lastTools;
      governed = baseServers
        .filter((s) => s.managed && s.enabled)
        .map((s) => ({
          name: s.name,
          health_status: s.health_status,
          health_error: s.health_error,
          tools: baseTools ? baseTools.filter((t) => t.server_name === s.name).length : 0,
        }));
    } finally {
      if (seq === governedSeq) loadingGoverned = false;
    }
  }

  function retryGoverned(): void {
    const open = id;
    const ws = session?.workspace_id;
    if (open && ws && auth.can('mcp', 'view')) {
      // The Retry control disappears along with the error. Keep keyboard
      // focus with the results, without moving it again when the read settles.
      serverList?.focus();
      void loadGoverned(open, ws);
    }
  }

  function manage(): void {
    mcpServersSheet.close();
    router.go('mcp');
  }
</script>

{#if id}
  <Modal title="MCP servers" width={520} onclose={() => mcpServersSheet.close()}>
    <div class="ms" data-testid="runtime-mcp-servers">
      {#if neverStarted}
        <p class="ms-note">{agent} hasn’t started in this thread yet. Its servers show here once it does.</p>
      {:else if priorOtto}
        <p class="ms-note">This list shows the last report from {agent} before the reconnect attempt.</p>
      {:else if action?.failed}
        <p class="ms-note">{agent} sent a new report. The error applies to the last reconnect attempt.</p>
      {:else}
        <p class="ms-note">Servers last reported by {agent} for this thread.</p>
      {/if}
      {#if target}
        <div class="ms-reconnect">
          <!-- Keep the trigger focusable when the confirmation returns focus. -->
          <button bind:this={reconnectButton} type="button" class="btn" aria-disabled={action?.busy || undefined} onclick={action?.busy ? undefined : reconnect}>
            {action?.busy ? 'Reconnecting…' : 'Reconnect Otto…'}
          </button>
          <p role="status" class="ms-reason" class:ms-danger={action?.failed || report.changed}>
            {report.changed ? 'Codex reported a different Otto status. Check the server list below.' : action?.message ?? ''}
          </p>
        </div>
      {/if}
      {#if serversError || toolsError}
        <LoadState
          what={serversError ? 'workspace MCP servers' : 'MCP tool counts'}
          variant="compact"
          loading={loadingGoverned}
          error={serversError ?? toolsError}
          empty={false}
          onretry={retryGoverned}
        />
      {/if}
      <ul class="ms-list" bind:this={serverList} tabindex="-1" aria-label="Thread MCP servers">
        {#each rows as r (r.name + r.from)}
          <li class="ms-row" data-testid="runtime-mcp-server" data-name={r.name}>
            <div class="ms-line">
              <span class="ms-name" dir="auto">{r.name}</span>
              <span class="ms-status ms-{r.tone}">{r.status}</span>
            </div>
            <div class="ms-from">{r.from}</div>
            {#if r.reason}<p class="ms-reason" dir="auto">{r.reason}</p>{/if}
          </li>
        {/each}
      </ul>
    </div>
    {#snippet footer()}
      {#if auth.can('mcp', 'view')}<button type="button" class="btn" onclick={manage}>Manage servers</button>{/if}
      <button type="button" class="btn primary" onclick={() => mcpServersSheet.close()}>Done</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .ms {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    min-inline-size: 0;
  }
  .ms-note {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .ms-reconnect {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
  }
  .ms-reconnect p {
    flex: 1 1 160px;
    min-inline-size: 0;
  }
  .ms-reconnect .ms-danger {
    color: var(--danger);
  }
  .ms-reconnect button[aria-disabled='true'] {
    color: var(--text-dim);
    pointer-events: none;
  }
  .ms-list {
    display: flex;
    flex-direction: column;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .ms .ms-list:focus-visible {
    outline-offset: 2px;
  }
  .ms-row {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding-block: var(--sp-4);
    border-block-end: 1px solid var(--border);
    min-inline-size: 0;
  }
  .ms-row:last-child {
    border-block-end: 0;
  }
  .ms-line {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: var(--sp-1) var(--sp-4);
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .ms-name {
    flex: 1 1 auto;
    min-inline-size: 0;
    font-size: var(--fs-m);
    font-weight: 500;
  }
  .ms-status {
    max-inline-size: 100%;
    font-size: var(--fs-s);
  }
  .ms-success {
    color: var(--success);
  }
  .ms-warning {
    color: var(--warning);
  }
  .ms-danger {
    color: var(--danger);
  }
  .ms-dim,
  .ms-from {
    color: var(--text-dim);
  }
  .ms-from {
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  .ms-reason {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
</style>
