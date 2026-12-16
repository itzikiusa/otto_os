// Confirmation, autosave and loading the controller may each outlive the
// selected project. The toolbar also resolves its implicit target at launch.
import { idePreferences } from '../../../lib/idePreferences.svelte';
import type { DebugAndEnvHost } from './ideDebugAndEnvController';
import { loadDebugEnvMod, loadRepoActionsMod } from './ideLazyModules';

export async function prepareLaunch(
  host: DebugAndEnvHost & { flushAutoSave(): Promise<void> },
  opts: { skipProdConfirm?: boolean; configId?: string; adhoc?: unknown; launch?: unknown },
) {
  const { target, activePath, selectedConfigId } = host;
  const explicit = !!(opts.configId || opts.adhoc || opts.launch);
  const current = () => host.target === target && (explicit ||
    (host.activePath === activePath && host.selectedConfigId === selectedConfigId));
  const actions = await loadRepoActionsMod();
  if (!current()) return null;
  const gate = await actions.confirmIdeTargetProdLaunch(target, host.projectEnv, opts.skipProdConfirm);
  if (!gate.allowed || !current()) return null;
  if (idePreferences.current.autoSave) await host.flushAutoSave();
  const controller = await loadDebugEnvMod();
  return current() ? { controller, current, confirmProdTargets: gate.confirmProdTargets } : null;
}
