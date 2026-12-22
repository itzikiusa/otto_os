<script lang="ts">
  // The Tools view's catalog of Otto's own tools (otto.*): one row per
  // category, collapsed ("Git · 5 of 10 on"), searchable — a search opens
  // every category it matches — and WINDOWED (ListWindow), so 299 tools never
  // mount at once. A tool row says its state in words (Off · Allowed · Asks
  // first · Runs without asking) and its description's first sentence; the
  // full text and the per-tool auto-approve switch are behind Details. The
  // category's ⋯ turns it all on / off and carries its auto-approve rule.
  import ToolSelection from './ToolSelection.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import type { McpAutoApproveRef, McpAutoApproveRule, McpOttoToolInfo, SlackMeTeam, UpdateMcpOttoServerReq } from '../../lib/api/types';
  import { mcpCpExtraApi } from './cp-api';
  import { tick, type Snippet } from 'svelte';
  import SlackAsMe from './SlackAsMe.svelte';
  import SlackRuleCheck from './SlackRuleCheck.svelte';
  import { slackAccounts } from './slackAsMe';
  import { matchingTools, catalogRows, firstSentence, toolApprovalApplies, toolState } from './toolCatalog';
  import { personalSlackTool, slackBotTool } from '../../lib/mcpApprovals';

  interface Props {
    tools: McpOttoToolInfo[];
    /** Saves through the page (it owns the status the catalog reads). */
    patch: (body: UpdateMcpOttoServerReq) => Promise<boolean>;
    /** After an auto-approve rule changed: reload the catalog and the rules. */
    reload: () => Promise<void>;
    disabled: boolean;
    approvalsOn: boolean;
    settings: Snippet;
    rules: McpAutoApproveRule[];
    onrule: (id: string) => void;
  }
  let { tools, patch, reload, disabled, approvalsOn, settings, rules, onrule }: Props = $props();

  let searchField: HTMLInputElement;

  export async function reveal(name: string) {
    filterInput = filter = name;
    await tick();
    searchField.focus({ preventScroll: true });
    searchField.scrollIntoView({ block: 'center' });
  }

  let filterInput = $state('');
  let filter = $state('');
  $effect(() => {
    const raw = filterInput;
    if (!raw.trim()) {
      filter = '';
      return;
    }
    const timer = setTimeout(() => {
      filter = raw;
    }, 120);
    return () => clearTimeout(timer);
  });
  let open = $state(new Set<string>());
  let busy = $state(false);
  let detailName = $state<string | null>(null);
  const toolByName = $derived(new Map(tools.map((t) => [t.name, t])));
  const ruleById = $derived(new Map(rules.map((r) => [r.id, r])));
  const detail = $derived(detailName ? (toolByName.get(detailName) ?? null) : null);

  // The person's connected Slack accounts: what "as you" means in a Slack
  // tool's Details, and whether a rule covers all of them. Read only then.
  let accounts = $state.raw<SlackMeTeam[] | null>(null);
  let accountsError = $state<string | null>(null);
  const needAccounts = $derived(
    (!!detail && slackBotTool(detail.name)) || tools.some((t) => t.auto_approved_by?.some((r) => r.slack_as_me?.mine)),
  );
  async function loadAccounts(): Promise<void> {
    accountsError = null;
    try {
      accounts = await slackAccounts();
    } catch (e) {
      accountsError = loadErrorText(e);
    }
  }
  $effect(() => {
    if (needAccounts) void loadAccounts();
  });

  // Precompute first-sentence descriptions once per tools list rather than per rendered row.
  const shortDescByName = $derived.by(() => {
    const map = new Map<string, string>();
    for (const t of tools) map.set(t.name, firstSentence(t.description));
    return map;
  });

  const rows = $derived(catalogRows(tools, open, filter));
  const enabledNames = $derived(new Set(tools.filter((t) => t.enabled).map((t) => t.name)));
  const scopeLabel = $derived(filter ? `Tools matching “${filter}”` : 'Entire catalog');
  const matches = $derived(matchingTools(tools, filter));
  const selected = $derived(matches.filter(t => t.enabled).length);
  const pendingSearch = $derived(filterInput.trim() !== filter.trim());
  const changing = $derived(tools.filter((t) => t.enabled && t.mutating).length);
  const lw = new ListWindow('.tc-row', { min: 60, overscan: 10, rowH: 52 });
  const win = $derived(lw.range(rows.length));
  const off = $derived(disabled || busy);

  function toggleOpen(cat: string): void {
    const next = new Set(open);
    if (next.has(cat)) next.delete(cat);
    else next.add(cat);
    open = next;
  }

  async function toggleTool(name: string, input: HTMLInputElement): Promise<void> {
    const next = new Set(enabledNames);
    if (next.has(name)) next.delete(name);
    else next.add(name);
    // One-way checkbox: a failed save puts it back.
    if (!(await patch({ tools: [...next] }))) input.checked = enabledNames.has(name);
  }

  async function setSelection(list: readonly McpOttoToolInfo[], enable: boolean, scope: string): Promise<void> {
    if (off || pendingSearch) return;
    const changed = list.filter(t => t.enabled !== enable);
    if (!changed.length) return;
    const writes = changed.filter(t => t.mutating).length;
    const action = enable ? 'Enable' : 'Disable';
    const before = tools;
    const message = enable
      ? `${writes} can change things. Existing approval rules still apply. This does not turn on external access or grant auto-approval.`
      : 'External clients lose access to these tools. Approval rules stay in place.';
    busy = true;
    try {
      const confirmed = await confirmer.ask(`${scope} · Otto server for all workspaces. ${message}`,
        { title: `${action} ${changed.length} ${changed.length === 1 ? 'tool' : 'tools'}?`, confirmLabel: action });
      if (!confirmed || disabled || tools !== before) return;
      const next = new Set(enabledNames);
      for (const t of changed) {
        if (enable) next.add(t.name);
        else next.delete(t.name);
      }
      await patch({ tools: [...next] });
    } finally {
      busy = false;
    }
  }

  const globalToolRule = (t: McpOttoToolInfo): McpAutoApproveRef | undefined =>
    t.auto_approved_by?.find((r) => r.scope === 'global' && r.target_kind === 'tool' && !r.narrowed);
  function globalCategoryRule(cat: string, list: McpOttoToolInfo[]): McpAutoApproveRef | undefined {
    for (const t of list) {
      const rule = t.auto_approved_by?.find((r) => r.scope === 'global' && r.target_kind === 'category' && r.target === cat);
      if (rule) return rule;
    }
    return undefined;
  }
  const otherRules = (t: McpOttoToolInfo): McpAutoApproveRef[] => (t.auto_approved_by ?? []).filter((r) => r.id !== globalToolRule(t)?.id);
  function ruleScope(rule: McpAutoApproveRef, full?: McpAutoApproveRule): string {
    if (rule.scope === 'workspace') return `Workspace · ${full?.workspace_name || rule.workspace_id}`;
    if (rule.scope === 'session') return `Session · ${full?.session_title || rule.session_id}`;
    return 'All workspaces';
  }
  async function showRule(id: string): Promise<void> {
    detailName = null;
    await tick();
    onrule(id);
  }

  async function confirmAuto(what: string, irreversible: boolean): Promise<boolean> {
    const first = await confirmer.ask(
      `Auto-approve ${what} everywhere? Agents and external clients can run matching calls without asking. Sensitive actions still require approval. Every call is audited.`,
      { title: 'Auto-approve', confirmLabel: 'Auto-approve', danger: true },
    );
    if (!first || !irreversible) return first;
    return confirmer.ask(`${what} is IRREVERSIBLE — nobody can undo it from Otto once it runs. Run it without asking anyway?`, {
      title: 'Irreversible tool',
      confirmLabel: 'Run without asking',
      danger: true,
    });
  }

  /** A global auto-approve rule for one tool (`target` a tool) or a
   *  category; a cancelled confirm or failed save restores `input`. */
  async function setRule(kind: 'tool' | 'category', target: string, rule: McpAutoApproveRef | undefined, on: boolean, what: string, irreversible: boolean, input?: HTMLInputElement): Promise<void> {
    if (on && !(await confirmAuto(what, irreversible))) {
      if (input) input.checked = false;
      return;
    }
    busy = true;
    try {
      if (on) await mcpCpExtraApi.createAutoApprove({ scope: 'global', target_kind: kind, target, allow_irreversible: irreversible ? true : undefined });
      else if (rule) await mcpCpExtraApi.deleteAutoApprove(rule.id);
      await reload();
    } catch (e) {
      if (input) input.checked = !!rule;
      toastError('Couldn’t update the setting', e);
    } finally {
      busy = false;
    }
  }

  function catMenu(e: MouseEvent, cat: string, list: McpOttoToolInfo[]): void {
    const subset = matchingTools(list, filter);
    const scope = filter ? `${cat} matching “${filter}”` : cat;
    const gated = list.some((t) => t.mutating && t.enabled);
    const rule = globalCategoryRule(cat, list);
    ctxMenu.showAt(
      e.currentTarget as Element,
      [
        { label: filter ? 'Turn matching tools on' : 'Turn all on', icon: 'check', disabled: off || pendingSearch, action: () => void setSelection(subset, true, scope) },
        { label: filter ? 'Turn matching tools off' : 'Turn all off', icon: 'x', disabled: off || pendingSearch, action: () => void setSelection(subset, false, scope) },
        ...(gated
          ? [
              { separator: true },
              {
                label: `Auto-approve eligible ${cat} writes`,
                checked: !!rule,
                disabled: off || !approvalsOn,
                title: 'Includes future tools in this category. Excludes irreversible and sensitive actions.',
                action: () => void setRule('category', cat, rule, !rule, `eligible ${cat} writes (including future tools)`, false),
              },
            ]
          : []),
      ],
      { align: 'end' },
    );
  }

  /** Markdown-ish descriptions: `inline code` renders as code. */
  const descParts = (text: string | null | undefined) =>
    (text ?? '').split('`').map((t, i) => ({ text: t, code: i % 2 === 1 })).filter((p) => p.text !== '');
  const stateTone = (s: string) => (s === 'Off' ? 'dim' : s === 'Allowed' || s === 'Asks first' ? '' : 'automatic');
