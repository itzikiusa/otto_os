<script lang="ts">
  import { untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  // Per-server discovered tools with their governance controls (enable,
  // require-approval, risk-label override) plus a governed tool tester: run a
  // tool with JSON arguments through the full invoke pipeline (optionally
  // dry-run) and see the decision + preview / content / pending-approval id.
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { toastError } from '../../lib/toastError';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { createToolFilter } from './toolFilter';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import type {
    McpInvokeResp,
    McpRiskLabel,
    McpServerDetail,
    McpToolView,
  } from '../../lib/api/types';
  import McpPill from './McpPill.svelte';
  import ToolReviewBadge from './ToolReviewBadge.svelte';
  import { mcpCpExtraApi } from './cp-api';
  import type { CapabilityDiff } from './toolCapabilityDiff';
  import { validateSavedArguments } from './catalogOps';
  import { homeMember } from './serverScope';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { mcpUiState } from './mcpUiState.svelte';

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
  let capabilityDiffs = $state.raw<Record<string, CapabilityDiff>>({});
  let toolQuery = $state('');
  let loading = $state(false);
  /** Failed load — inline with Retry, never the empty state. */
  let loadError = $state<string | null>(null);
  let busyTool = $state<Record<string, boolean>>({});
  const filterTools = createToolFilter();
  const filteredTools = $derived(filterTools(tools, toolQuery));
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
      if (typeof capabilityDiffs !== 'undefined') capabilityDiffs = {};
      return;
    }
    loading = true;
    tools = [];
    if (typeof capabilityDiffs !== 'undefined') capabilityDiffs = {};
    try {
      const diffsPromise =
        typeof mcpCpExtraApi !== 'undefined'
          ? mcpCpExtraApi.serverCapabilityDiffs(id).catch(() => null)
          : Promise.resolve(null);
      const [rows, diffsResp] = await Promise.all([mcpCpApi.cpTools(id), diffsPromise]);
      if (generation !== toolsGeneration || id !== selectedServerId) return;
      tools = rows;
      if (typeof capabilityDiffs !== 'undefined') capabilityDiffs = diffsResp?.diffs ?? {};
      loadError = null;
    } catch (e) {
      if (generation === toolsGeneration && id === selectedServerId) loadError = loadErrorText(e);
    } finally {
      if (generation === toolsGeneration && id === selectedServerId) loading = false;
    }
  }

  $effect(() => {
    void selectedServerId;
    void revision;
    void loadTools();
  });

  function replaceTool(t: McpToolView): void {
    tools = tools.map((x) => (x.id === t.id ? t : x));
  }

  async function patchTool(
    t: McpToolView,
    patch: {
      enabled?: boolean;
      require_approval?: boolean;
      risk_label?: McpRiskLabel;
      acknowledge?: boolean;
      expected_capability_hash?: string;
    },
  ): Promise<void> {
    if (busyTool[t.id] || (typeof destroyed === 'boolean' && destroyed)) return;
    const serverId = typeof selectedServerId === 'string' ? selectedServerId : undefined;
    busyTool = { ...busyTool, [t.id]: true };
    try {
      const reviewedHash =
        patch.expected_capability_hash ??
        (patch.acknowledge && typeof capabilityDiffs !== 'undefined'
          ? capabilityDiffs[t.name]?.new_hash
          : undefined);
      const body = reviewedHash ? { ...patch, expected_capability_hash: reviewedHash } : patch;
      const updated = await mcpCpApi.cpPatchTool(t.id, body as Parameters<typeof mcpCpApi.cpPatchTool>[1]);
      if ((typeof destroyed === 'boolean' && destroyed) || (serverId !== undefined && selectedServerId !== serverId)) return;
      replaceTool(updated);
      if (patch.acknowledge && typeof capabilityDiffs !== 'undefined' && capabilityDiffs[updated.name]) {
        const nextDiffs = { ...capabilityDiffs };
        delete nextDiffs[updated.name];
        capabilityDiffs = nextDiffs;
      }
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) {
        toastError('Couldn’t update tool', e);
        if (patch.acknowledge && typeof loadTools === 'function') {
          // Reload tools & latest capability diff if a second discovery raced approval (OT-24.02).
          void loadTools();
        }
      }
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
      const diffsResp =
        typeof mcpCpExtraApi !== 'undefined'
          ? await mcpCpExtraApi.serverCapabilityDiffs(id).catch(() => null)
          : null;
      if (!current()) return;
      tools = found;
      if (typeof capabilityDiffs !== 'undefined') capabilityDiffs = diffsResp?.diffs ?? {};
      loadError = null;
      toasts.success('Discovered tools', `${found.length} found`);
      ondiscovered?.();
    } catch (e) {
      if (current()) toastError('Couldn’t discover tools', e);
    } finally {
      if (current()) loading = false;
    }
  }

  // ---- tester ----
  let testToolName = $state('');
  let argsText = $state('{}');
  let dryRun = $state(true);
  let running = $state(false);
  let result = $state<McpInvokeResp | null>(null);
  let argError = $state<string | null>(null);
  let testerOpen = $state(false);

  // Restore / persist tester draft & pending invocation across Activity round-trips.
  $effect(() => {
    const w = wsId;
    const sid = selectedServerId;
    if (!w || !sid) return;
    const saved = untrack(() => mcpUiState.getTesterDraft(w, sid));
    untrack(() => {
      if (saved) {
        testToolName = saved.toolName;
        argsText = saved.argsText;
        dryRun = saved.dryRun;
        testerOpen = saved.testerOpen;
        result = saved.result;
      } else {
        testToolName = '';
        argsText = '{}';
        dryRun = true;
        result = null;
      }
      argError = null;
    });
  });

  $effect(() => {
    const w = wsId;
    const sid = selectedServerId;
    if (!w || !sid) return;
    mcpUiState.setTesterDraft(w, sid, {
      toolName: testToolName,
      argsText,
      dryRun,
      testerOpen,
      result,
    });
  });

  function clearTestResult(): void {
    result = null;
    argError = null;
  }

  // Default the tester to the first tool whenever the tool set changes.
  $effect(() => {
    if (tools.length && !tools.some((t) => t.name === testToolName)) {
      clearTestResult();
      testToolName = tools[0].name;
    }
  });

  function pretty(v: unknown): string {
    try {
      return JSON.stringify(v, null, 2);
    } catch {
      return String(v);
    }
  }

  async function run(): Promise<void> {
    const id = selectedServerId;
    if (!id || !testToolName || !can('invoke',testToolName)) return;
    const workspace = wsId, tool = testToolName, input = argsText, preview = dryRun;
    const current = () => workspace === wsId && id === selectedServerId
      && tool === testToolName && input === argsText && preview === dryRun;
    let args: unknown = {};
    argError = null;
    if (argsText.trim()) {
      const res = safeJsonParseResult<unknown>(argsText);
      if (!res.ok) {
        argError = `Arguments must be valid JSON: ${loadErrorText(res.error)}`;
        return;
      }
      args = res.value;
    }
    const selectedTool = tools.find((t) => t.name === testToolName);
    if (selectedTool?.input_schema) {
      const check = validateSavedArguments(testToolName, selectedTool.input_schema, args);
      if (!check.valid) {
        argError = `${check.summary} ${check.issues.map((i) => i.message).join(' ')}`;
        return;
      }
    }
    running = true;
    result = null;
    try {
      const response = await mcpCpApi.cpInvoke(id, testToolName, {
        arguments: args,
        dry_run: dryRun,
        workspace_id: wsId,
      });
      if (current()) result = response;
    } catch (e) {
      if (current()) toastError('Couldn’t invoke the tool', e);
    } finally {
      running = false;
    }
  }
