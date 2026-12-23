<script lang="ts">
  // "For every tool": the settings that are not one tool's. Each line says the
  // value; opening it shows the control. The state and the saves stay with
  // OttoServerHome, which also reads them for the table's "why".
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { McpOttoServerStatus, McpSessionAttach, UpdateMcpSessionAttachReq } from '../../lib/api/types';
  import type { McpGatewayToolRow } from './cp-api';
  import { builtInToolsLine, gatewayView, type AttachView } from './sessionAttach';

  interface Props {
    wsId: string | null;
    status: McpOttoServerStatus | null;
    isMcpAdmin: boolean;
    saving: boolean;
    attach: McpSessionAttach | null;
    attachState: AttachView;
    attachError: string | null;
    attachBusy: boolean;
    /** Code Mode in this workspace's new sessions; undefined = not reported. */
    sessionMode: boolean | undefined;
    workspaceMode: 'inherit' | 'code' | 'classic';
    gatewayTools: McpGatewayToolRow[];
    gatewayLoading: boolean;
    gatewayError: string | null;
    toggleEnabled: (input: HTMLInputElement) => Promise<void>;
    toggleDefault: (input: HTMLInputElement) => Promise<void>;
    updateAttach: (change: UpdateMcpSessionAttachReq, input: HTMLInputElement | HTMLSelectElement) => Promise<void>;
    loadAttach: (id: string) => Promise<void>;
    loadGatewayTools: (id: string) => Promise<void>;
    /** The Session tools / REST API lists, in their own dialog. */
    onoperations: (which: 'native' | 'rest') => void;
  }
  let {
    wsId, status, isMcpAdmin, saving, attach, attachState, attachError, attachBusy, sessionMode, workspaceMode,
    gatewayTools, gatewayLoading, gatewayError, toggleEnabled, toggleDefault, updateAttach, loadAttach, loadGatewayTools, onoperations,
  }: Props = $props();

  // Bound, not `open={…}`: a one-way value is written again with every update of
  // the line, which would close what the person opened.
  let sessionsOpen = $state(false);
  $effect(() => {
    if (attachState === 'error') sessionsOpen = true;
  });

  const gatewayNames = $derived([...new Set(gatewayTools.map((tool) => tool.name))]);
  const shownGatewayNames = $derived(gatewayNames.slice(0, 60));
  const gatewayState = $derived(gatewayView(wsId, gatewayLoading, gatewayError, gatewayNames.length));
  const sessionsValue = $derived.by(() => {
    if (attachState === 'no-workspace') return 'No workspace';
    if (attachState === 'error') return 'Unavailable';
    if (attachState === 'loading' || !attach) return 'Checking…';
    return attach.attached ? (sessionMode ? 'Code Mode tools' : 'Read-only tools') : 'Off';
  });
  // Older daemons know Code Mode only per workspace.
  const codeValue = $derived(status?.code_mode_default ?? attach?.code_mode);
  const on = (list: { enabled: boolean }[]) => `${list.filter((t) => t.enabled).length} of ${list.length} on`;
</script>

