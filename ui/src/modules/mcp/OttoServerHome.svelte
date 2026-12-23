<script lang="ts">
  // The Tools view (#/mcp/otto): Otto's own MCP server — session attachment,
  // exposing it to external clients, the auto-approve rules, the tool catalog
  // (ToolCatalog: collapsed, searchable, windowed), what sessions see, and
  // external-client setup. An outage is ONE notice line with one Retry.
  import Icon from '../../lib/components/Icon.svelte';
  import { toastError } from '../../lib/toastError';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { mcpCpExtraApi, type McpGatewayToolRow } from './cp-api';
  import McpConnectionHelp from './McpConnectionHelp.svelte';
  import type { CatalogRead, ClientObservation, Symptom, Transport } from './connectionSummary';
  import ExposePanel from './ExposePanel.svelte';
  import FindTool from './FindTool.svelte';
  import CodeApiAccess from './CodeApiAccess.svelte';
  import ToolCatalog from './ToolCatalog.svelte';
  import { byCategory } from './toolCatalog';
  import AutoApprovePanel from './AutoApprovePanel.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { attachView, builtInToolsLine, gatewayView } from './sessionAttach';
  import { loadErrorText } from '../../lib/loadError';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import type {
    McpAutoApproveRule,
    McpOttoServerStatus,
    McpOttoToolInfo,
    McpSessionAttach,
    UpdateMcpSessionAttachReq,
  } from '../../lib/api/types';

  interface Props {
    wsId: string | null;
    refreshKey?: number;
    onaudit?: (tool: string, rule: string, name: string) => void;
  }

  let { wsId, refreshKey = 0, onaudit }: Props = $props();
  let catalog = $state<ToolCatalog>();
  let nativeTools = $state<CodeApiAccess>();
  let restTools = $state<CodeApiAccess>();

  function revealTool(name: string) {
    if (status?.code_native?.some(t => t.name === name)) void nativeTools?.reveal(name);
    else if (status?.code_apis?.some(t => t.name === name)) void restTools?.reveal(name);
    else void catalog?.reveal(name);
  }

  let rulePanel = $state<AutoApprovePanel>();
  let rules = $state.raw<McpAutoApproveRule[]>([]);

  let status = $state.raw<McpOttoServerStatus | null>(null);
  let loading = $state(false);
  let saving = $state(false);
  let loadError = $state<string | null>(null);
  let attach = $state.raw<McpSessionAttach | null>(null);
  let attachBusy = $state(false);
  let attachGeneration = 0;
  let attachError = $state<string | null>(null);
  const attachState = $derived(attachView(wsId, attach, attachError));
  // A global save refreshes status only. Follow it immediately for inheriting
  // workspaces and retain the effective value reported by older daemons.
  const sessionMode = $derived(attach?.code_mode_override === null
    ? status?.code_mode_default : attach?.code_mode);
  const workspaceMode = $derived(attach?.code_mode_override == null
    ? 'inherit' : attach.code_mode_override ? 'code' : 'classic');
  let gatewayTools = $state.raw<McpGatewayToolRow[]>([]);
  let gatewayLoading = $state(false);
  let gatewayError = $state<string | null>(null);
  let exposeOpen = $state(false);
  /** Bumped when the catalog switches change rules — the rules panel reloads. */
  let rulesRevision = $state(0);

  const isMcpAdmin = $derived(auth.can('mcp', 'admin'));
  const tools = $derived(status?.tools ?? []);
  // Global `mcp_require_approval_dangerous` — when off, nothing asks at all.
  const approvalsOn = $derived(status?.require_approval_dangerous ?? true);
  /** Every tool by category — the token picker in ExposePanel. */
  const allGroups = $derived(byCategory([...tools, ...(status?.code_apis ?? []).filter(op => op.enabled)]));
  const gatewayNames = $derived([...new Set(gatewayTools.map((tool) => tool.name))]);
  const shownGatewayNames = $derived(gatewayNames.slice(0, 60));
  const gatewayState = $derived(gatewayView(wsId, gatewayLoading, gatewayError, gatewayNames.length));

  let helpOpen = $state(false);
  const outage = $derived(loadError && !status);
  // An initial outage offers help before the setup drawer is open. Keep that
  // report (including its focused disclosure) in place across a catalog retry.
  let standaloneHelp = $state(false);
  function toggleReport(open: boolean): void {
    helpOpen = open;
    if (open && !exposeOpen) standaloneHelp = true;
  }
  let transport = $state<Transport>('unknown');
  let symptom = $state<Symptom>('unknown');
  let observation = $state<ClientObservation>({});
  let catalogRead = $state.raw<CatalogRead | null>(null);
  let lastSuccess: number | null = null;
  let catalogRequest = 0;

  async function load(): Promise<void> {
    const request = ++catalogRequest;
    const start = performance.now();
    loading = true;
    loadError = null;
    try {
      const next = await mcpCpApi.cpOttoServer();
      if (request !== catalogRequest) return;
      status = next;
      lastSuccess = Date.now();
      catalogRead = { elapsedMs: performance.now() - start, enabled: next.enabled, lastSuccess };
    } catch (e) {
      if (request !== catalogRequest) return;
      status = null;
      loadError = loadErrorText(e);
      catalogRead = { elapsedMs: performance.now() - start, enabled: null, lastSuccess };
    } finally {
      if (request === catalogRequest) loading = false;
    }
  }

  /** Resolves false when the save failed. The checkboxes here are one-way
   *  (`checked={…}`), so a failed save must put the clicked box back itself —
   *  otherwise it keeps showing a state the daemon never stored. */
  async function patch(body: Parameters<typeof mcpCpApi.cpUpdateOttoServer>[0]): Promise<boolean> {
    const request = ++catalogRequest;
    loading = false;
    saving = true;
    try {
      const next = await mcpCpApi.cpUpdateOttoServer(body);
      if (request === catalogRequest) status = { ...next, token: null };
      return true;
    } catch (e) {
      toastError('Couldn’t update the setting', e);
      return false;
    } finally {
      saving = false;
    }
  }

  async function afterRuleChange(): Promise<void> {
    rulesRevision++;
    await load();
  }

  /** One Retry for an outage: the catalog, the attach switch, the gateway
   *  tools and the rules panel reload together. */
  function retryAll(): void {
    rulesRevision++;
    void load();
    if (wsId) {
      void loadAttach(wsId);
      void loadGatewayTools(wsId);
    }
  }

  async function toggleEnabled(input: HTMLInputElement): Promise<void> {
    if (!(await patch({ enabled: !(status?.enabled ?? false) }))) input.checked = status?.enabled ?? false;
  }

  async function toggleDefault(input: HTMLInputElement): Promise<void> {
    if (!(await patch({ code_mode_default: input.checked }))) {
      input.checked = !!status?.code_mode_default;
    }
  }

  async function loadAttach(id: string): Promise<void> {
    const generation = ++attachGeneration;
    attach = null;
    attachError = null;
    try {
      const next = await mcpCpExtraApi.sessionAttach(id);
      if (wsId === id && generation === attachGeneration) attach = next;
    } catch (e) {
      if (wsId === id && generation === attachGeneration) attachError = loadErrorText(e);
    }
  }

  async function updateAttach(change: UpdateMcpSessionAttachReq, input: HTMLInputElement | HTMLSelectElement): Promise<void> {
    const id = wsId;
    if (!id || !attach || attachBusy) return;
    const reported = attach;
    const generation = ++attachGeneration;
    attachBusy = true;
    attachError = null;
    try {
      const next = await mcpCpExtraApi.setSessionAttach(id, change);
      if (wsId !== id || generation !== attachGeneration) return;
      attach = next;
      toasts.success(
        change.enabled !== undefined ? (next.attached ? 'Attached to sessions' : 'Detached from sessions')
          : (next.code_mode ? 'Code Mode enabled' : 'Classic tools enabled'),
        'Applies to sessions started from now on.',
      );
    } catch (e) {
      if (wsId !== id || generation !== attachGeneration) return;
      if ('checked' in input) input.checked = change.enabled !== undefined ? reported.attached : !!reported.code_mode;
      else input.value = workspaceMode;
      toastError('Couldn’t update session tools', e);
    } finally {
      if (wsId === id && generation === attachGeneration) attachBusy = false;
    }
  }

  let gatewaySeq = 0;
  let quietReads = 0;
  async function loadGatewayTools(id: string): Promise<void> {
    const seq = typeof gatewaySeq === 'undefined' ? 0 : ++gatewaySeq;
    const ok = () => wsId === id && (typeof gatewaySeq === 'undefined' || seq === gatewaySeq);
    gatewayLoading = true;
    gatewayError = null;
    try {
      const result = await mcpCpExtraApi.gatewayTools(id);
      if (ok()) gatewayTools = result.tools;
    } catch (e) {
      if (ok()) { gatewayTools = []; gatewayError = loadErrorText(e); }
    } finally {
      if (ok()) gatewayLoading = false;
    }
  }

  /** The settings, the attach switch or the gateway's tools changed elsewhere:
   *  the switches follow without a loading state. A save in progress here wins
   *  (its answer is newer), and a failed read keeps what is shown. */
  async function refreshQuietly(): Promise<void> {
    const id = wsId, read = ++quietReads;
    const request = catalogRequest, attachSeen = attachGeneration, gatewaySeen = gatewaySeq;
    const [s, a, g] = await Promise.allSettled([
      mcpCpApi.cpOttoServer(),
      id ? mcpCpExtraApi.sessionAttach(id) : Promise.reject(new Error('no workspace')),
      id ? mcpCpExtraApi.gatewayTools(id) : Promise.reject(new Error('no workspace')),
    ]);
    if (read !== quietReads) return; // a newer one is on its way or already here
    if (s.status === 'fulfilled' && request === catalogRequest && !saving && !loading) {
      status = s.value;
      loadError = null;
    }
    if (wsId !== id) return;
    if (a.status === 'fulfilled' && attachSeen === attachGeneration && !attachBusy) {
      attach = a.value;
      attachError = null;
    }
    if (g.status === 'fulfilled' && gatewaySeen === gatewaySeq && !gatewayLoading) {
      gatewayTools = g.value.tools;
      gatewayError = null;
    }
  }
  useResourceSync({ kinds: ['mcp_otto_server', 'mcp_auto_approve', 'mcp_server'], workspaceId: () => wsId, refetch: refreshQuietly, ignoreOwn: true });

  function copyGatewayTools(): void {
    void copyWithToast(gatewayNames.join('\n'), 'tool names');
  }

  $effect(() => {
    void refreshKey;
    void load();
  });

  $effect(() => {
    void refreshKey;
    const id = wsId;
    attachGeneration++; gatewaySeq++;
    attachBusy = false;
    attach = null;
    attachError = null;
    gatewayTools = [];
    gatewayError = null;
    gatewayLoading = false;
    if (id) {
      void loadAttach(id);
      void loadGatewayTools(id);
    }
  });

