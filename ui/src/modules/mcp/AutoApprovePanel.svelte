<script lang="ts">
  // Auto-approve rules: the explicit, opt-in list of mutating otto.* tools that
  // run WITHOUT a per-call approval — per tool or per category, everywhere / in
  // one workspace / for one agent session. Off by default; every auto-approved
  // call is still audited ("Auto approved", naming the rule). Irreversible
  // tools need a per-tool rule plus a second confirmation.
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { toastError } from '../../lib/toastError';
  import { auth } from '../../lib/stores/auth.svelte';
  import { isReaction } from './slackAsMe';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import type { McpAutoApproveList, McpAutoApproveRule } from '../../lib/api/types';
  import { mcpCpExtraApi } from './cp-api';
  import { slackBotTool } from '../../lib/mcpApprovals';
  import AutoApproveForm from './AutoApproveForm.svelte';
  import { tick } from 'svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

  interface Props {
    isMcpAdmin: boolean;
    /** Bumped by the parent after it changed rules (catalog switches). */
    revision: number;
    /** Tell the parent the rules changed (its catalog badges reload). */
    onchange: () => void;
    onrules: (rules: McpAutoApproveRule[]) => void;
    onaudit?: (tool: string, rule: string, name: string) => void;
  }
  let { isMcpAdmin, revision, onchange, onrules, onaudit }: Props = $props();
  let expanded = $state<boolean | null>(null);
  let panel: HTMLElement;
  let loadGeneration = 0;
  let destroyed = false;

  $effect(() => () => {
    destroyed = true;
    loadGeneration++;
  });

  let data = $state<McpAutoApproveList | null>(null);
  let loading = $state(false);
  let loadError = $state<string | null>(null);
  let busy = $state<string | null>(null);
  let formOpen = $state(false);

  const rules = $derived(data?.rules ?? []);
  /** Does any rule of mine let agents act as me with this tool? Then the bot's
   *  badge must not say that I am still asked. */
  const asYouRule = (tool: string): boolean =>
    rules.some((r) => r.enabled && r.target === tool && !!r.args_match?.slack_member_id && r.created_by === auth.me?.id);
  const activeCount = $derived(rules.filter((r) => r.enabled).length);
  const open = $derived(expanded ?? (!!loadError || (!viewport.isPhone && rules.length < 4)));

  export async function reveal(id: string): Promise<void> {
    expanded = true;
    await tick();
    const el = panel.querySelector<HTMLElement>(`[data-rule-id="${CSS.escape(id)}"]`);
    el?.focus({ preventScroll: true });
    el?.scrollIntoView({ block: 'nearest' });
  }

  /** `quiet`: the rules changed elsewhere — new rows in place, no loading
   *  state, and a failed read keeps the rules shown. */
  async function load(quiet = false): Promise<void> {
    const generation = ++loadGeneration;
    if (!quiet) {
      loading = true;
      loadError = null;
    }
    try {
      const fresh = await mcpCpExtraApi.autoApproveRules();
      if (generation !== loadGeneration) return;
      data = fresh;
      loadError = null;
      onrules(fresh.rules);
    } catch (e) {
      if (generation !== loadGeneration) return;
      if (quiet && data) return;
      onrules([]);
      loadError = loadErrorText(e);
    } finally {
      if (generation === loadGeneration) loading = false;
    }
  }

  $effect(() => {
    void revision;
    void load();
  });
  // Rules added, switched or removed from another window or device.
  useResourceSync({ kinds: ['mcp_auto_approve'], refetch: () => load(true) });

  /** Whoever lent their Slack account takes it back without being an MCP admin. */
  const isOwn = (rule: McpAutoApproveRule): boolean =>
    !!rule.args_match?.slack_member_id && !!auth.me && rule.created_by === auth.me.id;

  function targetLabel(rule: McpAutoApproveRule): string {
    return rule.target_kind === 'category' ? `${rule.target} writes` : `otto.${rule.target}`;
  }

  function scopeLabel(rule: McpAutoApproveRule): string {
    if (rule.scope === 'workspace') return `Workspace · ${rule.workspace_name ?? rule.workspace_id}`;
    if (rule.scope === 'session') return `Session · ${rule.session_title ?? rule.session_id}`;
    // A narrowed rule never reads "Everywhere" (its "Only …" chip says where).
    return rule.args_match && Object.keys(rule.args_match).length ? 'All workspaces' : 'Everywhere';
  }

  async function setEnabled(rule: McpAutoApproveRule, enabled: boolean, input: HTMLInputElement): Promise<void> {
    if (busy || (typeof destroyed === 'boolean' && destroyed)) {
      input.checked = rule.enabled;
      return;
    }
    if (
      enabled &&
      !(await confirmer.ask(
        `Turn “${rule.name}” back on? Eligible calls to ${targetLabel(rule)} will run without asking (${scopeLabel(rule)}). Mandatory approvals still apply.`,
        { title: 'Auto-approve', confirmLabel: 'Turn on', danger: true },
      ))
    ) {
      input.checked = false;
      return;
    }
    if (busy || (typeof destroyed === 'boolean' && destroyed)) {
      input.checked = rule.enabled;
      return;
    }
    busy = rule.id;
    try {
      await mcpCpExtraApi.updateAutoApprove(rule.id, { enabled });
      if (typeof destroyed === 'boolean' && destroyed) return;
      await load();
      if (!(typeof destroyed === 'boolean' && destroyed)) onchange();
    } catch (e) {
      input.checked = rule.enabled;
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t update the rule', e);
    } finally {
      busy = null;
    }
  }

  async function remove(rule: McpAutoApproveRule): Promise<void> {
    if (busy || (typeof destroyed === 'boolean' && destroyed)) return;
    if (
      !(await confirmer.ask(`Delete “${rule.name}”? Other rules for ${targetLabel(rule)} stay in effect.`, {
        title: 'Delete auto-approve rule',
        confirmLabel: 'Delete',
        danger: true,
      }))
    )
      return;
    if (busy || (typeof destroyed === 'boolean' && destroyed)) return;
    busy = rule.id;
    try {
      await mcpCpExtraApi.deleteAutoApprove(rule.id);
      if (typeof destroyed === 'boolean' && destroyed) return;
      toasts.success('Rule deleted', rule.name);
      await load();
      if (!(typeof destroyed === 'boolean' && destroyed)) onchange();
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t delete the rule', e);
    } finally {
      busy = null;
    }
  }
