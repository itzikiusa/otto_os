<script lang="ts">
  // Auto-approve rules: the explicit, opt-in list of mutating otto.* tools that
  // run WITHOUT a per-call approval — per tool or per category, everywhere / in
  // one workspace / for one agent session. Off by default; every auto-approved
  // call is still audited ("Auto approved", naming the rule). Irreversible
  // tools need a per-tool rule plus a second confirmation.
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { toastError } from '../../lib/toastError';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import type { McpAutoApproveList, McpAutoApproveRule } from '../../lib/api/types';
  import { mcpCpExtraApi } from './cp-api';
  import { slackBotTool } from '../../lib/mcpApprovals';
  import AutoApproveForm from './AutoApproveForm.svelte';

  interface Props {
    isMcpAdmin: boolean;
    /** Bumped by the parent after it changed rules (catalog switches). */
    revision: number;
    /** Tell the parent the rules changed (its catalog badges reload). */
    onchange: () => void;
  }
  let { isMcpAdmin, revision, onchange }: Props = $props();

  let data = $state<McpAutoApproveList | null>(null);
  let loading = $state(false);
  let loadError = $state<string | null>(null);
  let busy = $state<string | null>(null);
  let formOpen = $state(false);

  const rules = $derived(data?.rules ?? []);
  const activeCount = $derived(rules.filter((r) => r.enabled).length);

  async function load(): Promise<void> {
    loading = true;
    loadError = null;
    try {
      data = await mcpCpExtraApi.autoApproveRules();
    } catch (e) {
      loadError = loadErrorText(e);
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    void revision;
    void load();
  });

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
    busy = rule.id;
    try {
      await mcpCpExtraApi.updateAutoApprove(rule.id, { enabled });
      await load();
      onchange();
    } catch (e) {
      input.checked = rule.enabled;
      toastError('Couldn’t update the rule', e);
    } finally {
      busy = null;
    }
  }

  async function remove(rule: McpAutoApproveRule): Promise<void> {
    if (
      !(await confirmer.ask(`Delete “${rule.name}”? Other rules for ${targetLabel(rule)} stay in effect.`, {
        title: 'Delete auto-approve rule',
        confirmLabel: 'Delete',
        danger: true,
      }))
    )
      return;
    busy = rule.id;
    try {
      await mcpCpExtraApi.deleteAutoApprove(rule.id);
      toasts.success('Rule deleted', rule.name);
      await load();
      onchange();
    } catch (e) {
      toastError('Couldn’t delete the rule', e);
    } finally {
      busy = null;
    }
  }
</script>

<section class="panel" data-testid="mcp-auto-approve-panel">
  <div class="head">
    <div class="title">
      <Icon name="shield" size={14} />
      <h4 class="sec">Auto-approve</h4>
      {#if activeCount}<Badge tone="warn" label={`${activeCount} on`} />{/if}
    </div>
    <button
      class="btn small"
      data-testid="mcp-auto-approve-new"
      disabled={!isMcpAdmin || !data}
      onclick={() => (formOpen = true)}
    >
      <Icon name="plus" size={12} /> New rule
    </button>
  </div>
  <p class="muted small intro">
    Rules let eligible calls run without asking. Sensitive actions still need your approval.
    Irreversible tools need a separate rule with a second confirmation.
    See which rule allowed a call in <em>Activity → Audit</em>.
  </p>

  <LoadState what="auto-approve rules" {loading} error={loadError} empty={!!data && rules.length === 0} rows={2} onretry={() => void load()}>
    {#snippet emptyView()}
      <EmptyState
        icon="shield"
        title="No auto-approve rules"
        body="Calls follow the default approval settings."
      />
    {/snippet}
    <ul class="rules">
      {#each rules as rule (rule.id)}
        {@const target = targetLabel(rule)}
        {@const scope = scopeLabel(rule)}
        <li class="rule" class:off={!rule.enabled} data-testid={`mcp-auto-approve-rule-${rule.target}`}>
          <label class="switch" title={rule.enabled ? 'Disable this rule' : 'Enable this rule'}>
            <input
              type="checkbox"
              checked={rule.enabled}
              aria-label={`${rule.name} enabled`}
              disabled={!isMcpAdmin || busy === rule.id}
              onchange={(event) => void setEnabled(rule, event.currentTarget.checked, event.currentTarget)}
            />
          </label>
          <span class="meta">
            <span class="name">{rule.name}</span>
            <span class="chips">
              <span class="target mono"><Badge label={target} title={target} /></span>
              <Badge label={scope} title={scope} />
              {#if slackBotTool(rule.target)}<Badge label="Bot only" title="Agents acting as you still need your approval" />{/if}
              {#if rule.allow_irreversible}<Badge tone="bad" label="Irreversible allowed" />{/if}
              {#if rule.irreversible && !rule.allow_irreversible}<Badge label="Inactive — irreversible not confirmed" />{/if}
              {#if rule.args_match && Object.keys(rule.args_match).length}
                {@const only = Object.entries(rule.args_match).map(([k, v]) => `${k}=${v}`).join(', ')}
                <Badge label={`Only ${only}`} title={`Covers only calls with ${only}`} />
              {/if}
              {#if rule.includes_production}<Badge tone="bad" label="Includes production" title="This rule can run actions on a production target without asking" />{/if}
            </span>
          </span>
          <button
            class="icon-btn"
            aria-label={`Delete ${rule.name}`}
            title="Delete rule"
            disabled={!isMcpAdmin || busy === rule.id}
            onclick={() => void remove(rule)}
          >
            <Icon name="trash" size={13} />
          </button>
        </li>
      {/each}
    </ul>
  </LoadState>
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
    align-items: center;
    gap: 6px;
    color: var(--text);
  }
  .sec {
    margin: 0;
    font-size: var(--fs-s);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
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
</style>