</script>

{#if outage}
  <!-- One outage, one line: the catalog, the attach switch, the gateway tools
       and the rules all come from the same daemon. -->
  <div data-testid="mcp-outage"><LoadState what="the MCP control plane" variant="compact" error={loadError} empty onretry={retryAll} /></div>
{/if}
{#if catalogRead && (outage || standaloneHelp)}
  <McpConnectionHelp read={catalogRead} bind:open={() => helpOpen, toggleReport} bind:transport bind:symptom bind:client={observation} />
{/if}
{#if !outage}
<div class="otto">
  {#snippet settings()}
  <details class="access" open={!viewport.isPhone || attachState === 'error'}>
    <summary data-testid="mcp-access-summary">
      Tool access
      {#if attachState === 'ready' && status}
        <span class="muted small">{attach?.attached ? (sessionMode ? 'Code Mode' : 'Classic') : 'Sessions off'} · External {status.enabled ? 'on' : 'off'}</span>
      {/if}
    </summary>
  <section class="hero">
    {#if status?.code_mode_default !== undefined}
      <label class="switchrow">
        <input type="checkbox" data-testid="mcp-code-mode" checked={status.code_mode_default}
          disabled={saving || !isMcpAdmin} onchange={e => void toggleDefault(e.currentTarget)} />
        <span class="switchcopy">
          <strong>Use Code Mode (v2) by default in all workspaces</strong>
          <span class="muted small">New sessions get search and execute. Workspace overrides, permissions and approvals still apply.</span>
        </span>
      </label>
    {/if}
    {#if attachState === 'error'}
      <LoadState what="the session-attach setting" variant="compact" error={attachError} empty onretry={() => wsId && void loadAttach(wsId)} />
    {:else if attachState === 'loading'}
      <LoadState what="the session-attach setting" variant="compact" loading empty rows={1} />
    {:else if attachState === 'ready' && attach}
      {#key wsId}
      <label class="switchrow">
        <input
          type="checkbox"
          data-testid="mcp-session-attach"
          checked={attach.attached}
          disabled={attachBusy || !isMcpAdmin}
          onchange={(event) => void updateAttach({ enabled: event.currentTarget.checked }, event.currentTarget)}
        />
        <span class="switchcopy">
          <strong>Give sessions in {ws.current?.name ?? 'this workspace'} Otto’s {sessionMode ? 'Code Mode tools' : 'read-only tools'}</strong>
          <span class="muted small">Changes apply when a session starts or restarts.</span>
        </span>
      </label>
      {#if status?.code_mode_default !== undefined && attach.code_mode_override !== undefined}
        <label class="workspace-mode">
          Tool mode for this workspace
          <select class="input" value={workspaceMode}
            disabled={attachBusy || !isMcpAdmin || !attach.attached}
            onchange={e => void updateAttach(e.currentTarget.value === 'inherit'
              ? { inherit_code_mode: true } : { code_mode: e.currentTarget.value === 'code' }, e.currentTarget)}>
            <option value="inherit">Use default ({status.code_mode_default ? 'Code Mode' : 'Classic'})</option>
            <option value="code">Code Mode (v2)</option>
            <option value="classic">Classic (v1)</option>
          </select>
        </label>
      {:else if status?.code_mode_default === undefined && attach.code_mode !== undefined}
        <label class="switchrow">
          <input type="checkbox" data-testid="mcp-code-mode" checked={attach.code_mode}
            disabled={attachBusy || !isMcpAdmin || !attach.attached}
            onchange={e => void updateAttach({ enabled: attach!.attached, code_mode: e.currentTarget.checked }, e.currentTarget)} />
          <span class="switchcopy">
            <strong>Use Code Mode (v2) in new sessions</strong>
            <span class="muted small">Agents get search and execute. Tool permissions and approvals still apply to each call. Turn off for the classic v1 list.</span>
          </span>
        </label>
      {/if}
      {/key}
    {:else}
      <p class="muted small">Select a workspace to manage session attachment.</p>
    {/if}

    <label class="switchrow">
      <input
        type="checkbox"
        data-testid="mcp-outward-enabled"
        checked={Boolean(status?.enabled)}
        disabled={saving || !status || !isMcpAdmin}
        onchange={(event) => void toggleEnabled(event.currentTarget)}
      />
      <span class="switchcopy">
        <strong>Let external clients use these tools</strong>
        <span class="muted small">Over stdio or HTTP with an access token. Tools that can change things start off and ask a person first; every call is audited.</span>
      </span>
    </label>
  </section>

  </details>
  {#if status?.code_native}
    <FindTool {status} reveal={revealTool} />
  {/if}
  {#if status?.code_native?.length}
    <CodeApiAccess bind:this={nativeTools} native operations={status.code_native} disabled={saving || !isMcpAdmin}
      save={code_native => patch({ code_native })} />
  {/if}
  {#if status?.code_apis?.length}
    <CodeApiAccess bind:this={restTools} operations={status.code_apis} disabled={saving || !isMcpAdmin}
      save={code_apis => patch({ code_apis })} />
  {/if}
  <AutoApprovePanel bind:this={rulePanel} {isMcpAdmin} {onaudit} onrules={(list) => (rules = list)}
    revision={rulesRevision + refreshKey} onchange={() => void load()} />
  {/snippet}

  {#if loading && !status}
    <LoadState what="Otto’s tools" loading empty rows={3} />
  {:else if status}
    <ToolCatalog bind:this={catalog} {tools} {patch} {settings} {rules} onrule={(id) => void rulePanel?.reveal(id)}
      reload={afterRuleChange} disabled={saving || !isMcpAdmin} {approvalsOn} />
  {/if}

  <section class="panel" data-testid="mcp-sessions-panel">
    <div class="tools-head">
      <h4 class="sec">What my sessions see</h4>
      {#if wsId}
        <div class="panel-actions">
          <button
            class="btn small"
            disabled={gatewayLoading || !gatewayNames.length}
            onclick={() => void copyGatewayTools()}
          >Copy</button>
          <button
            class="btn small"
            disabled={gatewayLoading}
            onclick={() => void loadGatewayTools(wsId!)}
          >{gatewayLoading ? 'Refreshing…' : 'Refresh'}</button>
        </div>
      {/if}
    </div>
    <p class="small" data-testid="mcp-builtin-tools">{builtInToolsLine(attachState, attach)}{#if attachState === 'ready' && attach?.attached && sessionMode} · New sessions receive <code>otto_search</code> and <code>otto_execute</code>.{:else} — Otto’s read-only tool server (<code>ottod mcp-tools</code>).{/if}</p>
    {#if gatewayState === 'no-workspace'}
      <p class="muted small">Select a workspace to inspect its gateway tools.</p>
    {:else if gatewayState === 'error'}
      <LoadState what="the gateway tools" variant="compact" error={gatewayError} empty onretry={() => wsId && void loadGatewayTools(wsId)} />
    {:else if gatewayState === 'loading'}<LoadState what="the gateway tools" variant="compact" loading empty rows={1} />
    {:else}
      <p class="small">Gateway tools from governed external servers: {gatewayNames.length}</p>
      {#if shownGatewayNames.length}
        <div class="gateway-list">
          {#each shownGatewayNames as name (name)}<code>{name}</code>{/each}
          {#if gatewayNames.length > shownGatewayNames.length}
            <span class="muted small">+{gatewayNames.length - shownGatewayNames.length} more</span>
          {/if}
        </div>
      {/if}
    {/if}
  </section>

  <div class="expose-wrap">
    <button
      class="disclose"
      data-testid="mcp-expose-toggle"
      aria-expanded={exposeOpen}
      onclick={() => { standaloneHelp = false; exposeOpen = !exposeOpen; }}
    >
      <span class:open={exposeOpen}><Icon name="chevronRight" noflip size={13} /></span>
      Connect an external client
    </button>
    {#if exposeOpen}
      {#if catalogRead}<McpConnectionHelp read={catalogRead} bind:open={helpOpen} bind:transport bind:symptom bind:client={observation} />{/if}
      <ExposePanel groups={allGroups} {isMcpAdmin} defaultCodeMode={status?.code_mode_default} />
    {/if}
  </div>
</div>
{/if}

<style>
  /* The gutter comes from the padded PageBody around it (McpPage). */
  .otto {
    display: flex;
    flex-direction: column;
    gap: 14px;
    max-width: var(--page-readable);
    box-sizing: border-box;
  }
  .access,
  .panel {
    display: flex;
    flex-direction: column;
    gap: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: 14px;
  }
  .access { display: block; padding: var(--sp-4) var(--sp-5); }
  .access summary { cursor: pointer; font-weight: 600; }
  .access summary span { margin-inline-start: var(--sp-4); font-weight: 400; }
  .hero { display: grid; gap: var(--sp-4); margin-block-start: var(--sp-4); }
  @media (pointer: coarse) { .access summary { line-height: 2; } }
  .switchrow {
    display: flex;
    align-items: flex-start;
    gap: 10px;
  }
  .workspace-mode {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-3);
    padding-inline-start: var(--sp-8);
    font-size: var(--fs-s);
  }
  .workspace-mode select { width: auto; max-width: 100%; }
  .switchrow > input {
    margin-top: 2px;
  }
  .switchcopy {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .switchcopy strong {
    font-size: var(--fs-m);
    color: var(--text);
  }
  .panel p {
    margin: 0;
  }
  .tools-head {
    display: flex;
    align-items: center;
    gap: 12px;
    justify-content: space-between;
  }
  .panel-actions,
  .gateway-list {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .gateway-list code {
    font-size: var(--fs-xs);
    padding: 2px 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
  }
  .expose-wrap {
    display: flex;
    flex-direction: column;
  }
  .disclose {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    cursor: pointer;
    font-weight: 600;
    text-align: start;
  }
  .disclose[aria-expanded='true'] {
    border-radius: var(--radius-m) var(--radius-m) 0 0;
  }
  .disclose span {
    display: inline-flex;
    transition: transform var(--dur-fast) ease;
  }
  .disclose span.open {
    transform: rotate(90deg);
  }
  .muted {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }

  @media (max-width: 640px) {
    .tools-head {
      align-items: stretch;
      flex-direction: column;
    }
    .panel-actions {
      align-self: flex-start;
    }
  }
</style>
