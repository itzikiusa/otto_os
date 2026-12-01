<script lang="ts">
  // Interactive {{variables}} strip for the API request builder.
  // Each chip is a clickable button that opens a clamped menu showing the
  // resolved value (masked for secrets), source (Environment / Session / Built-in
  // / Unset), and quick actions to set a session override or edit the active
  // environment via `confirmer.promptText`.
  import Icon from '../../lib/components/Icon.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import type { VarResolution } from '../../lib/api/apiVars';
  import type { ApiEnvironment } from '../../lib/api/types';

  interface Props {
    usedVars: VarResolution[];
    env: ApiEnvironment | null;
    canEdit: boolean;
  }
  let { usedVars, env, canEdit }: Props = $props();

  const missingVars = $derived(usedVars.filter((v) => v.kind === 'missing').length);

  function sourceLabel(v: VarResolution): string {
    switch (v.kind) {
      case 'session': return 'Source: Session override';
      case 'env': return env ? `Source: Environment “${env.name}”` : 'Source: Environment';
      case 'secret': return env ? `Source: Secret in “${env.name}”` : 'Source: Secret (Keychain)';
      case 'dynamic': return 'Source: Built-in (generated)';
      default: return 'Source: Unset';
    }
  }

  function valuePreview(v: VarResolution): string {
    if (v.kind === 'secret') return 'Value: •••••• (Keychain)';
    if (v.kind === 'dynamic') return 'Value: (generated at send time)';
    if (v.kind === 'missing') return 'Value: (not set)';
    const raw = v.value ?? '';
    if (raw === '') return 'Value: (empty)';
    return `Value: ${raw.length > 44 ? `${raw.slice(0, 44)}…` : raw}`;
  }

  async function copyValue(val: string): Promise<void> {
    try {
      await copyTextOrThrow(val);
      toasts.success('Copied value');
    } catch {
      toasts.error('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  async function promptSessionOverride(v: VarResolution): Promise<void> {
    const initial = v.kind === 'session' || v.kind === 'env' ? (v.value ?? '') : '';
    const next = await confirmer.promptText(`Session value for {{${v.name}}} (overrides the environment until restart)`, {
      title: v.kind === 'session' ? `Edit session override: ${v.name}` : `Set session override: ${v.name}`,
      confirmLabel: 'Save override',
      initial,
      allowEmpty: true,
      secret: v.kind === 'secret',
    });
    if (next === null) return;
    apiClient.setRuntimeVar(v.name, next);
    toasts.success('Session override saved', `{{${v.name}}}`);
  }

  async function promptEnvVar(targetEnv: ApiEnvironment, v: VarResolution): Promise<void> {
    const isSecret = v.kind === 'secret';
    const initial = !isSecret ? (targetEnv.variables[v.name] ?? '') : '';
    const next = await confirmer.promptText(
      isSecret
        ? `New Keychain secret value for {{${v.name}}} in “${targetEnv.name}”`
        : `Value for {{${v.name}}} in “${targetEnv.name}”`,
      {
        title: isSecret ? `Update secret: ${v.name}` : `Edit in “${targetEnv.name}”: ${v.name}`,
        confirmLabel: 'Save',
        initial,
        allowEmpty: !isSecret,
        secret: isSecret,
      },
    );
    if (next === null) return;
    const saved = isSecret
      ? await apiClient.saveEnvironment(
          { name: targetEnv.name, variables: targetEnv.variables, secret_values: { [v.name]: next } },
          targetEnv.id,
        )
      : await apiClient.saveEnvironment(
          { name: targetEnv.name, variables: { ...targetEnv.variables, [v.name]: next } },
          targetEnv.id,
        );
    if (saved) toasts.success('Environment updated', `{{${v.name}}} in ${targetEnv.name}`);
  }

  function openVarMenu(e: MouseEvent, v: VarResolution): void {
    const items: MenuItem[] = [
      { label: sourceLabel(v), disabled: true },
      { label: valuePreview(v), disabled: true, title: v.detail },
    ];
    const actions: MenuItem[] = [];
    if (v.kind !== 'secret' && v.kind !== 'dynamic' && v.value !== undefined) {
      actions.push({ label: 'Copy value', icon: 'copy', action: () => void copyValue(v.value!) });
    }
    if (v.kind !== 'dynamic') {
      actions.push({
        label: v.kind === 'session' ? 'Edit session override…' : 'Set session override…',
        icon: 'edit',
        action: () => void promptSessionOverride(v),
      });
      if (v.kind === 'session') {
        actions.push({
          label: 'Clear session override',
          icon: 'x',
          action: () => {
            apiClient.removeRuntimeVar(v.name);
            toasts.info('Cleared session override', `{{${v.name}}}`);
          },
        });
      }
      if (env && canEdit) {
        const targetEnv = env;
        actions.push({
          label: v.kind === 'secret'
            ? `Update secret in “${targetEnv.name}”…`
            : v.kind === 'env'
              ? `Edit in “${targetEnv.name}”…`
              : `Add to “${targetEnv.name}”…`,
          icon: v.kind === 'secret' ? 'lock' : 'globe',
          action: () => void promptEnvVar(targetEnv, v),
        });
      }
    }
    if (actions.length > 0) items.push({ separator: true }, ...actions);
    ctxMenu.show(e, items);
  }
</script>

<div class="vars" aria-label="Variables used by this request">
  <span class="vars-label">Variables{env ? ` from ${env.name}` : ''}</span>
  {#each usedVars as v (v.name)}
    <button
      type="button"
      class="var-chip {v.kind}"
      aria-haspopup="menu"
      title={`${v.detail} — click to inspect or edit`}
      onclick={(e) => openVarMenu(e, v)}
    >
      <span class="vn mono">{v.name}</span>
      <span class="vv mono">
        {#if v.kind === 'secret'}<Icon name="lock" size={12} />secret
        {:else if v.kind === 'missing'}not set
        {:else if v.kind === 'dynamic'}generated
        {:else}<span class="trunc">{v.value === '' ? '(empty)' : v.value}</span>{/if}
      </span>
    </button>
  {/each}
  {#if missingVars}
    <span class="vars-warn">
      {missingVars === 1 ? '1 variable isn’t set' : `${missingVars} variables aren’t set`};
      {env ? 'click a chip to set it' : 'pick an environment'} or it’s sent as typed.
    </span>
  {/if}
</div>

<style>
  .vars {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    font-size: var(--fs-xs);
    min-width: 0;
  }
  .vars-label {
    color: var(--text-dim);
  }
  .var-chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-width: 320px;
    height: 22px;
    padding: 0 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--surface-2);
    color: inherit;
    font-family: inherit;
    cursor: pointer;
  }
  .var-chip:hover {
    border-color: var(--accent-line);
    background: var(--hover);
  }
  .var-chip:focus-visible {
    outline: none;
    border-color: var(--accent-text);
    box-shadow: 0 0 0 2px var(--accent-soft-strong);
  }
  .vn {
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .vv {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .trunc {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .var-chip.session {
    border-color: var(--accent-line);
    background: var(--accent-soft);
  }
  .var-chip.missing {
    border-color: color-mix(in srgb, var(--warning) 40%, transparent);
    background: var(--warning-soft);
  }
  .var-chip.missing .vv {
    color: var(--warning);
  }
  .vars-warn {
    color: var(--warning);
  }
</style>
