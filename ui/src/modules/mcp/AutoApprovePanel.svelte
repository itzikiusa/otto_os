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
        `Turn “${rule.name}” back on? ${targetLabel(rule)} will run without asking (${scopeLabel(rule).toLowerCase()}). Every call is still audited.`,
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
      !(await confirmer.ask(`Delete “${rule.name}”? ${targetLabel(rule)} will ask before each call again.`, {
        title: 'Delete auto-approve rule',
        confirmLabel: 'Delete',
        danger: true,
      }))
    )
      return;
    busy = rule.id;
    try {
      await mcpCpExtraApi.deleteAutoApprove(rule.id);
      toasts.success('Rule deleted', `${targetLabel(rule)} asks again`);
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
    Tools that can change things ask a person before each call. A rule lets one tool — or every such tool
    in a category — run without asking, everywhere, in one workspace or for one agent session. Every
    auto-approved call is still in <em>Activity → Audit</em> as “Auto approved”. Irreversible tools (merging
    a PR, cluster actions, producing to a live queue, arbitrary HTTP, hard deletes) are never covered by a
    category and need a second confirmation.
  </p>

  <LoadState what="auto-approve rules" {loading} error={loadError} empty={!!data && rules.length === 0} rows={2} onretry={() => void load()}>
    {#snippet emptyView()}
      <EmptyState
        icon="shield"
        title="No auto-approve rules"
        body="Every call that can change things asks a person first."
      />
    {/snippet}
    <ul class="rules">
      {#each rules as rule (rule.id)}
        {@const target = targetLabel(rule)}
        {@const scope = scopeLabel(rule)}
        <li class="rule" class:off={!rule.enabled} data-testid={`mcp-auto-approve-rule-${rule.target}`}>
          <label class="switch" title={rule.enabled ? 'On — runs without asking' : 'Off — asks before each call'}>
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
