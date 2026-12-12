// Both composers use the same catalog for slash commands and the picker.
// A command is local. Never send "/effort ..." to the provider as a prompt.
import { pickerEfforts, type EffortLevel } from '../../../lib/providerModels';
import type { ParsedSlashIntent } from '../../../lib/slashActions';
import { auth } from '../../../lib/stores/auth.svelte';
import { accountModels } from '../../../lib/stores/providerAccounts.svelte';

export async function modelCommand(
  cmd: Extract<ParsedSlashIntent, { kind: 'set-model' | 'set-effort' }>,
  provider: string,
  account: string | undefined,
  current: string | null,
  pinned: EffortLevel | null,
  capabilities?: string[],
): Promise<{ model: string | null; effort: EffortLevel | null } | null> {
  const model = cmd.kind === 'set-model' ? cmd.model : current;
  const effort = cmd.kind === 'set-effort' ? cmd.effort : pinned;
  if (!effort) return { model, effort: null };
  let meta = auth.meta;
  if (provider === 'codex' && account) {
    const catalog = await accountModels(account).catch(() => []);
    if (!meta || !catalog.length) return cmd.kind === 'set-model' ? { model, effort: null } : null;
    meta = { ...meta, provider_models: { ...meta.provider_models, codex: catalog } };
  }
  if (pickerEfforts(provider, model, meta, capabilities).includes(effort)) return { model, effort };
  // An inherited pin can clear on switch. An explicit unsupported effort
  // opens the picker so the person can see the available options.
  return cmd.kind === 'set-model' ? { model, effort: null } : null;
}
