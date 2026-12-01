<script lang="ts">
  // Quick-look modal for inspecting the active environment's variables (secrets
  // stay masked) and session overrides without leaving the current request.
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import type { Id } from '../../lib/api/types';

  interface Props {
    onclose: () => void;
    onmanage: (envId: Id | null) => void;
  }
  let { onclose, onmanage }: Props = $props();

  const env = $derived(apiClient.activeEnv);
  const canEdit = $derived(ws.myRole !== 'viewer');
  const envPlain = $derived(env ? Object.entries(env.variables).sort(([a], [b]) => a.localeCompare(b)) : []);
  const envSecrets = $derived(env ? [...env.secret_keys].sort((a, b) => a.localeCompare(b)) : []);
  const sessionEntries = $derived(Object.entries(apiClient.runtimeVars).sort(([a], [b]) => a.localeCompare(b)));

  async function copyVal(v: string): Promise<void> {
    try {
      await copyTextOrThrow(v);
      toasts.success('Copied value');
    } catch {
      toasts.error('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  async function editEnvVar(key: string, currentVal: string): Promise<void> {
    if (!env || !canEdit) return;
    const next = await confirmer.promptText(`Value for {{${key}}} in “${env.name}”`, {
      title: `Edit ${key}`,
      confirmLabel: 'Save',
      initial: currentVal,
      allowEmpty: true,
    });
    if (next === null) return;
    const saved = await apiClient.saveEnvironment(
      { name: env.name, variables: { ...env.variables, [key]: next } },
      env.id,
    );
    if (saved) toasts.success('Environment updated', `{{${key}}}`);
  }

  async function addSessionOverride(): Promise<void> {
    const key = await confirmer.promptText('Variable name (without braces)', {
      title: 'Add session override',
      confirmLabel: 'Next',
      placeholder: 'api_token',
    });
    if (!key) return;
    const val = await confirmer.promptText(`Session value for {{${key}}}`, {
      title: `Set {{${key}}}`,
      confirmLabel: 'Save override',
      allowEmpty: true,
    });
    if (val === null) return;
    apiClient.setRuntimeVar(key, val);
    toasts.success('Session override saved', `{{${key}}}`);
  }

  async function editSessionOverride(key: string, cur: string): Promise<void> {
    const val = await confirmer.promptText(`Session value for {{${key}}}`, {
      title: `Edit {{${key}}}`,
      confirmLabel: 'Save override',
      initial: cur,
      allowEmpty: true,
    });
    if (val === null) return;
    apiClient.setRuntimeVar(key, val);
  }
</script>

<Modal title={env ? `Variables · ${env.name}` : 'Variables · No active environment'} width={580} {onclose}>
  <div class="ql-body">
    <section class="ql-sec">
      <div class="ql-head">
        <span class="ql-title">Environment{env ? ` (${env.name})` : ''}</span>
      </div>
      {#if !env}
        <p class="ql-empty">No active environment selected. Pick one from the Environment menu or manage environments below.</p>
      {:else if envPlain.length === 0 && envSecrets.length === 0}
        <p class="ql-empty">No variables in “{env.name}” yet.</p>
      {:else}
        <table class="ql-table">
          <thead><tr><th>Name</th><th>Value</th><th class="ql-act-h"></th></tr></thead>
          <tbody>
            {#each envPlain as [k, v] (k)}
              <tr>
                <td class="mono ql-key">{k}</td>
                <td class="mono ql-val" title={v}>{v === '' ? '(empty)' : v}</td>
                <td class="ql-acts">
                  <button type="button" class="icon-btn" title="Copy value" aria-label={`Copy ${k}`} onclick={() => void copyVal(v)}><Icon name="copy" size={12} /></button>
                  {#if canEdit}
                    <button type="button" class="icon-btn" title="Edit in environment" aria-label={`Edit ${k}`} onclick={() => void editEnvVar(k, v)}><Icon name="edit" size={12} /></button>
                  {/if}
                </td>
              </tr>
            {/each}
            {#each envSecrets as k (k)}
              <tr>
                <td class="mono ql-key">{k}</td>
                <td class="mono ql-val secret"><Icon name="lock" size={12} />•••••• (Keychain)</td>
                <td class="ql-acts"></td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
    </section>

    <section class="ql-sec">
      <div class="ql-head">
        <span class="ql-title">Session overrides</span>
        <button type="button" class="btn small ghost" onclick={() => void addSessionOverride()}>
          <Icon name="plus" size={12} />Add override…
        </button>
      </div>
      {#if sessionEntries.length === 0}
        <p class="ql-empty">No session overrides. Temporary values set by scripts or hand override environment values until restart.</p>
      {:else}
        <table class="ql-table">
          <thead><tr><th>Name</th><th>Value</th><th class="ql-act-h"></th></tr></thead>
          <tbody>
            {#each sessionEntries as [k, v] (k)}
              <tr>
                <td class="mono ql-key">{k}</td>
                <td class="mono ql-val" title={v}>{v === '' ? '(empty)' : v}</td>
                <td class="ql-acts">
                  <button type="button" class="icon-btn" title="Edit override" aria-label={`Edit override ${k}`} onclick={() => void editSessionOverride(k, v)}><Icon name="edit" size={12} /></button>
                  <button type="button" class="icon-btn" title="Remove override" aria-label={`Remove override ${k}`} onclick={() => apiClient.removeRuntimeVar(k)}><Icon name="x" size={12} /></button>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
    </section>
  </div>

  {#snippet footer()}
    <button type="button" class="btn" onclick={() => { onclose(); onmanage(env?.id ?? null); }}>
      <Icon name="globe" size={12} />Manage environments…
    </button>
    <span class="grow"></span>
    <button type="button" class="btn primary" onclick={onclose}>Done</button>
  {/snippet}
</Modal>

<style>
  .ql-body {
    display: flex;
    flex-direction: column;
    gap: 14px;
    max-height: 60vh;
    overflow-y: auto;
  }
  .ql-sec {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .ql-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .ql-title {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .ql-empty {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .ql-table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
  }
  .ql-table th {
    text-align: start;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    padding: 4px 6px;
    border-bottom: 1px solid var(--border);
  }
  .ql-table td {
    padding: 4px 6px;
    border-bottom: 1px solid var(--border);
    vertical-align: middle;
  }
  .ql-key {
    width: 36%;
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .ql-val {
    color: var(--text-dim);
    max-width: 240px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ql-val.secret {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .ql-act-h {
    width: 56px;
  }
  .ql-acts {
    display: flex;
    justify-content: flex-end;
    gap: 2px;
  }
</style>
