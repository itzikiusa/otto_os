<script lang="ts">
  import { pluralNoun } from '../../lib/plural';
  // Create / edit one policy-as-code rule. `match` is the matcher object
  // (all fields optional, AND-combined): server_id, server_name, tool, tool_glob,
  // risk_label, min_injection_risk, mutating, direction, caller_kind,
  // workspace_id. Evaluation is most-restrictive-wins; priority only orders
  // display and which reason is shown.
  import { untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { announce } from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { toasts } from '../../lib/toast.svelte';
  import type { McpPolicy, McpPolicyEffect } from '../../lib/api/types';

  interface Props {
    wsId: string;
    policy: McpPolicy | null;
    /** Opened on a server's page: a new rule starts as this server's. */
    server?: { id: string };
    onclose: () => void;
    onsaved: () => void;
  }
  let { wsId, policy, server, onclose, onsaved }: Props = $props();

  // The form edits a snapshot of `policy` (the modal is re-created per open), so
  // capture it once — untracked — to seed the fields without a reactive read.
  const init = untrack(() => policy);

  let name = $state(init?.name ?? '');
  let enabled = $state(init?.enabled ?? true);
  let priority = $state(init?.priority ?? 100);
  let effect = $state<McpPolicyEffect>(init?.effect ?? 'require_approval');
  let reason = $state(init?.reason ?? '');
  let global = $state(init ? init.workspace_id == null : false);
  let matchText = $state(
    init ? JSON.stringify(init.match ?? {}, null, 2)
      : JSON.stringify({ ...(untrack(() => server) ? { server_id: untrack(() => server)!.id } : {}), tool_glob: '*' }, null, 2),
  );
  const matchKeys = [
    'server_id',
    'server_name',
    'tool',
    'tool_glob',
    'risk_label',
    'min_injection_risk',
    'mutating',
    'direction',
    'caller_kind',
    'workspace_id',
  ] as const;
  const matchKeysText = matchKeys.join(', ');
  let matchError = $state<string | null>(null);
  /** Inline validation, next to the field (never a toast). */
  let nameError = $state<string | null>(null);
  let saving = $state(false);

  /** Field errors are plain text tied to their field (`aria-describedby`);
   *  the failed save is spoken once, at the edge (a role="alert" inserted
   *  with its text is silent in VoiceOver). */
  async function save(): Promise<void> {
    await validateThenSave();
    const error = nameError ?? matchError;
    if (error) announce(error, { assertive: true });
  }

  async function validateThenSave(): Promise<void> {
    if (!name.trim()) {
      nameError = 'Give the policy a name.';
      return;
    }
    let match: unknown = {};
    matchError = null;
    if (matchText.trim()) {
      const res = safeJsonParseResult<unknown>(matchText);
      if (!res.ok) {
        matchError = `Match must be valid JSON: ${loadErrorText(res.error)}`;
        return;
      }
      match = res.value;
    }
    if (match === null || Array.isArray(match) || typeof match !== 'object') {
      matchError = `Match must be a JSON object. Allowed keys: ${matchKeysText}.`;
      return;
    }
    const unknownKeys = Object.keys(match).filter(
      (key) => !matchKeys.includes(key as (typeof matchKeys)[number]),
    );
    if (unknownKeys.length) {
      matchError = `Unknown ${pluralNoun(unknownKeys.length, 'match key')}: ${unknownKeys.join(', ')}. Allowed keys: ${matchKeysText}.`;
      return;
    }
    saving = true;
    try {
      if (policy) {
        await mcpCpApi.cpUpdatePolicy(policy.id, {
          name: name.trim(),
          enabled,
          priority,
          match,
          effect,
          reason: reason.trim() || null,
        });
      } else {
        await mcpCpApi.cpCreatePolicy({
          workspace_id: global ? null : wsId,
          name: name.trim(),
          enabled,
          priority,
          match,
          effect,
          reason: reason.trim() || null,
        });
      }
      toasts.success(policy ? 'Policy updated' : 'Policy created', name.trim());
      onsaved();
      onclose();
    } catch (e) {
      toastError('Couldn’t save the policy', e);
    } finally {
      saving = false;
    }
  }
</script>

<Modal title={policy ? 'Edit policy' : 'New policy'} width={560} {onclose}>
  <div class="form">
    <label class="field">
      <span>Name</span>
      <input dir="auto"
        bind:value={name}
        placeholder="Approve all dangerous writes"
        aria-invalid={nameError != null}
        aria-describedby={nameError ? 'mcp-policy-name-err' : undefined}
        oninput={() => (nameError = null)}
      />
      {#if nameError}<span id="mcp-policy-name-err" class="field-error">{nameError}</span>{/if}
    </label>

    <div class="row3">
      <label class="field">
        <span>Effect</span>
        <select bind:value={effect}>
          <option value="allow">Allow</option>
          <option value="deny">Deny</option>
          <option value="require_approval">Require approval</option>
          <option value="require_dry_run">Require dry run</option>
        </select>
      </label>
      <label class="field">
        <span title="Lower numbers are listed first. The strictest matching rule always decides.">Priority <em>(list order only)</em></span>
        <input type="number" bind:value={priority} />
      </label>
      <label class="check tall">
        <input type="checkbox" bind:checked={enabled} />
        <span>Enabled</span>
      </label>
    </div>

    <p class="hint">When several rules match a call, the strictest wins: deny, then approval, then dry run, then allow.</p>

    {#if !policy}
      <label class="check">
        <input type="checkbox" bind:checked={global} />
        <span>Global rule (applies to every workspace)</span>
      </label>
    {/if}

    <label class="field">
      <span>Match (JSON)</span>
      <textarea dir="ltr"
        bind:value={matchText}
        style:--min-rows={10} style:--max-rows={20}
        class="mono grow"
        spellcheck="false"
        aria-invalid={matchError != null}
        aria-describedby={matchError ? 'mcp-policy-match-err' : undefined}
        oninput={() => (matchError = null)}
      ></textarea>
      <span class="hint">
        Keys (all optional, AND-combined): {matchKeysText}.
      </span>
      {#if matchError}<span id="mcp-policy-match-err" class="field-error">{matchError}</span>{/if}
    </label>

    <label class="field">
      <span>Reason</span>
      <input dir="auto" bind:value={reason} placeholder="Shown when this rule decides (optional)" />
    </label>
  </div>

  {#snippet footer()}
    <button class="btn" onclick={onclose} disabled={saving}>Cancel</button>
    <button class="btn primary" onclick={() => void save()} disabled={saving}>
      {saving ? 'Saving…' : policy ? 'Save' : 'Create'}
    </button>
  {/snippet}
</Modal>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .field {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field > span {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .row3 {
    display: grid;
    grid-template-columns: 1.4fr 0.8fr auto;
    gap: 12px;
    align-items: end;
  }
  input,
  select,
  textarea {
    width: 100%;
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 6px 8px;
    font-size: var(--fs-m);
  }
  /* WebKit drops a native select's padding: only `height` lines it up. */
  select {
    height: 32px;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .check.tall {
    height: 36px;
  }
  .check input {
    width: auto;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .field-error {
    font-size: var(--fs-xs);
    color: var(--danger);
  }
</style>