</script>

<section class="catalog" aria-labelledby="mcp-tools-title" data-testid="mcp-tool-catalog">
  <div class="tc-head">
    <div class="tc-title">
      <h3 id="mcp-tools-title">Otto tools</h3>
      <span class="dim small" data-testid="mcp-tool-counts">{enabledNames.size} of {tools.length} on · {changing} can change things</span>
    </div>
    <progress class="coverage" value={enabledNames.size} max={Math.max(tools.length, 1)} aria-label="Enabled tools"></progress>
  </div>
  {@render settings()}
  <p class="dim small note">
    Enabled tools are available to agents and external clients. Otto records every call.
  </p>
  {#if !approvalsOn}
    <p class="warn" data-testid="mcp-approvals-globally-off">
      Default approvals are off. Sensitive actions and agent rules can still require confirmation.
    </p>
  {/if}
  <div class="selection-bar">
    <input dir="ltr" bind:this={searchField} class="input filter" type="search" placeholder="Search tools…" bind:value={filterInput} aria-label="Search tools" />
    <ToolSelection scope={scopeLabel} count={selected} total={matches.length} disabled={off || pendingSearch}
      change={all => void setSelection(matches, all, scopeLabel)} />
  </div>
  <div class="tc-list" {@attach lw.attach}>
    {#if win.top}<div style:height="{win.top}px" aria-hidden="true"></div>{/if}
    {#each rows.slice(win.start, win.end) as r (r.key)}
      {#if r.kind === 'cat'}
        <div class="tc-row tc-cat" data-testid="mcp-cat-{r.cat}">
          <button class="tc-fold" aria-expanded={r.open} disabled={!!filter.trim()} onclick={() => toggleOpen(r.cat)}>
            <Icon name={r.open ? 'chevronDown' : 'chevronRight'} size={12} />
            <span class="grp-name">{r.cat}</span>
            <span class="dim small">{r.on} of {r.total} on</span>
          </button>
          {#if r.open}
            <ToolSelection scope={r.cat} compact count={r.subsetOn} total={r.subset.length}
              disabled={off || pendingSearch} change={all => void setSelection(r.subset, all, filter ? `${r.cat} matching “${filter}”` : r.cat)} />
          {/if}
          <button class="icon-btn" aria-label="{r.cat}: turn on, off or auto-approve" title="{r.cat}: turn on, off or auto-approve" onclick={(e) => catMenu(e, r.cat, r.tools)}>
            <Icon name="more" size={14} />
          </button>
        </div>
      {:else}
        {@const t = r.tool}
        {@const state = toolState(t, approvalsOn, accounts)}
        <div class="tc-row tc-tool">
          <input type="checkbox" checked={t.enabled} disabled={off} aria-label="Agents may use {t.name}" onchange={(event) => void toggleTool(t.name, event.currentTarget)} />
          <span class="t-meta">
            <span class="t-name"><span class="mono">{t.name}</span>{#if t.mutating}<span class="mut">can change things</span>{/if}</span>
            <span class="t-desc">{shortDescByName.get(t.name) ?? ''}</span>
            <span class="compact-state">{state}</span>
          </span>
          <span class="t-state {stateTone(state)}">{state}</span>
          <button class="icon-btn" aria-label="Details for {t.name}" title="Details" data-testid="mcp-tool-details-{t.name}" onclick={() => (detailName = t.name)}>
            <Icon name="info" size={14} />
          </button>
        </div>
      {/if}
    {/each}
    {#if win.bottom}<div style:height="{win.bottom}px" aria-hidden="true"></div>{/if}
  </div>
  {#if filter.trim() && !rows.length}<p class="dim small">No tools match “{filter}”.</p>{/if}
</section>

{#if detail}
  {@const own = globalToolRule(detail)}
  {@const bot = slackBotTool(detail.name)}
  {@const personal = personalSlackTool(detail.name)}
  <Modal title={detail.name} width={560} onclose={() => (detailName = null)}>
    {#if bot}
      <p class="t-full">{detail.name.endsWith('slack_react') ? 'Add an emoji reaction to a Slack message.' : 'Post a message or reply in a Slack thread.'}</p>
    {:else}
      <p class="t-full">{#each descParts(detail.description) as part, i (i)}{#if part.code}<code>{part.text}</code>{:else}{part.text}{/if}{/each}</p>
    {/if}
    <p class="dim small">{toolState(detail, approvalsOn, accounts)}{detail.mutating ? ' · can change things' : ' · read-only'}{detail.irreversible ? ' · irreversible' : ''}</p>
    {#if personal}
      <p class="small">Agents need your approval every time they use this tool.</p>
    {:else if detail.person_only}
      <p class="small">Agents need your approval every time they use this tool.</p>
    {/if}
    {#if detail.mutating && detail.enabled && (!(personal || detail.person_only) || own)}
      {#if bot}
        <SlackAsMe tool={detail} botRule={own} {approvalsOn} {accounts} {accountsError} {reload} disabled={off}
          onretry={() => void loadAccounts()}
          onbot={(on) => void setRule('tool', detail.name, own, on, `${detail.name} as the bot`, false)} />
      {:else}
        <label class="ask-toggle" title="This rule applies in all workspaces. Other rules remain in effect.">
          <input type="checkbox" data-testid="mcp-auto-{detail.name}" checked={!!own} disabled={off || !toolApprovalApplies(detail.name, approvalsOn)}
            onchange={(event) => void setRule('tool', detail.name, own, event.currentTarget.checked, detail.name, !!detail.irreversible, event.currentTarget)} />
          <span>Auto-approve eligible calls in all workspaces</span>
        </label>
      {/if}
      {#if bot && !disabled}
        <SlackRuleCheck tool={detail.name} onsaved={reload} />
      {/if}
      {#each otherRules(detail).filter((r) => !(r.slack_as_me?.mine && r.slack_as_me.everywhere)) as rule (rule.id)}
        {@const full = ruleById.get(rule.id)}
        <div class="rule-info small">
          <button class="link" disabled={!full} onclick={() => void showRule(rule.id)}>{rule.name} <Icon name="chevronRight" size={12} /></button>
          <span>{ruleScope(rule, full)}{rule.slack_as_me ? (rule.slack_as_me.mine ? ' · As you' : ' · As another person') : bot && full ? ' · Bot only' : ''}</span>
          {#if rule.slack_as_me?.everywhere}
            <span>Every channel and direct message</span>
          {:else if full?.args_match}
            {#each Object.entries(full.args_match) as [key, value]}
              <span>{key === 'slack_bot_channel_id' ? 'Resolved channel' : key} = <bdi>{value}</bdi></span>
            {/each}
          {:else if rule.narrowed}
            <span>Argument restrictions unavailable</span>
          {/if}
        </div>
      {/each}
    {/if}
  </Modal>
{/if}

<style>
  .catalog {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    min-inline-size: 0;
  }
  .tc-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--sp-4) var(--sp-5);
  }
  .tc-title {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: var(--sp-2) var(--sp-5);
  }
  h3 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .coverage { accent-color: var(--accent-solid); block-size: 8px; flex: 1; min-inline-size: 100px; }
  .selection-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 16px;
  }
  .selection-bar > :global(.selection) { flex: auto; }
  .filter {
    flex: 2 1 240px;
    min-inline-size: 0;
  }
  .note,
  .warn {
    margin: 0;
  }
  .warn {
    font-size: var(--fs-m);
    color: var(--warning);
    background: var(--warning-soft);
    border-radius: var(--radius-s);
    padding: var(--sp-4) var(--sp-5);
  }
  .tc-list {
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  /* Every row is one pitch (52 px): the window measures one and trusts it. */
  .tc-row {
    display: flex;
    align-items: center;
    gap: var(--sp-5);
    block-size: 52px;
    box-sizing: border-box;
    padding-inline: var(--sp-5) var(--sp-3);
    border-block-end: 1px solid var(--separator);
    min-inline-size: 0;
  }
  .tc-cat {
    background: var(--surface);
  }
  .tc-tool:hover {
    background: var(--hover);
  }
  .tc-fold {
    flex: 1;
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    min-inline-size: 0;
    block-size: 100%;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .tc-fold:disabled {
    cursor: default;
  }
  .grp-name {
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .t-meta {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    min-inline-size: 0;
  }
  .t-name {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    font-size: var(--fs-m);
    min-inline-size: 0;
  }
  .t-desc {
    font-size: var(--fs-s);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mut {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .t-state {
    flex: none;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .compact-state {
    display: none;
  }
  .t-state.automatic {
    color: var(--warning);
    font-weight: 600;
  }
  .t-state.dim {
    color: var(--text-dim);
  }
  .t-full {
    margin-block-start: 0;
    overflow-wrap: anywhere;
    line-height: 1.5;
  }
  .t-full code {
    font-size: var(--fs-xs);
    padding: 0 var(--sp-2);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .ask-toggle {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    cursor: pointer;
  }
  .rule-info {
    display: grid;
    gap: var(--sp-2);
    margin-block-start: var(--sp-4);
    padding-block-start: var(--sp-4);
    border-block-start: 1px solid var(--border);
    overflow-wrap: anywhere;
  }
  .rule-info button {
    background: transparent;
    padding: 0;
    border: none;
    color: var(--accent-text);
    cursor: pointer;
    font-weight: 600;
    text-align: start;
    white-space: normal;
    overflow-wrap: anywhere;
    justify-self: start;
  }
  .mono {
    font-family: var(--font-mono);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dim {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }
  @media (max-width: 640px) {
    .tc-fold { flex-wrap: wrap; gap: 2px; align-content: center; }
    .tc-fold .grp-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-inline-size: calc(100% - 18px); }
    .tc-fold .small { flex-basis: 100%; padding-inline-start: 14px; }
    .filter {
      flex-basis: 100%;
    }
    .t-state, .t-desc, .mut {
      display: none;
    }
    .compact-state {
      display: block;
      color: var(--text-dim);
      font-size: var(--fs-s);
    }
  }
  @media (pointer: coarse) {
    .ask-toggle, .rule-info button { min-block-size: 44px; }
    .tc-row {
      block-size: 56px;
    }
  }
</style>