</script>

<div class="tools" class:embedded>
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
      <McpPill kind="injection" value={server.injection_risk} />
      {#if tools.length > 0}
        <input
          type="search"
          dir="auto"
          class="tool-search"
          bind:value={toolQuery}
          placeholder="Filter tools…"
          aria-label="Filter tools"
        />
      {/if}
      <span class="grow"></span>
      <button class="btn small" onclick={() => void discover()} disabled={loading || !can('configure')} title={can('configure') ? undefined : NO_CONFIGURE}>
        {loading ? 'Discovering…' : 'Discover'}
      </button>
    {/if}
  </div>

  {#if !server}
    <EmptyState variant="panel" icon="server" title="No server selected" body="Add a server under External servers to manage its tools." />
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
        <div class="trow">
          <div class="tname">
            <span class="nm">{t.title || t.name}</span>
            <code class="code">{t.name}</code>
            {#if t.description}<span class="desc" title={t.description}>{t.description}</span>{/if}
            <ToolReviewBadge
              tool={t}
              capabilityDiff={capabilityDiffs[t.name] ?? null}
              busy={busyTool[t.id]}
              canConfigure={can('configure', t.name)}
              onacknowledge={() =>
                void patchTool(t, {
                  acknowledge: true,
                  ...(capabilityDiffs[t.name]?.new_hash
                    ? { expected_capability_hash: capabilityDiffs[t.name].new_hash }
                    : {}),
                })
              }
            />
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
              tone="success"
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
              tone="success"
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

    {#if embedded}
      <button
        class="tester-disclose"
        type="button"
        aria-expanded={testerOpen}
        onclick={() => (testerOpen = !testerOpen)}
      >
        <Icon name={testerOpen ? 'chevronDown' : 'chevronRight'} size={13} /> Test a tool
      </button>
    {/if}

    <!-- Tool tester -->
    {#if !embedded || testerOpen}
      <div class="tester">
      <div class="tester-head">
        <Icon name="play" size={13} />
        <span class="th">Tool tester</span>
        <span class="muted small">Runs through the governance pipeline (allowlist → policy → approval → execute).</span>
      </div>
      <div class="tester-body">
        <div class="tcontrols">
          <label class="picker">
            <span>Tool</span>
            <select bind:value={testToolName} onchange={clearTestResult}>
              {#each tools as t (t.id)}
                <option value={t.name}>{t.name}</option>
              {/each}
            </select>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={dryRun} onchange={clearTestResult} />
            <span>Dry run (preview only)</span>
          </label>
          <span class="grow"></span>
          <button class="btn primary small" onclick={() => void run()} disabled={running || !testToolName || !can('invoke',testToolName)}>
            {running ? 'Running…' : 'Run'}
          </button>
        </div>
        <label class="field">
          <span>Arguments (JSON)</span>
          <textarea dir="ltr" bind:value={argsText} oninput={clearTestResult} rows="4" class="mono" spellcheck="false"></textarea>
        </label>
        {#if argError}<p class="warn">{argError}</p>{/if}

        {#if result}
          <div class="result">
            <div class="rhead">
              <McpPill kind="decision" value={result.decision} />
              {#if result.dry_run}<Badge tone="info" label="Dry run" />{/if}
              {#if result.is_error}<Badge tone="bad" label="Tool error" />{/if}
              {#if result.reason}<span class="reason">{result.reason}</span>{/if}
            </div>
            {#if result.decision === 'pending_approval'}
              <div class="pending">
                <p>
                  <Icon name="clock" size={12} /> Pending approval — review it under <strong>Activity → Approvals</strong>, then return here and click <strong>Run</strong> to execute with these saved arguments.
                  {#if result.approval_id}<br />Approval id: <code class="code">{result.approval_id}</code>{/if}
                </p>
                <button class="btn small" type="button" onclick={() => router.go('mcp/activity')}>Review in Activity →</button>
              </div>
            {:else if result.preview !== undefined && result.preview !== null}
              <pre class="json">{pretty(result.preview)}</pre>
            {:else if result.content !== undefined && result.content !== null}
              <pre class="json">{pretty(result.content)}</pre>
            {:else}
              <p class="muted small">No content returned.</p>
            {/if}
          </div>
        {/if}
      </div>
      </div>
    {/if}
  {/if}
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
    width: 180px;
    max-width: 100%;
    height: 28px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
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
  .cell {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .pinned {
    color: var(--text-dim);
  }
  select,
  textarea {
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 4px 8px;
    font-size: var(--fs-m);
  }
  .tester {
    margin: 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .tools.embedded .tester {
    margin: 0 10px 10px;
  }
  .tester-disclose {
    align-self: flex-start;
    display: flex;
    align-items: center;
    gap: 4px;
    margin: 8px 10px;
    padding: 4px 0;
    border: none;
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .tester-head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px 12px;
    border-bottom: 1px solid var(--border);
    color: var(--text-dim);
  }
  .tester-head .th {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .tester-body {
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .tcontrols {
    display: flex;
    align-items: center;
    gap: 14px;
    flex-wrap: wrap;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field > span {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  textarea {
    width: 100%;
    resize: vertical;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .result {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    padding: 10px;
  }
  .rhead {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    margin-bottom: 8px;
  }
  .reason {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .json {
    margin: 0;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    word-break: break-word;
    max-height: 320px;
    overflow: auto;
    color: var(--text);
  }
  .pending {
    margin: 0;
    font-size: var(--fs-m);
    color: var(--warning);
  }
  .warn {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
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
