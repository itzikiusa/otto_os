<script lang="ts">
  // One auto-approve rule, edited beside the tool it affects: on or off, its
  // name and note, and (an irreversible tool) the second confirmation. What it
  // covers and where is fixed when it is made; another rule changes that.
  import { untrack } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { auth } from '../../lib/stores/auth.svelte';
  import type { McpAutoApproveRule, UpdateMcpAutoApproveReq } from '../../lib/api/types';
  import { mcpCpExtraApi } from './cp-api';
  import { ruleAge, ruleLimits, ruleWhere } from './ruleWords';

  interface Props {
    rule: McpAutoApproveRule;
    isMcpAdmin: boolean;
    onclose: () => void;
    onsaved: () => Promise<void>;
    onaudit?: () => void;
  }
  let { rule, isMcpAdmin, onclose, onsaved, onaudit }: Props = $props();

  const first = untrack(() => rule);
  let name = $state(first.name);
  let note = $state(first.note ?? '');
  let on = $state(first.enabled);
  let irreversible = $state(first.allow_irreversible);
  let busy = $state(false);

  // Whoever lent their Slack account takes it back without being an MCP admin.
  const own = $derived(!!rule.args_match?.slack_member_id && !!auth.me && rule.created_by === auth.me.id);
  const what = $derived(rule.target_kind === 'category' ? `${rule.target} changes` : `otto.${rule.target}`);
  const change = $derived.by((): UpdateMcpAutoApproveReq => ({
    ...(name.trim() !== rule.name ? { name: name.trim() } : {}),
    ...(note.trim() !== (rule.note ?? '') ? { note: note.trim() } : {}),
    ...(on !== rule.enabled ? { enabled: on } : {}),
    ...(irreversible !== rule.allow_irreversible ? { allow_irreversible: irreversible } : {}),
  }));
  const dirty = $derived(Object.keys(change).length > 0);

  async function save(): Promise<void> {
    if (busy || !name.trim()) return;
    const body = change;
    const widens = body.enabled === true || body.allow_irreversible === true;
    busy = true;
    try {
      if (widens && !(await confirmer.ask(
        `Calls to ${what} that match “${name.trim()}” will run without asking (${ruleWhere(rule, rule)}). Mandatory approvals still apply.${irreversible ? ' This tool can’t be undone from Otto once it runs.' : ''}`,
        { title: 'Auto-approve', confirmLabel: 'Save rule', danger: true },
      ))) return;
      await mcpCpExtraApi.updateAutoApprove(rule.id, body);
      await onsaved();
      onclose();
    } catch (e) {
      toastError('Couldn’t update the rule', e);
    } finally {
      busy = false;
    }
  }

  async function remove(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      if (!(await confirmer.ask(`Delete “${rule.name}”? Other rules for ${what} stay in effect.`, {
        title: 'Delete auto-approve rule', confirmLabel: 'Delete', danger: true,
      }))) return;
      await mcpCpExtraApi.deleteAutoApprove(rule.id);
      toasts.success('Rule deleted', rule.name);
      await onsaved();
      onclose();
    } catch (e) {
      toastError('Couldn’t delete the rule', e);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Edit rule" width={460} {onclose}>
  <div class="rule-form" data-testid="mcp-rule-editor">
    <p>
      <strong>{ruleWhere(rule, rule)}</strong>, calls to <code dir="ltr">{what}</code> run without asking.
      {#each ruleLimits(rule, rule) as limit (limit)}<span class="limit" dir="auto">{limit}</span>{/each}
      <span class="limit">{ruleAge(rule, rule)}</span>
    </p>
    <label class="tick">
      <input type="checkbox" bind:checked={on} disabled={busy || !(isMcpAdmin || (own && rule.enabled))} />
      <span>In effect</span>
    </label>
    {#if rule.irreversible}
      <label class="tick">
        <input type="checkbox" bind:checked={irreversible} disabled={busy || !isMcpAdmin} />
        <span>Allow it even though the action can’t be undone</span>
      </label>
    {/if}
    <label class="field">Name<input class="input" dir="auto" maxlength="120" bind:value={name} disabled={busy || !isMcpAdmin} /></label>
    <label class="field">Note<textarea class="grow input" dir="auto" style:--min-rows={2} bind:value={note} disabled={busy || !isMcpAdmin}></textarea></label>
    {#if onaudit}<button type="button" class="btn small ghost calls" onclick={onaudit}>Show its calls</button>{/if}
  </div>
  {#snippet footer()}
    <button type="button" class="btn danger" disabled={busy || !(isMcpAdmin || own)} onclick={() => void remove()}>Delete…</button>
    <span class="spacer"></span>
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={busy || !dirty || !name.trim()} onclick={() => void save()}>{busy ? 'Saving…' : 'Save'}</button>
  {/snippet}
</Modal>

<style>
  .rule-form {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
  }
  p {
    margin: 0;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .limit {
    display: block;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .tick {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
  }
  .field {
    display: grid;
    gap: var(--sp-2);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .calls {
    align-self: start;
  }
  .spacer {
    flex: 1;
  }
  @media (pointer: coarse) {
    .tick {
      min-block-size: 44px;
    }
  }
</style>
