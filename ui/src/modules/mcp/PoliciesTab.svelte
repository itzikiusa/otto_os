<script lang="ts">
  import { onDestroy } from 'svelte';
  import { latestOnly } from '../../lib/latest';
  import { toastError } from '../../lib/toastError';
  // Policy-as-code rules (global + this workspace). List / create / edit /
  // delete, export the whole ruleset to JSON, import a ruleset (append or
  // replace), and an Evaluate preview that shows the decision a (server, tool)
  // would get under the current rules.
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { plural } from '../../lib/plural';
  import { loadErrorText } from '../../lib/loadError';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { downloadJson } from '../../lib/components/exporters';
  import type {
    CreateMcpPolicyReq,
    McpPolicy,
    McpServerDetail,
  } from '../../lib/api/types';
  import McpPill from './McpPill.svelte';
  import PolicyForm from './PolicyForm.svelte';
  import { policyTouches } from './serverRules';
  import { normalizePolicyTrace, traceOutcomeTone, type McpEvaluateWithTrace } from './policyTrace';

  interface Props {
    wsId: string;
    servers: McpServerDetail[];
    /** On a server's own page: the rules that can decide its calls. The whole
     *  ruleset (export, import) stays with every server's. */
    server?: McpServerDetail;
    /** A rule was added, changed or removed here. */
    onsaved?: () => void;
  }
  let { wsId, servers, server, onsaved }: Props = $props();

  let policies = $state.raw<McpPolicy[]>([]);
  const visible = $derived.by(() => {
    const own = server;
    return own ? policies.filter((p) => policyTouches(p, own)) : policies;
  });
  let loading = $state(false);
  /** Failed load — inline with Retry, never the empty state. */
  let loadError = $state<string | null>(null);
  let editing = $state<McpPolicy | null>(null);
  let formOpen = $state(false);

  // A workspace switch mid-load must not show (or let you edit) the previous
  // workspace's policies under the new one.
  const loads = latestOnly();
  async function load(): Promise<void> {
    const t = loads.begin();
    const id = wsId;
    loading = true;
    try {
      const rows = await mcpCpApi.cpPolicies(id);
      if (!t.current) return;
      policies = rows;
      loadError = null;
    } catch (e) {
      if (!t.current) return;
      loadError = loadErrorText(e);
    } finally {
      if (t.current) loading = false;
    }
  }

  $effect(() => {
    void wsId;
    void load();
  });

  // Rules written from another window or device (`mcp_policy`): re-read. A
  // rule being edited here that was deleted there closes with a notice.
  let removedNotice = $state(false);
  useResourceSync({
    kinds: ['mcp_policy'],
    workspaceId: () => wsId,
    refetch: () => load(),
    openId: () => (formOpen ? editing?.id : null),
    has: (id) => policies.some((p) => p.id === id),
    onOpenDeleted: () => { formOpen = false; editing = null; removedNotice = true; },
  });

  function openNew(): void {
    editing = null;
    formOpen = true;
  }
  function openEdit(p: McpPolicy): void {
    editing = p;
    formOpen = true;
  }

  const removingPolicyIds = new Set<string>();
  async function remove(p: McpPolicy): Promise<void> {
    if (removingPolicyIds.has(p.id)) return;
    removingPolicyIds.add(p.id);
    const targetWs = wsId;
    try {
      if (!(await confirmer.ask(`Delete policy "${p.name}"?`, { title: 'Delete policy', danger: true, confirmLabel: 'Delete' })))
        return;
      if (destroyed || wsId !== targetWs) return;
      await mcpCpApi.cpDeletePolicy(p.id);
      if (destroyed) return;
      toasts.success('Policy deleted', p.name);
      onsaved?.();
      if (wsId === targetWs) await load();
    } catch (e) {
      if (!destroyed) toastError('Couldn’t delete', e);
    } finally {
      removingPolicyIds.delete(p.id);
    }
  }

  async function exportJson(): Promise<void> {
    try {
      const doc = await mcpCpApi.cpExportPolicies();
      const filename = `mcp-policies-${new Date().toISOString().slice(0, 10)}.json`;
      if (!(await downloadJson(doc, filename))) return;
      toasts.success('Exported policies', filename);
    } catch (e) {
      toastError('Couldn’t export', e);
    }
  }

  // ---- import ----
  let importOpen = $state(false);
  let importText = $state('');
  let importReplace = $state(false);
  let importing = $state(false);

  async function doImport(): Promise<void> {
    const parsedRes = safeJsonParseResult<unknown>(importText);
    if (!parsedRes.ok) {
      toastError('Invalid JSON', parsedRes.error);
      return;
    }
    const parsed: unknown = parsedRes.value;
    // Accept either the exported {version, policies} doc or a bare policies array.
    const list = Array.isArray(parsed)
      ? parsed
      : (parsed && typeof parsed === 'object' ? (parsed as { policies?: unknown }).policies ?? [] : null);
    if (!Array.isArray(list)) {
      toasts.error('Expected a policies array or an exported {version, policies} document');
      return;
    }
    if (importing) return;
    const replace = importReplace;
    importing = true;
    try {
      if (replace) {
        // Replacement is instance-wide, even if this workspace's list is empty.
        const affected = await mcpCpApi.cpPolicies();
        const workspaces = new Set(affected.flatMap((rule) => rule.workspace_id ? [rule.workspace_id] : []));
        const globals = affected.filter((rule) => !rule.workspace_id).length;
        if (!(await confirmer.ask(
          `Replace all ${affected.length} existing rules across every workspace with ${list.length} imported rules? This deletes ${globals} global rules and the rules in ${workspaces.size} workspaces.`,
          { title: 'Replace policy rules everywhere', danger: true, confirmLabel: 'Replace all rules' },
        ))) return;
      }
      const res = await mcpCpApi.cpImportPolicies({
        policies: list as CreateMcpPolicyReq[],
        replace,
      });
      toasts.success(
        'Policies imported',
        `${res.imported} imported${res.replaced ? ' (replaced existing)' : ''}`,
      );
      importOpen = false;
      importText = '';
      await load();
    } catch (e) {
      toastError('Couldn’t import', e);
    } finally {
      importing = false;
    }
  }

  // ---- evaluate preview ----
  let evalServerId = $state('');
  let evalTool = $state('');
  let evalResult = $state.raw<McpEvaluateWithTrace | null>(null);
  let evaluating = $state(false);
  let evalSeq = 0;
  let destroyed = false;
  const evalTrace = $derived(evalResult ? normalizePolicyTrace(evalResult) : []);

  onDestroy(() => {
    destroyed = true;
    evalSeq++;
  });

  $effect(() => {
    void wsId;
    evalSeq++;
    evaluating = false;
    if (server) {
      if (evalServerId !== server.id) evalResult = null;
      evalServerId = server.id;
    } else if (!servers.some((s) => s.id === evalServerId)) {
      evalServerId = servers[0]?.id ?? '';
      evalResult = null;
    }
  });

  async function evaluate(): Promise<void> {
    // The button is disabled until both are set (components.md: a field
    // error is inline, never a toast) — this is only a guard.
    const targetWs = wsId;
    const targetServer = evalServerId;
    const tool = evalTool.trim();
    if (!targetServer || !tool) return;
    const seq = ++evalSeq;
    evaluating = true;
    evalResult = null;
    try {
      const res = await mcpCpApi.cpEvaluate({
        server_id: targetServer,
        tool,
        workspace_id: targetWs,
      });
      if (destroyed || seq !== evalSeq || wsId !== targetWs || evalServerId !== targetServer) return;
      evalResult = res;
    } catch (e) {
      if (!destroyed && seq === evalSeq && wsId === targetWs) toastError('Couldn’t evaluate', e);
    } finally {
      if (!destroyed && seq === evalSeq) evaluating = false;
    }
  }

  function matchSummary(m: unknown): string {
    if (!m || typeof m !== 'object') return 'any';
    const entries = Object.entries(m as Record<string, unknown>);
    if (entries.length === 0) return 'any';
    return entries.map(([k, v]) => `${k}=${typeof v === 'object' ? JSON.stringify(v) : String(v)}`).join('  ');
  }