<section class="every" aria-labelledby="mcp-every-title" data-testid="mcp-every-tool">
  <h3 id="mcp-every-title">For every tool</h3>
  <details bind:open={sessionsOpen}>
    <summary data-testid="mcp-every-sessions"><span>Sessions here</span><b>{sessionsValue}</b></summary>
    <div class="body">
    {#if attachState === 'error'}
      <LoadState what="the session-attach setting" variant="compact" error={attachError} empty onretry={() => wsId && void loadAttach(wsId)} />
    {:else if attachState === 'loading'}
      <LoadState what="the session-attach setting" variant="compact" loading empty rows={1} />
    {:else if attachState === 'ready' && attach}
      {#key wsId}
      <label class="tick">
        <input type="checkbox" data-testid="mcp-session-attach" checked={attach.attached} disabled={attachBusy || !isMcpAdmin}
          onchange={(event) => void updateAttach({ enabled: event.currentTarget.checked }, event.currentTarget)} />
        <span>Give sessions in {ws.current?.name ?? 'this workspace'} Otto’s {sessionMode ? 'Code Mode tools' : 'read-only tools'}</span>
      </label>
      {#if status?.code_mode_default !== undefined && attach.code_mode_override !== undefined}
        <label class="mode">
          Tool mode for this workspace
          <select class="input" value={workspaceMode} disabled={attachBusy || !isMcpAdmin || !attach.attached}
            onchange={(e) => void updateAttach(e.currentTarget.value === 'inherit'
              ? { inherit_code_mode: true } : { code_mode: e.currentTarget.value === 'code' }, e.currentTarget)}>
            <option value="inherit">Use default ({status.code_mode_default ? 'Code Mode' : 'Classic'})</option>
            <option value="code">Code Mode (v2)</option>
            <option value="classic">Classic (v1)</option>
          </select>
        </label>
      {/if}
      {/key}
      <p class="note">Changes apply when a session starts or restarts.</p>
    {:else}
      <p class="note">Select a workspace to manage session attachment.</p>
    {/if}
    </div>
  </details>

  <details>
    <summary data-testid="mcp-every-outside"><span>Outside clients</span><b>{status ? (status.enabled ? 'Allowed' : 'Off') : 'Checking…'}</b></summary>
    <div class="body">
      <label class="tick">
        <input type="checkbox" data-testid="mcp-outward-enabled" checked={Boolean(status?.enabled)} disabled={saving || !status || !isMcpAdmin}
          onchange={(event) => void toggleEnabled(event.currentTarget)} />
        <span>Let external clients use these tools</span>
      </label>
      <p class="note">Over stdio or HTTP with an access token. Tools that can change things start off and ask a person first; every call is recorded. <a href="#/mcp/connections/clients">Set up a client</a></p>
    </div>
  </details>

  {#if codeValue !== undefined}
    <details>
      <summary data-testid="mcp-every-code"><span>Code Mode</span><b>{codeValue ? 'On' : 'Off'}</b></summary>
      <div class="body">
        {#if status?.code_mode_default !== undefined}
          <label class="tick">
            <input type="checkbox" data-testid="mcp-code-mode" checked={status.code_mode_default} disabled={saving || !isMcpAdmin}
              onchange={(e) => void toggleDefault(e.currentTarget)} />
            <span>Use Code Mode (v2) by default in all workspaces</span>
          </label>
          <p class="note">New sessions get search and execute. Workspace overrides, permissions and approvals still apply.</p>
        {:else if attach}
          <label class="tick">
            <input type="checkbox" data-testid="mcp-code-mode" checked={attach.code_mode} disabled={attachBusy || !isMcpAdmin || !attach.attached}
              onchange={(e) => void updateAttach({ enabled: attach.attached, code_mode: e.currentTarget.checked }, e.currentTarget)} />
            <span>Use Code Mode (v2) in new sessions</span>
          </label>
          <p class="note">Agents get search and execute. Tool permissions and approvals still apply to each call. Turn off for the classic v1 list.</p>
        {/if}
      </div>
    </details>
  {/if}
  {#if status?.code_native?.length}
    <button type="button" class="line" data-testid="mcp-every-native" aria-haspopup="dialog" onclick={() => onoperations('native')}><span>Session tools</span><b>{on(status.code_native)}</b></button>
  {/if}
  {#if status?.code_apis?.length}
    <button type="button" class="line" data-testid="mcp-every-rest" aria-haspopup="dialog" onclick={() => onoperations('rest')}><span>REST API</span><b>{on(status.code_apis)}</b></button>
  {/if}

  <details data-testid="mcp-sessions-panel">
    <summary data-testid="mcp-every-seen"><span>From external servers</span><b>{gatewayState === 'ready' ? gatewayNames.length : gatewayState === 'loading' ? 'Checking…' : gatewayState === 'error' ? 'Unavailable' : 'No workspace'}</b></summary>
    <div class="body">
      <p class="note" data-testid="mcp-builtin-tools">{builtInToolsLine(attachState, attach)}{#if attachState === 'ready' && attach?.attached && sessionMode} · New sessions receive <code>otto_search</code> and <code>otto_execute</code>.{:else} — Otto’s read-only tool server (<code>ottod mcp-tools</code>).{/if}</p>
      {#if gatewayState === 'no-workspace'}
        <p class="note">Select a workspace to inspect its gateway tools.</p>
      {:else if gatewayState === 'error'}
        <LoadState what="the gateway tools" variant="compact" error={gatewayError} empty onretry={() => wsId && void loadGatewayTools(wsId)} />
      {:else if gatewayState === 'loading'}
        <LoadState what="the gateway tools" variant="compact" loading empty rows={1} />
      {:else}
        <p class="note">Gateway tools from governed external servers: {gatewayNames.length}</p>
        {#each shownGatewayNames as name (name)}<code class="gateway" dir="ltr">{name}</code>{/each}
        {#if gatewayNames.length > shownGatewayNames.length}<p class="note">+{gatewayNames.length - shownGatewayNames.length} more</p>{/if}
      {/if}
      {#if wsId}
        <div class="acts">
          <button type="button" class="btn small" disabled={gatewayLoading || !gatewayNames.length}
            onclick={() => void copyWithToast(gatewayNames.join('\n'), 'tool names')}>Copy</button>
          <button type="button" class="btn small" disabled={gatewayLoading} onclick={() => void loadGatewayTools(wsId)}>{gatewayLoading ? 'Refreshing…' : 'Refresh'}</button>
        </div>
      {/if}
    </div>
  </details>
</section>

<style>
  .every {
    display: flex;
    flex-direction: column;
  }
  h3 {
    margin: 0 0 var(--sp-3);
    font-size: var(--fs-m);
    font-weight: 600;
  }
  summary,
  .line {
    display: grid;
    grid-template-columns: 130px minmax(0, 1fr);
    align-items: baseline;
    gap: var(--sp-4);
    inline-size: 100%;
    padding: var(--sp-4) 0;
    border: 0;
    border-block-end: 1px solid var(--separator);
    background: none;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
    list-style: none;
  }
  summary::-webkit-details-marker {
    display: none;
  }
  summary:hover,
  .line:hover,
  summary:hover b,
  .line:hover b {
    color: var(--accent-text);
  }
  b {
    color: var(--text);
    font-weight: 500;
  }
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding-block: var(--sp-4) var(--sp-5);
    font-size: var(--fs-s);
  }
  .tick {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-4);
  }
  .mode {
    display: grid;
    gap: var(--sp-2);
  }
  .note {
    margin: 0;
    color: var(--text-dim);
    line-height: 1.45;
    overflow-wrap: anywhere;
  }
  .gateway {
    overflow-wrap: anywhere;
    font-size: var(--fs-xs);
  }
  .acts {
    display: flex;
    gap: var(--sp-3);
  }
  @media (pointer: coarse) {
    summary,
    .line,
    .tick {
      align-items: center;
      min-block-size: 44px;
    }
  }
</style>
