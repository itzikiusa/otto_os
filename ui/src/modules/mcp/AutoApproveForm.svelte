<script lang="ts">
  // New auto-approve rule: WHAT (one mutating tool, or every mutating tool in a
  // category) × WHERE (everywhere / one workspace / one agent session). An
  // irreversible tool needs the second explicit toggle; a category never
  // covers one. Every auto-approved call is still audited, naming the rule.
  import { untrack } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { api } from '../../lib/api/client';
  import { toastError } from '../../lib/toastError';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toasts } from '../../lib/toast.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { mcpCpExtraApi } from './cp-api';
  import { parseRuleFilter } from './toolCatalog';
  import { personalSlackTool, slackBotTool } from '../../lib/mcpApprovals';
  import type {
    McpAutoApproveList,
    McpAutoApproveScope,
    McpAutoApproveTargetKind,
    RuntimeSession,
  } from '../../lib/api/types';

  interface Props {
    catalog: McpAutoApproveList['categories'];
    /** Pre-selected target (e.g. opened from a catalog row). */
    preset?: { kind: McpAutoApproveTargetKind; target: string } | null;
    /** Pre-selected scope (e.g. "Approve & always allow…" from an approval
     *  card defaults to the requesting session, else its workspace). */
    presetScope?: {
      scope: McpAutoApproveScope;
      workspace_id?: string | null;
      session_id?: string | null;
      /** Shown when the session isn't in the current workspace's list. */
      session_label?: string | null;
    } | null;
    /** Modal title / primary label overrides (the approval-card flow also approves). */
    title?: string;
    saveLabel?: string;
    onclose: () => void;
    onsaved: () => void | Promise<void>;
  }
  let {
    catalog,
    preset = null,
    presetScope = null,
    title = 'New auto-approve rule',
    saveLabel = 'Create rule',
    onclose,
    onsaved,
  }: Props = $props();

  const init = untrack(() => preset);
  const initScope = untrack(() => presetScope);
  let kind = $state<McpAutoApproveTargetKind>(init?.kind ?? 'category');
  let category = $state(init?.kind === 'category' ? init.target : (untrack(() => catalog)[0]?.category ?? ''));
  let tool = $state(init?.kind === 'tool' ? init.target.replace(/^otto\./, '') : '');
  let scope = $state<McpAutoApproveScope>(initScope?.scope ?? 'global');
  let workspaceId = $state(initScope?.workspace_id ?? untrack(() => ws.currentId) ?? '');
  let sessionId = $state(initScope?.session_id ?? '');
  let name = $state('');
  let acknowledgedTool = $state('');
  const ackIrreversible = $derived(acknowledgedTool === tool);
  /** Narrowing for a per-tool rule: `controller_id=…, job=…`. */
  let onlyWhen = $state('');
  const argsMatch = $derived(kind === 'tool' ? parseRuleFilter(onlyWhen) : undefined);
  const personalSlack = $derived(kind === 'tool' && slackBotTool(tool) && (!!argsMatch?.slack_member_id || ['user', 'me'].includes(argsMatch?.as?.trim() ?? '')));
  let saving = $state(false);

  const allTools = $derived(
    catalog.flatMap((group) =>
      group.tools.map((t) => ({ ...t, bare: t.name.replace(/^otto\./, ''), category: group.category })),
    ),
  );
  const selectedTool = $derived(allTools.find((t) => t.bare === tool) ?? null);
  const irreversible = $derived(kind === 'tool' && !!selectedTool?.irreversible);
  const categoryGroup = $derived(catalog.find((group) => group.category === category) ?? null);
  const excluded = $derived((categoryGroup?.tools ?? []).filter((t) => t.irreversible));
  type RuleTool = McpAutoApproveList['categories'][number]['tools'][number];
  const personOnly = (t: RuleTool) => !!t.person_only || personalSlackTool(t.name);
  const canTarget = (t: RuleTool) => !personOnly(t) && (scope !== 'workspace' || t.workspace_eligible !== false);
  const covered = $derived((categoryGroup?.tools ?? []).filter((t) => !t.irreversible && canTarget(t)));
  const targetReady = $derived(kind === 'tool' ? !!selectedTool && canTarget(selectedTool) : covered.length > 0);

  // Fetch the workspace's structured threads only when the picker is open.
  let threads = $state.raw<RuntimeSession[]>([]);
  let threadLoading = $state(false);
  let threadError = $state<string | null>(null);
  let retry = $state(0);
  $effect(() => {
    const id = ws.currentId;
    void retry;
    threads = [];
    threadError = null;
    threadLoading = false;
    if (scope !== 'session' || !id) return;
    const request = new AbortController();
    threadLoading = true;
    api.get<RuntimeSession[]>(`/workspaces/${encodeURIComponent(id)}/runtime-sessions`, request.signal).then(
      (rows) => {
        if (request.signal.aborted) return;
        threads = rows.filter((s) => s.status !== 'closed');
        threadLoading = false;
      },
      (e) => {
        if (request.signal.aborted) return;
        threadLoading = false;
        threadError = loadErrorText(e);
      },
    );
    return () => request.abort();
  });
  // The preset session stays choosable even when it lives in another workspace.
  const sessions = $derived.by(() => {
    const list = ws.agentSessions.map((s) => ({ id: s.id, label: `${s.title} · ${s.provider}` }));
    for (const s of threads) list.push({ id: s.id, label: `Thread · ${s.title} · ${s.provider} · ${s.id.slice(-6)}` });
    const pre = initScope?.session_id;
    if (pre && !list.some((s) => s.id === pre)) list.unshift({ id: pre, label: initScope?.session_label ?? pre });
    return list;
  });
  const workspaces = $derived(ws.workspaces);

  const target = $derived(kind === 'category' ? category : tool);
  const scopeReady = $derived(
    scope === 'global' || (scope === 'workspace' && !!workspaceId) || (scope === 'session' && sessions.some((s) => s.id === sessionId)),
  );
  const canSave = $derived(targetReady && scopeReady && argsMatch !== null && !personalSlack && (!irreversible || ackIrreversible) && !saving);

  async function save(): Promise<void> {
    if (!canSave) return;
    saving = true;
    try {
      await mcpCpExtraApi.createAutoApprove({
        name: name.trim() || undefined,
        scope,
        workspace_id: scope === 'workspace' ? workspaceId : undefined,
        session_id: scope === 'session' ? sessionId : undefined,
        target_kind: kind,
        target,
        allow_irreversible: irreversible ? ackIrreversible : undefined,
        args_match: argsMatch ?? undefined,
      });
      toasts.success('Auto-approve rule created', kind === 'category' ? `${category} writes` : `otto.${tool}`);
      await onsaved();
      onclose();
    } catch (e) {
      toastError('Couldn’t create the rule', e);
    } finally {
      saving = false;
    }
  }

  function pickTool(e: MouseEvent): void {
    ctxMenu.showAt(
      e.currentTarget as HTMLElement,
      catalog.flatMap((group) => group.tools.map((t) => {
        const value = t.name.replace(/^otto\./, '');
        return {
          label: t.name,
          hint: personOnly(t) ? 'always asks' : t.irreversible ? 'irreversible' : group.category,
          searchText: group.category,
          title: personOnly(t) ? 'A person always decides this one' : undefined,
          checked: value === tool,
          disabled: personOnly(t),
          action: () => { tool = value; },
        };
      })),
      { filter: true, filterPlaceholder: 'Find a tool or category…', wide: true },
    );
  }