</script>

<div class="pol">
  <div class="bar">
    <span class="count">{plural(visible.length, 'rule')}</span>
    <span class="grow"></span>
    {#if !server}
    <button class="btn small" onclick={() => void exportJson()}><Icon name="arrowDown" size={13} /> Export</button>
    <button class="btn small" onclick={() => (importOpen = !importOpen)}><Icon name="arrowUp" size={13} /> Import</button>
    {/if}
    <button class="btn small" class:primary={!server && policies.length > 0} onclick={openNew}><Icon name="plus" size={13} /> New policy</button>
  </div>

  {#if importOpen}
    <div class="import-panel">
      <textarea dir="ltr" aria-label="Policies JSON to import"
        bind:value={importText}
        style:--min-rows={8}
        class="mono grow"
        spellcheck="false"
        placeholder={'Paste an exported {"version":1,"policies":[…]} document or a bare [ … ] array'}
      ></textarea>
      <div class="import-actions">
        <label class="check">
          <input type="checkbox" bind:checked={importReplace} />
          <span>Replace all existing rules</span>
        </label>
        <span class="grow"></span>
        <button class="btn small" onclick={() => (importOpen = false)}>Cancel</button>
        <button class="btn primary small" onclick={() => void doImport()} disabled={importing}>
          {importing ? 'Importing…' : 'Import'}
        </button>
      </div>
    </div>
  {/if}

  <!-- Evaluate preview -->
  <div class="evaluate">
    <div class="eval-row">
      <Icon name="gauge" size={14} />
      <span class="el">Evaluate</span>
      {#if !server}
      <select aria-label="Server to evaluate" bind:value={evalServerId}>
        {#if servers.length === 0}<option value="">No servers</option>{/if}
        {#each servers as s (s.id)}<option value={s.id}>{s.name}</option>{/each}
      </select>
      {/if}
      <input dir="ltr" aria-label="Tool name to evaluate" bind:value={evalTool} placeholder="tool name" class="mono" />
      <button
        class="btn small"
        onclick={() => void evaluate()}
        disabled={evaluating || servers.length === 0 || !evalServerId || !evalTool.trim()}
        title={!evalTool.trim() ? 'Enter a tool name to preview its decision' : undefined}
      >
        {evaluating ? '…' : 'Preview decision'}
      </button>
      {#if evalResult}
        {@const verdict = evalResult.final_decision ?? evalResult.policy_decision}
        <McpPill kind="decision" value={verdict === 'allow' ? 'allowed' : verdict} />
        <McpPill kind="risk" value={evalResult.risk_label} small />
        <McpPill kind="injection" value={evalResult.injection_risk} small />
        {#if evalResult.reason}<span class="reason">{evalResult.reason}</span>{/if}
      {/if}
    </div>
    {#if evalTrace.length > 0}
      <ol class="trace" aria-label="Governance pipeline trace" data-testid="mcp-policy-trace">
        {#each evalTrace as step, i (`${step.stage}:${i}`)}
          <li class="trace-step tone-{traceOutcomeTone(step.outcome)}" title={step.detail}>
            <span class="trace-stage">{step.stage}</span>
            <span class="trace-outcome">{step.outcome}</span>
            {#if step.detail}<span class="trace-detail">{step.detail}</span>{/if}
          </li>
          {#if i < evalTrace.length - 1}
            <li class="trace-sep" aria-hidden="true">→</li>
          {/if}
        {/each}
      </ol>
    {/if}
  </div>

  {#if removedNotice}
    <Notice title="Rule deleted" ondismiss={() => (removedNotice = false)}>The rule you were editing was deleted elsewhere.</Notice>
  {/if}
  <LoadState what="policies" {loading} error={loadError} empty={visible.length === 0} onretry={() => void load()}>
    {#snippet emptyView()}
      <EmptyState icon="split" title="No policy rules yet" body="Without rules, calls fall through to allowlists and per-tool permission." actionLabel="Create a policy" onaction={openNew} />
    {/snippet}
    <div class="grid">
      <div class="thead">
        <span>Name</span>
        <span>Scope</span>
        <span class="num">Prio</span>
        <span>Effect</span>
        <span>Match</span>
        <span>On</span>
        <span></span>
      </div>
      {#each visible as p (p.id)}
        <div class="prow">
          <div class="pname">
            <span class="nm">{p.name}</span>
            {#if p.reason}<span class="desc" title={p.reason}>{p.reason}</span>{/if}
          </div>
          <!-- `.cl`: the column name, announced on every row and shown inline once
               the header row is hidden (phone). -->
          <span class="cell"><span class="cl">Scope</span><span class="scope">{p.workspace_id == null ? 'Global' : 'Workspace'}</span></span>
          <span class="cell num"><span class="cl">Priority</span>{p.priority}</span>
          <span class="cell"><span class="cl">Effect</span><McpPill kind="decision" value={p.effect === 'allow' ? 'allowed' : p.effect === 'deny' ? 'denied' : p.effect === 'require_approval' ? 'pending_approval' : 'dry_run'} small /></span>
          <span class="cell mono match-cell"><span class="cl">Match</span><span class="match" title={matchSummary(p.match)}>{matchSummary(p.match)}</span></span>
          <span class="cell"><span class="cl">Enabled</span>{#if p.enabled}<Icon name="check" size={14} /><span class="sr-only">On</span>{:else}<span class="off">Off</span>{/if}</span>
          <span class="cell actions">
            <button class="btn small" onclick={() => openEdit(p)}>Edit</button>
            <button class="btn small danger" onclick={() => void remove(p)}>Delete…</button>
          </span>
        </div>
      {/each}
    </div>
  </LoadState>
</div>

{#if formOpen}
  <PolicyForm
    {wsId}
    policy={editing}
    onclose={() => (formOpen = false)}
    {server}
    onsaved={() => { onsaved?.(); void load(); }}
  />
{/if}

<style>
  .pol {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px 14px;
    border-bottom: 1px solid var(--border);
  }
  .count {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .grow {
    flex: 1;
  }
  .import-panel {
    padding: 10px 14px;
    border-bottom: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    gap: 8px;
    background: var(--surface);
  }
  .import-actions {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .evaluate {
    padding: 10px 14px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .eval-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    color: var(--text-dim);
  }
  .eval-row .el {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .reason {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .trace {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    display: flex;
    align-items: stretch;
    flex-wrap: wrap;
    gap: 6px;
  }
  .trace-step {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    min-width: 110px;
    max-width: 240px;
  }
  .trace-step.tone-ok { border-color: color-mix(in srgb, var(--success) 40%, transparent); }
  .trace-step.tone-warn { border-color: color-mix(in srgb, var(--warning) 45%, transparent); }
  .trace-step.tone-bad { border-color: color-mix(in srgb, var(--danger) 45%, transparent); }
  .trace-stage { font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: .06em; color: var(--text-dim); }
  .trace-outcome { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .trace-step.tone-ok .trace-outcome { color: var(--success); }
  .trace-step.tone-warn .trace-outcome { color: var(--warning); }
  .trace-step.tone-bad .trace-outcome { color: var(--danger); }
  .trace-detail { font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; }
  .trace-sep { display: flex; align-items: center; color: var(--text-dim); font-size: var(--fs-s); }
  .grid {
    overflow: auto;
  }
  .thead,
  .prow {
    display: grid;
    grid-template-columns: minmax(180px, 1.6fr) 90px 50px 120px minmax(160px, 1.6fr) 50px 130px;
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
  .prow {
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
  }
  .prow:hover {
    background: var(--hover);
  }
  .num {
    text-align: end;
  }
  /* `.cell` is a flex box — text-align doesn't move its content. */
  .cell.num {
    justify-content: flex-end;
  }
  .pname {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .pname .nm {
    font-size: var(--fs-m);
    font-weight: 600;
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
    gap: 6px;
    min-width: 0;
  }
  .scope {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .match {
    min-width: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .off {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .actions {
    gap: 4px;
  }
  select,
  input,
  textarea {
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 6px 8px;
    font-size: var(--fs-m);
  }
  select {
    height: 32px;
  }
  textarea {
    width: 100%;
    resize: vertical;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .check {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .cl {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }

  /* Phone: the header row goes; each rule stacks — name across the top, then
     labelled cells two to a line, actions at the end (as ToolsTab does). */
  @media (max-width: 640px) {
    .thead {
      display: none;
    }
    .prow {
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 6px 12px;
    }
    .pname,
    .match-cell,
    .actions {
      grid-column: 1 / -1;
    }
    .cell.num {
      justify-content: flex-start;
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