</script>

<section class="panel" bind:this={panel} data-testid="mcp-auto-approve-panel">
  <div class="head">
    <button class="title" type="button" aria-expanded={open} onclick={() => (expanded = !open)}>
      <Icon name={open ? 'chevronDown' : 'chevronRight'} size={14} />
      Auto-approve
      {#if loadError}<span>Unavailable</span>{:else if data}<span>{activeCount} of {rules.length} on</span>{/if}
    </button>
    <button
      class="btn small add-rule"
      data-testid="mcp-auto-approve-new"
      disabled={!isMcpAdmin || !data}
      onclick={() => (formOpen = true)}
    >
      <Icon name="plus" size={12} /> New rule
    </button>
  </div>
  {#if open}
  <p class="muted small intro">
    Rules let eligible calls run without asking. Sensitive actions still need your approval.
    Irreversible tools need a separate rule with a second confirmation.
  </p>

  <LoadState what="auto-approve rules" {loading} error={loadError} empty={!!data && rules.length === 0} rows={2} onretry={() => void load()}>
    {#snippet emptyView()}
      <p class="rule-empty"><Icon name="shield" size={14} /> <strong>No auto-approve rules</strong> · Calls follow the default approval settings.</p>
    {/snippet}
    <ul class="rules">
      {#each rules as rule (rule.id)}
        {@const target = targetLabel(rule)}
        {@const scope = scopeLabel(rule)}
        <li class="rule" class:off={!rule.enabled} tabindex="-1" data-rule-id={rule.id} data-testid={`mcp-auto-approve-rule-${rule.target}`}>
          <label class="switch" title={rule.enabled ? 'Disable this rule' : 'Enable this rule'}>
            <input
              type="checkbox"
              checked={rule.enabled}
              aria-label={`${rule.name} enabled`}
              disabled={!(isMcpAdmin || (rule.enabled && isOwn(rule))) || busy === rule.id}
              onchange={(event) => void setEnabled(rule, event.currentTarget.checked, event.currentTarget)}
            />
          </label>
          <span class="meta">
            <span class="name">{rule.name}</span>
            <span class="chips">
              <span class="target mono"><Badge label={target} title={target} /></span>
              <Badge label={scope} title={scope} />
              {#if rule.args_match?.slack_member_id}
                <Badge label={rule.created_by === auth.me?.id ? 'Slack as you' : 'Slack as another person'}
                  title="Covers only the person who created the rule, with Slack member {rule.args_match.slack_member_id} in {rule.args_match.team}" />
              {:else if slackBotTool(rule.target)}
                {@const what = isReaction(rule.target) ? 'reactions' : 'posts'}
                <Badge label={asYouRule(rule.target) ? 'Bot only' : `Bot only, ${what} as you still ask`} title="Acting as a person needs a separate rule" />
              {:else if rule.target_kind === 'category' && rule.target === 'Channels'}
                <Badge label="Slack: bot only" title="Acting as a person needs a separate rule for each action" />
              {/if}
              {#if rule.allow_irreversible}<Badge tone="bad" label="Irreversible allowed" />{/if}
              {#if rule.irreversible && !rule.allow_irreversible}<Badge label="Inactive — irreversible not confirmed" />{/if}
              {#if rule.args_match?.slack_member_id && rule.args_match.channel === '*'}
                <Badge label="Every channel and direct message" />
              {:else if rule.args_match && Object.keys(rule.args_match).length}
                {@const only = Object.entries(rule.args_match).map(([k, v]) => `${k}=${v}`).join(', ')}
                <Badge label={`Only ${only}`} title={`Covers only calls with ${only}`} />
              {/if}
              {#if rule.includes_production}<Badge tone="bad" label="Includes production" title="This rule can run actions on a production target without asking" />{/if}
            </span>
          </span>
          {#if onaudit}
            <button type="button" class="btn small" aria-label="Audit {rule.name}"
              onclick={() => onaudit?.(rule.target_kind === 'tool' ? target : '', rule.id, rule.name)}>Audit</button>
          {/if}
          <button
            class="icon-btn"
            aria-label={`Delete ${rule.name}`}
            title="Delete rule"
            disabled={!(isMcpAdmin || isOwn(rule)) || busy === rule.id}
            onclick={() => void remove(rule)}
          >
            <Icon name="trash" size={13} />
          </button>
        </li>
      {/each}
    </ul>
  </LoadState>
  {/if}
</section>

{#if formOpen && data}
  <AutoApproveForm
    catalog={data.categories}
    onclose={() => (formOpen = false)}
    onsaved={() => {
      void load();
      onchange();
    }}
  />
{/if}

<style>
  .rule-empty { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
  .panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: 14px;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .title {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    color: var(--text);
    font-weight: 600;
    border: none;
    padding: 0;
    background: transparent;
    cursor: pointer;
  }
  .title span {
    font-size: var(--fs-s);
    font-weight: 400;
    color: var(--text-dim);
  }
  .rule:focus { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .intro {
    margin: 0;
  }
  .rules {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .rule {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
  }
  .rule:last-child {
    border-bottom: none;
  }
  .rule.off .name {
    color: var(--text-dim);
  }
  .meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    flex: 1 1 auto;
  }
  .name {
    font-size: var(--fs-m);
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .target {
    min-inline-size: 0;
    max-inline-size: 100%;
  }
  .muted {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }
  @media (max-width: 640px) {
    .rule { flex-wrap: wrap; gap: var(--sp-2); padding-inline: var(--sp-3); }
    .meta { flex-basis: 100%; order: -1; }
    .add-rule { flex-shrink: 0; }
    .switch { margin-inline-end: auto; }
  }
  @media (pointer: coarse) {
    .title, .switch { min-block-size: 44px; }
    .switch { display: grid; place-content: center; min-inline-size: 44px; }
  }
</style>