</script>

<Modal {title} width={560} {onclose}>
  <div class="form" data-testid="mcp-auto-approve-form">
    <fieldset class="field">
      <legend>What the rule covers</legend>
      <div class="seg">
        <label class="check">
          <input type="radio" name="aa-kind" value="category" bind:group={kind} />
          <span>Eligible writes in a category</span>
        </label>
        <label class="check">
          <input type="radio" name="aa-kind" value="tool" bind:group={kind} />
          <span>One tool</span>
        </label>
      </div>
      {#if kind === 'category'}
        <select bind:value={category} aria-label="Category" data-testid="mcp-auto-approve-category">
          {#each catalog as group (group.category)}
            <option value={group.category}>{group.category} ({group.tools.length})</option>
          {/each}
        </select>
        {#if categoryGroup}
          <span class="hint">
            Covers {covered.map((t) => t.name).join(', ') || 'no eligible tools'} and eligible tools added to {category} later.
          </span>
          {#if excluded.length}
            <span class="hint warn-text">
              Never covers the irreversible {excluded.map((t) => t.name).join(', ')} — those keep asking
              unless you add a rule for that one tool.
            </span>
          {/if}
        {/if}
      {:else}
        <button type="button" class="pick" aria-haspopup="menu" aria-label="Tool: {tool || 'none chosen'}" data-testid="mcp-auto-approve-tool" onclick={pickTool}>
          <span class="mono">{tool ? `otto.${tool}` : 'Choose a tool that can change things…'}</span>
          <Icon name="chevronDown" size={12} />
        </button>
      {/if}
    </fieldset>

    <fieldset class="field">
      <legend>Where</legend>
      <div class="seg">
        <label class="check">
          <input type="radio" name="aa-scope" value="global" bind:group={scope} />
          <span>Everywhere</span>
        </label>
        <label class="check">
          <input type="radio" name="aa-scope" value="workspace" bind:group={scope} />
          <span>One workspace</span>
        </label>
        <label class="check">
          <input type="radio" name="aa-scope" value="session" bind:group={scope} />
          <span>One agent session</span>
        </label>
      </div>
      {#if scope === 'workspace'}
        <select bind:value={workspaceId} aria-label="Workspace">
          <option value="" disabled>Choose a workspace…</option>
          {#each workspaces as w (w.id)}<option value={w.id}>{w.name}</option>{/each}
        </select>
        {#if !targetReady && target}
          {@const msg = 'No eligible calls in this workspace. Choose a different tool or scope.'}
          <span class="hint warn-text" use:announceShown={msg}>{msg}</span>
        {:else}
          <span class="hint">Only calls that act in this workspace, such as a PR on one of its repositories.</span>
        {/if}
      {:else if scope === 'session'}
        <LoadState what="threads" variant="compact" loading={threadLoading} error={threadError} empty={!sessions.length} onretry={() => retry++}>
          {#snippet emptyView()}
            <span class="hint">No agent sessions in {ws.current?.name ?? 'this workspace'}.</span>
          {/snippet}
          <select bind:value={sessionId} aria-label="Agent session">
            <option value="" disabled>Choose a session…</option>
            {#each sessions as s (s.id)}<option value={s.id}>{s.label}</option>{/each}
          </select>
          <span class="hint">Only calls made by this agent session. The rule is removed with the session.</span>
        </LoadState>
      {/if}
    </fieldset>

    <label class="field">
      <span>Name</span>
      <input dir="auto" bind:value={name} placeholder="Optional — shown in the audit trail" />
    </label>

    {#if kind === 'tool'}
      <label class="field">
        <span>Only when</span>
        <input dir="ltr" class="mono" bind:value={onlyWhen} aria-invalid={argsMatch === null || personalSlack}
          placeholder={slackBotTool(tool) ? 'Optional — e.g. channel=#daily' : 'Optional — e.g. controller_id=<id>, job=team/app'} data-testid="mcp-auto-approve-only" />
        {#if argsMatch === null}
          {@const msg = 'Enter each argument once as name=value, separated by commas.'}
          <span class="hint warn-text" use:announceShown={msg}>{msg}</span>
        {:else if personalSlack}
          {@const msg = 'For personal Slack actions, open the tool’s details and check its Slack approval rules.'}
          <span class="hint warn-text" use:announceShown={msg}>{msg}</span>
        {:else}
          <span class="hint">The call must match every name=value pair. Separate pairs with commas.</span>
        {/if}
      </label>
    {/if}
    {#if (kind === 'category' && category === 'Channels') || (kind === 'tool' && slackBotTool(tool))}
      <p class="hint">This form covers bot posts and reactions. To allow a personal channel, check the Slack tool’s approval rules.
        An omitted sender differs from as=bot. The channel names daily and #daily are distinct in an exact filter.
        To cover both spellings, check the tool’s Slack approval rules and choose its resolved channel.</p>
    {/if}

    {#if irreversible}
      <div class="danger-box" role="note">
        <strong>otto.{tool} is irreversible.</strong>
        <span>
          Nobody can undo it from Otto once it runs. Running it without asking needs this second,
          explicit confirmation.
        </span>
        <label class="check">
          <input type="checkbox" checked={ackIrreversible} onchange={(e) => acknowledgedTool = e.currentTarget.checked ? tool : ''} data-testid="mcp-auto-approve-ack" />
          <span>Run otto.{tool} without asking — I accept it cannot be undone</span>
        </label>
      </div>
    {/if}
    <p class="hint">Audit records each auto-approved call and the rule that allowed it.</p>
  </div>

  {#snippet footer()}
    <button class="btn" onclick={onclose} disabled={saving}>Cancel</button>
    <button class="btn primary" onclick={() => void save()} disabled={!canSave} title={canSave || saving ? undefined : 'Complete the fields above first'} data-testid="mcp-auto-approve-save">
      {saving ? 'Saving…' : saveLabel}
    </button>
  {/snippet}
</Modal>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 6px;
    border: none;
    margin: 0;
    padding: 0;
    min-width: 0;
  }
  .field > span,
  legend {
    font-size: var(--fs-s);
    color: var(--text-dim);
    padding: 0;
    margin-block-end: 2px;
  }
  .seg {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 14px;
  }
  input:not([type='radio']):not([type='checkbox']),
  select,
  .pick {
    width: 100%;
    box-sizing: border-box;
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 6px 8px;
    font-size: var(--fs-m);
  }
  /* WebKit drops a native select's padding: only `height` lines it up. */
  select,
  .pick {
    height: 32px;
  }
  .pick {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    text-align: start;
    cursor: pointer;
  }
  .pick span {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .warn-text {
    color: var(--warning);
  }
  .danger-box {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
    border-radius: var(--radius-s);
    border: 1px solid color-mix(in srgb, var(--danger) 40%, transparent);
    background: var(--danger-soft);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .danger-box strong {
    color: var(--danger);
  }
</style>
