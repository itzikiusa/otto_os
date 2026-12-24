// Everything a {{variable}} used by a request can do: read its value and source,
// override it for the session, or change it in the active environment. The
// request's ⋯ lists the variables; a missing one is set under the URL.
import { apiClient } from '../../lib/stores/apiClient.svelte';
import { confirmer } from '../../lib/confirm.svelte';
import { toasts } from '../../lib/toast.svelte';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import type { VarResolution } from '../../lib/api/apiVars';
import type { ApiEnvironment } from '../../lib/api/types';
import { copyApiText } from './copyApiText';
import { shortValue, sourceLabel } from './variableText';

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

/** One variable's menu: its source and value, then what can be done with it. */
export function variableMenu(v: VarResolution, env: ApiEnvironment | null, canEdit: boolean): MenuItem[] {
  const items: MenuItem[] = [
    { label: sourceLabel(v, env), disabled: true },
    { label: `Value: ${shortValue(v)}`, disabled: true, title: v.detail },
  ];
  const actions: MenuItem[] = [];
  if (v.kind !== 'secret' && v.kind !== 'dynamic' && v.value !== undefined) {
    actions.push({ label: 'Copy value', icon: 'copy', action: () => void copyApiText(v.value!, 'value') });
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
      actions.push({
        label: v.kind === 'secret'
          ? `Update secret in “${env.name}”…`
          : v.kind === 'env'
            ? `Edit in “${env.name}”…`
            : `Add to “${env.name}”…`,
        icon: v.kind === 'secret' ? 'lock' : 'globe',
        action: () => void promptEnvVar(env, v),
      });
    }
  }
  if (actions.length > 0) items.push({ separator: true }, ...actions);
  return items;
}

/** Give a missing variable its value: in the active environment when there is
 *  one this person may edit, otherwise for this session only. */
export async function setMissingValue(name: string, value: string, env: ApiEnvironment | null, canEdit: boolean): Promise<boolean> {
  if (!env || !canEdit) {
    apiClient.setRuntimeVar(name, value);
    return true;
  }
  return !!(await apiClient.saveEnvironment({ name: env.name, variables: { ...env.variables, [name]: value } }, env.id));
}
